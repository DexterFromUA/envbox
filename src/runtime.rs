//! Launch child processes with a controlled environment.

use crate::{profile::Profile, Result};
use std::{
    env, fs,
    io::ErrorKind,
    os::unix::{fs::PermissionsExt, process::ExitStatusExt},
    path::{Path, PathBuf},
    process::{Command, ExitStatus},
};

pub fn active() -> String {
    env::var("ENVBOX_ACTIVE").unwrap_or_else(|_| "default".to_owned())
}

pub fn path(profile: &Profile) -> Result<std::ffi::OsString> {
    Ok(env::join_paths([
        profile.bin(),
        profile.brew().join("bin"),
        profile.brew().join("sbin"),
        PathBuf::from("/usr/bin"),
        PathBuf::from("/bin"),
        PathBuf::from("/usr/sbin"),
        PathBuf::from("/sbin"),
    ])?)
}

/// All profile processes use this environment.
/// The caller's environment is not changed: Command configures the child.
pub fn command(profile: &Profile, program: impl AsRef<Path>) -> Result<Command> {
    let mut cmd = Command::new(program.as_ref());
    let stack = match env::var("ENVBOX_STACK") {
        Ok(stack) if !stack.is_empty() => format!("{}:{}", stack, profile.name),
        _ => profile.name.clone(),
    };

    cmd.env_clear()
        .current_dir(profile.home())
        .env("HOME", profile.home())
        // macOS Foundation uses this override for NSHomeDirectory and related paths.
        .env("CFFIXED_USER_HOME", profile.home())
        .env("ZDOTDIR", profile.home())
        .env("SHELL", "/bin/zsh")
        .env("PATH", path(profile)?)
        .env("XDG_CONFIG_HOME", profile.config())
        .env("XDG_DATA_HOME", profile.data())
        .env("XDG_STATE_HOME", profile.state())
        .env("XDG_CACHE_HOME", profile.cache())
        .env("CODEX_HOME", profile.home().join(".codex"))
        .env("GH_CONFIG_DIR", profile.config().join("gh"))
        .env("TMPDIR", profile.tmp())
        .env("HOMEBREW_CACHE", profile.cache().join("homebrew"))
        .env("HOMEBREW_LOGS", profile.logs().join("homebrew"))
        .env("HOMEBREW_NO_ANALYTICS", "1")
        .env("ENVBOX_ROOT", &profile.root)
        .env("ENVBOX_ACTIVE", &profile.name)
        .env("ENVBOX_STACK", stack)
        .env("ENVBOX_PROFILE_BIN", profile.bin())
        .env("ENVBOX_BREW_PREFIX", profile.brew());

    // Only allow selected host variables. Do NOT inherit tokens, SSH_AUTH_SOCK,
    // GITHUB_TOKEN, OPENAI_API_KEY, proxy credentials or the host PATH.
    for key in ["USER", "LOGNAME", "TERM", "COLORTERM", "LANG", "LC_ALL", "LC_CTYPE"] {
        if let Some(value) = env::var_os(key) {
            cmd.env(key, value);
        }
    }
    Ok(cmd)
}

pub fn enter(profile: &Profile) -> Result<i32> {
    // -d skips global zsh startup files (except /etc/zshenv).
    // -i starts an interactive non-login shell; the profile's own .zshrc runs.
    let status = command(profile, "/bin/zsh")?.args(["-d", "-i"]).status()?;
    Ok(exit_code(status))
}

pub fn exec(profile: &Profile, program: &str, args: &[String]) -> Result<i32> {
    // Resolve names using the profile's PATH, never the parent shell's PATH.
    // Explicit paths are allowed (this is not a security sandbox).
    let program_path = Path::new(program);
    let executable = if program.contains('/') {
        if program_path.is_absolute() {
            program_path.to_path_buf()
        } else {
            profile.home().join(program_path)
        }
    } else {
        env::split_paths(&path(profile)?)
            .map(|dir| dir.join(program))
            .find(|file| fs::metadata(file).map(|m|
                m.is_file() && m.permissions().mode() & 0o111 != 0
            ).unwrap_or(false))
            .ok_or_else(|| format!("Command not found in profile: {program}"))?
    };
    // Direct execution (not sh -c): arguments are never interpolated.
    let status = command(profile, executable)?.args(args).status()?;
    Ok(exit_code(status))
}

