//! Storage and naming for independent profiles.

use crate::{Error, Result};
use std::{
    env, fs, io,
    os::unix::fs::{symlink, DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
};

const MARKER: &str = ".envbox-profile";
const MARKER_CONTENT: &str = "envbox-v1\n";
const DELETING: &str = ".envbox-deleting";

pub fn validate_name(name: &str) -> Result<()> {
    let bytes = name.as_bytes();
    if bytes.is_empty()
        || bytes.len() > 40
        || !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        || !bytes.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
        || name == "default"
    {
        return Err("Invalid profile name: use 1–40 lowercase ASCII letters, digits, '-' or '_'; 'default' is reserved.".into());
    }
    Ok(())
}

// 0700 stops other ordinary macOS users from reading newly created profiles.
// It does not isolate two profiles owned by the same user!
fn private_dir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.mode(0o700).recursive(true).create(path)?;
    Ok(())
}

fn require_dir(path: &Path) -> Result<()> {
    if !fs::symlink_metadata(path)?.file_type().is_dir() {
        return Err(format!("Expected a real directory: {}", path.display()).into());
    }
    Ok(())
}

pub fn root() -> Result<PathBuf> {
    // A nested shell uses the original storage root, not its modified HOME.
    let root = if let Some(root) = env::var_os("ENVBOX_ROOT") {
        PathBuf::from(root)
    } else {
        let home = env::var_os("HOME").ok_or("HOME is not set")?;
        PathBuf::from(home).join(".envbox").join("profiles")
    };
    if !root.is_absolute() {
        return Err("ENVBOX_ROOT must be an absolute path".into());
    }
    private_dir(&root)?;
    require_dir(&root)?;
    Ok(root.canonicalize()?)
}

#[derive(Debug, Clone)]
pub struct Profile {
    pub name: String,
    pub root: PathBuf,
    pub dir: PathBuf,
}

impl Profile {
    fn new(name: &str) -> Result<Self> {
        validate_name(name)?;
        let root = root()?;
        let dir = root.join(name);
        Ok(Self { name: name.to_owned(), root, dir })
    }

    pub fn create(name: &str) -> Result<Self> {
        let profile = Self::new(name)?;
        // No overwrite. A non-existent profile must be created exclusively.
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        builder.create(&profile.dir).map_err(|e| -> Error {
            format!("Cannot create profile '{}': {e}", name).into()
        })?;

        for path in profile.required_dirs() {
            private_dir(&path)?;
        }
        private_dir(&profile.applications())?;
        fs::write(profile.home().join(".zshrc"), include_str!("profile.zsh"))?;
        // Let a bare 'envbox' command work inside the profile as well.
        let exe = env::current_exe()?.canonicalize()?;
        // Homebrew replaces versioned Cellar paths on upgrade. Use its stable
        // opt link when it resolves to this executable.
        let link_target = exe.ancestors().nth(5)
            .map(|prefix| prefix.join("opt/envbox/bin/envbox"))
            .filter(|opt| opt.canonicalize().is_ok_and(|path| path == exe))
            .unwrap_or(exe);
        symlink(link_target, profile.bin().join("envbox"))?;
        fs::write(profile.dir.join(MARKER), MARKER_CONTENT)?;

        Ok(profile)
    }

    pub fn open(name: &str) -> Result<Self> {
        let profile = Self::open_marked(name)?;
        profile.check_layout()?;
        Ok(profile)
    }

    // A previous deletion may already have removed part of the layout.
    // Only listing and deletion can work with such a profile.
    pub fn open_marked(name: &str) -> Result<Self> {
        let profile = Self::new(name)?;
        profile.verify_marker()?;
        Ok(profile)
    }

    fn verify_marker(&self) -> Result<()> {
        let name = &self.name;
        require_dir(&self.dir).map_err(|e| -> Error {
            format!("Profile '{name}' is missing or invalid: {e}").into()
        })?;
        let marker = self.dir.join(MARKER);
        if !fs::symlink_metadata(&marker).is_ok_and(|m| m.is_file())
            || fs::read_to_string(marker)? != MARKER_CONTENT
        {
            return Err(format!("Not an envbox profile: {}", self.dir.display()).into());
        }
        Ok(())
    }

    pub fn check_layout(&self) -> Result<()> {
        if self.dir.join(DELETING).try_exists()? {
            return Err(format!("Deletion of '{}' was interrupted. Close its sessions and retry envbox delete {} --yes.", self.name, self.name).into());
        }
        for path in self.required_dirs() {
            require_dir(&path).map_err(|e| -> Error {
                format!("Incomplete profile '{}': {}: {e}", self.name, path.display()).into()
            })?;
        }
        Ok(())
    }

