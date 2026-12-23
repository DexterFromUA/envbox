//! Storage and naming for independent profiles.

use crate::{Error, Result};
use std::{
    env, fs,
    os::unix::fs::{symlink, DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
};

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
        fs::write(profile.dir.join(".envbox-profile"), "envbox-v1\n")?;

        Ok(profile)
    }

    pub fn open(name: &str) -> Result<Self> {
        let profile = Self::new(name)?;
        require_dir(&profile.dir).map_err(|e| -> Error {
            format!("Profile '{name}' is missing or invalid: {e}").into()
        })?;
        let marker = profile.dir.join(".envbox-profile");
        if !fs::symlink_metadata(&marker)?.is_file()
            || fs::read_to_string(marker)? != "envbox-v1\n"
        {
            return Err(format!("Not an envbox profile: {}", profile.dir.display()).into());
        }
        for path in profile.required_dirs() {
            require_dir(&path)?;
        }
        Ok(profile)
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
        // Verify the target again and refuse any symbolic link at its root.
        require_dir(&self.dir)?;
        fs::remove_dir_all(&self.dir)?;
        Ok(())
    }
}

pub fn list() -> Result<Vec<Profile>> {
    let mut profiles = Vec::new();
    for entry in fs::read_dir(root()?)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            if let Some(name) = entry.file_name().to_str() {
                if let Ok(profile) = Profile::open(name) {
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
