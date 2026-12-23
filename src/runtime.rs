//! Launch child processes with a controlled environment.

use crate::{profile::Profile, Result};
use std::{
    env, fs,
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

/// All shell and package-manager processes must go through this function.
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
}
