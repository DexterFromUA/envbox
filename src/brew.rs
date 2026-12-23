//! Experimental, user-owned Homebrew installation per profile.
//! No sudo, no official installer (which can reject long custom prefixes).

use crate::{profile::Profile, runtime, Result};
use std::{fs, process::ExitStatus};

const REPO: &str = "https://github.com/Homebrew/brew.git";

fn checked(status: ExitStatus, description: &str) -> Result<()> {
    if !status.success() {
        return Err(format!("{description} failed (exit {}).", runtime::exit_code(status)).into());
    }
    Ok(())
}

/// Confirm that the brew binary actually resolves to this profile's prefix.
/// Never fall back to a globally installed brew.
pub fn verify(profile: &Profile) -> Result<()> {
    if !profile.has_brew() {
        return Err("Profile has no Homebrew. Run envbox install-brew <name>.".into());
    }
    if !fs::symlink_metadata(profile.brew())?.file_type().is_dir() {
        return Err("Homebrew prefix must be a real directory, not a symlink.".into());
    }
    let expected = profile.brew().canonicalize()?;
    let binary = profile.brew_bin().canonicalize()?;
    if !binary.starts_with(&expected) {
        return Err("Homebrew executable resolves outside the profile.".into());
    }
    let output = runtime::command(profile, &binary)?.arg("--prefix").output()?;
    if !output.status.success() {
        return Err(format!("brew --prefix failed: {}", String::from_utf8_lossy(&output.stderr)).into());
    }
    let actual = std::str::from_utf8(&output.stdout)?.trim();
    if fs::canonicalize(actual)? != expected {
        return Err(format!("Unexpected Homebrew prefix: {actual} (expected {})", expected.display()).into());
    }
    Ok(())
}

pub fn install(profile: &Profile) -> Result<()> {
    if !cfg!(target_os = "macos") {
        return Err("Homebrew bootstrap is intended for macOS only.".into());
    }
    if !profile.has_brew() {
        if fs::symlink_metadata(profile.brew()).is_ok() {
            return Err("Incomplete Homebrew directory already exists. Inspect it before retrying.".into());
        }
        checked(
            runtime::command(profile, "/usr/bin/xcode-select")?.arg("-p").status()?,
            "Xcode Command Line Tools check (install with xcode-select --install)",
        )?;
        eprintln!("Experimental Homebrew prefix: {}", profile.brew().display());
        eprintln!("Some packages may need source builds or fail. No sudo is used.");
        let status = runtime::command(profile, "/usr/bin/git")?
            .args(["clone", "--quiet", REPO])
            .arg(profile.brew())
            .status()?;
        checked(status, "git clone")?;
    }

    verify(profile)?;
    // update bootstraps the repository and metadata. Entering a profile
    // itself never runs a Homebrew command.
    checked(
        runtime::command(profile, profile.brew_bin())?
            .args(["update", "--force", "--quiet"])
            .status()?,
        "brew update",
    )?;
    verify(profile)?;
    Ok(())
}

// A fully qualified formula name may contain a tap (owner/repo/formula).
// No flags, paths, control characters or shell code are accepted.
pub fn valid_formula(name: &str) -> bool {
    let parts: Vec<_> = name.split('/').collect();
    (parts.len() == 1 || parts.len() == 3)
        && parts.iter().all(|part| {
            !part.is_empty()
                && part.as_bytes()[0].is_ascii_alphanumeric()
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"@+_.-".contains(&b))
        })
        && name.len() <= 200
}

pub fn formulas(profile: &Profile) -> Result<Vec<String>> {
    verify(profile)?;
    let output = runtime::command(profile, profile.brew_bin())?
        .args(["list", "--formula", "--full-name", "--installed-on-request"])
        .output()?;
    if !output.status.success() {
        return Err(format!("Cannot list formulas: {}", String::from_utf8_lossy(&output.stderr)).into());
    }
    let mut formulas = Vec::new();
    for line in std::str::from_utf8(&output.stdout)?.lines() {
        let name = line.trim();
        if !valid_formula(name) {
            return Err(format!("Unexpected formula name: {name}").into());
        }
        formulas.push(name.to_owned());
    }
    Ok(formulas)
}

pub fn restore(profile: &Profile, formulas: &[String]) -> Result<()> {
    verify(profile)?;
    for formula in formulas {
        if !valid_formula(formula) {
            return Err(format!("Invalid formula: {formula}").into());
        }
        checked(
            runtime::command(profile, profile.brew_bin())?
                .args(["install", "--formula", formula]).status()?,
            &format!("Installing {formula}"),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_formula_names() {
        for good in ["gh", "node@22", "some/tap/foo", "foo+bar"] {
            assert!(valid_formula(good), "{good}");
        }
        for bad in ["--cask", "../foo", "/foo", "foo bar", "", "a/b", "a/b/..", "foo;ls"] {
            assert!(!valid_formula(bad), "{bad}");
        }
    }
}