    pub fn home(&self) -> PathBuf { self.dir.join("home") }
    pub fn applications(&self) -> PathBuf { self.home().join("Applications") }
    pub fn bin(&self) -> PathBuf { self.dir.join("bin") }
    pub fn brew(&self) -> PathBuf { self.dir.join("homebrew") }
    pub fn brew_bin(&self) -> PathBuf { self.brew().join("bin/brew") }
    pub fn cache(&self) -> PathBuf { self.dir.join("cache") }
    pub fn logs(&self) -> PathBuf { self.dir.join("logs") }
    pub fn tmp(&self) -> PathBuf { self.dir.join("tmp") }
    pub fn config(&self) -> PathBuf { self.home().join(".config") }
    pub fn data(&self) -> PathBuf { self.home().join(".local/share") }
    pub fn state(&self) -> PathBuf { self.home().join(".local/state") }

    fn required_dirs(&self) -> Vec<PathBuf> {
        vec![self.home(), self.bin(), self.cache(), self.logs(), self.tmp(),
             self.config(), self.home().join(".local"), self.data(), self.state()]
    }

    pub fn has_brew(&self) -> bool {
        self.brew_bin().is_file()
    }

    pub fn remove(self) -> Result<()> {
        // Check this shell and its ancestors. Another independent terminal
        // can still have this profile open; do not delete profiles in use.
        let active = env::var("ENVBOX_STACK").unwrap_or_default();
        if env::var("ENVBOX_ACTIVE").is_ok_and(|name| name == self.name)
            || active.split(':').any(|name| name == self.name) {
            return Err("Leave this profile (and nested shells) before deleting it.".into());
        }
        self.verify_marker()?;
        let marker = self.dir.join(MARKER);
        // An interruption can leave all required directories present but their
        // contents only partially deleted. Keep that state out of normal use.
        let pending = self.dir.join(DELETING);
        match fs::OpenOptions::new().create_new(true).write(true).open(&pending) {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists
                && fs::symlink_metadata(&pending)?.is_file() => {}
            Err(e) => return Err(e.into()),
        }
        // Preserve profile identity until every other entry has been removed.
        remove_contents(&self.dir, &self.dir)?;
        fs::remove_file(pending)?;
        fs::remove_file(&marker)?;
        if let Err(error) = remove_empty_dir(&self.dir) {
            // A file may have appeared during deletion. Never overwrite it.
            use std::io::Write;
            require_dir(&self.dir)?;
            fs::OpenOptions::new().create_new(true).write(true).open(&marker)?
                .write_all(MARKER_CONTENT.as_bytes())?;
            return Err(format!("Cannot remove {}: {error}", self.dir.display()).into());
        }
        Ok(())
    }
}

fn remove_contents(dir: &Path, profile_root: &Path) -> Result<()> {
    require_dir(dir)?;
    let entries = fs::read_dir(dir).map_err(|e| -> Error {
        format!("Cannot read {}: {e}", dir.display()).into()
    })?;
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if dir == profile_root && (entry.file_name() == MARKER || entry.file_name() == DELETING) {
            continue;
        }
        let result = if entry.file_type()?.is_dir() {
            match fs::remove_dir_all(&path) {
                // Descend only into the failed subtree to locate protected folders.
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                    remove_contents(&path, profile_root)?;
                    remove_empty_dir(&path)
                }
                other => other,
            }
        } else {
            // This unlinks symbolic links, including links to host directories.
            fs::remove_file(&path)
        };
        result.map_err(|e| -> Error {
            format!("Cannot remove {}: {e}", path.display()).into()
        })?;
    }
    Ok(())
}

fn remove_empty_dir(path: &Path) -> io::Result<()> {
    let result = fs::remove_dir(path);
    #[cfg(target_os = "macos")]
    if let Err(error) = &result {
        // macOS adds this ACL to folders like ~/Library and ~/Downloads.
        // Only remove that specific rule on an empty, real directory.
        if error.kind() == io::ErrorKind::PermissionDenied
            && fs::symlink_metadata(path)?.is_dir()
            && fs::read_dir(path)?.next().is_none()
        {
            let change = std::process::Command::new("/bin/chmod")
                .args(["-h", "-a", "everyone deny delete"])
                .arg(path)
                .output()?;
            if change.status.success() {
                return fs::remove_dir(path);
            }
        }
    }
    result
}

pub fn list() -> Result<Vec<Profile>> {
    let mut profiles = Vec::new();
    for entry in fs::read_dir(root()?)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            if let Some(name) = entry.file_name().to_str() {
                if let Ok(profile) = Profile::open_marked(name) {
                    profiles.push(profile);
                }
            }
        }
    }
    profiles.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(profiles)
}

pub fn warn_permissions(profile: &Profile) -> Result<()> {
    let mode = fs::metadata(&profile.dir)?.permissions().mode();
    if mode & 0o077 != 0 {
        eprintln!("Warning: profile directory is accessible to other users. Consider chmod 700.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_simple_names() {
        for name in ["work", "personal", "test-2", "a_1"] {
            assert!(validate_name(name).is_ok());
        }
    }

    #[test]
    fn rejects_paths_and_invalid_names() {
        for name in ["", ".", "..", "../work", "a/b", "-x", "a:b", "a b", "default", "Work", "тест"] {
            assert!(validate_name(name).is_err(), "{name}");
        }
    }
}