fn profile_application_by_id(profile: &Profile, bundle_id: &str) -> Result<Option<PathBuf>> {
    let entries = match fs::read_dir(profile.applications()) {
        Ok(entries) => entries,
        // Profiles created before application launching may not have this directory.
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut found = None;
    for entry in entries {
        let app = entry?.path();
        let is_bundle = app.extension().and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"));
        if !is_bundle || !app.is_dir() {
            continue;
        }
        let info = Command::new("/usr/bin/plutil")
            .args(["-extract", "CFBundleIdentifier", "raw", "-o", "-"])
            .arg(app.join("Contents/Info.plist"))
            .output()?;
        if info.status.success() && String::from_utf8_lossy(&info.stdout).trim() == bundle_id {
            if found.is_some() {
                return Err(format!("Multiple applications have bundle ID '{bundle_id}'; specify a path.").into());
            }
            found = Some(app);
        }
    }
    Ok(found)
}

pub fn open_application(
    profile: &Profile,
    application: &str,
    by_id: bool,
    args: &[String],
) -> Result<i32> {
    if !cfg!(target_os = "macos") {
        return Err("Opening applications is only supported on macOS.".into());
    }
    if application.is_empty() {
        return Err("Missing application".into());
    }

    let mut cmd = command(profile, "/usr/bin/open")?;
    // Launch a new instance so LaunchServices does not reuse a host app with
    // another environment. Apps can still enforce their own single-instance policy.
    cmd.arg("-n");
    if by_id {
        if let Some(local_app) = profile_application_by_id(profile, application)? {
            cmd.arg("-a").arg(local_app);
        } else {
            cmd.args(["-b", application]);
        }
    } else {
        let app = Path::new(application);
        let target = if application.contains('/') {
            // As with macOS open, relative application paths start from the caller's cwd.
            env::current_dir()?.join(app)
        } else {
            let local_name = if application.to_ascii_lowercase().ends_with(".app") {
                application.to_owned()
            } else {
                format!("{application}.app")
            };
            let local_app = profile.applications().join(local_name);
            if local_app.is_dir() { local_app } else { app.to_path_buf() }
        };
        cmd.arg("-a").arg(target);
    }

    // Pass each profile variable explicitly to the launched application.
    let assignments: Vec<_> = cmd.get_envs().filter_map(|(key, value)| {
        value.map(|value| {
            let mut assignment = key.to_os_string();
            assignment.push("=");
            assignment.push(value);
            assignment
        })
    }).collect();
    // Let open resolve registered apps using the ordinary macOS login session.
    // The profile environment belongs to the launched app, not LaunchServices.
    cmd.env_clear();
    for assignment in assignments {
        cmd.arg("--env").arg(assignment);
    }
    if !args.is_empty() {
        cmd.arg("--args").args(args);
    }
    Ok(exit_code(cmd.status()?))
}

pub fn exit_code(status: ExitStatus) -> i32 {
    status.code().unwrap_or_else(|| status.signal().map(|n| 128 + n).unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_excludes_global_homebrew() {
        let root = PathBuf::from("/Users/test/.envbox/profiles");
        let profile = Profile { name: "work".into(), dir: root.join("work"), root };
        let value = path(&profile).unwrap();
        let entries: Vec<_> = env::split_paths(&value).collect();
        assert_eq!(entries[0], profile.bin());
        assert_eq!(entries[1], profile.brew().join("bin"));
        assert!(!entries.contains(&PathBuf::from("/usr/local/bin")));
        assert!(!entries.contains(&PathBuf::from("/opt/homebrew/bin")));
    }

    #[test]
    fn command_overrides_posix_and_foundation_home() {
        let root = PathBuf::from("/Users/test/.envbox/profiles");
        let profile = Profile { name: "work".into(), dir: root.join("work"), root };
        let cmd = command(&profile, "/usr/bin/printenv").unwrap();
        let home = profile.home();
        for key in ["HOME", "CFFIXED_USER_HOME"] {
            assert!(cmd.get_envs().any(|(name, value)| name == key && value == Some(home.as_os_str())));
        }
    }
}
