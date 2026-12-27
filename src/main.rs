mod brew;
mod profile;
mod runtime;
mod snapshot;

use profile::Profile;
use snapshot::Snapshot;
use std::{env, error, path::Path, process::ExitCode};

pub type Error = Box<dyn error::Error>;
pub type Result<T> = std::result::Result<T, Error>;

const HELP: &str = r#"envbox 0.3 — native macOS application profiles

USAGE
  envbox <name>
  envbox create <name> [--brew]
  envbox install-brew [name]
  envbox enter [name]
  envbox exec [name] [--] <command> [args...]
  envbox open [name] [--bundle-id] <application> [-- args...]
  envbox list
  envbox current
  envbox info [name]
  envbox doctor [name]
  envbox export [name] [file]
  envbox import <file> [new-name]
  envbox clone [name] <new-name>
  envbox delete [name] --yes

A profile name by itself enters that profile.
Inside a profile, [name] defaults to the active profile.
For exec, open and export, use -- to force the active profile if ambiguous.
'create' is local-only unless --brew is supplied.
'import' and 'clone' reinstall formulae, not credentials.
'exit' leaves an interactive profile.
Homebrew custom prefixes are experimental. No security sandbox.
"#;

fn main() -> ExitCode {
    match env::args_os().skip(1).map(|a| a.into_string())
        .collect::<std::result::Result<Vec<_>, _>>() {
        Ok(args) => match run(&args) {
            Ok(code) => ExitCode::from(code.clamp(0, 255) as u8),
            Err(e) => {
                eprintln!("envbox: {e}");
                ExitCode::FAILURE
            }
        },
        Err(_) => {
            eprintln!("envbox: arguments must be valid UTF-8");
            ExitCode::FAILURE
        }
    }
}

fn profile_name(name: Option<&str>) -> Result<String> {
    let name = name.map(str::to_owned).unwrap_or_else(runtime::active);
    if name == "default" {
        return Err("Specify a profile name or enter a profile first.".into());
    }
    Ok(name)
}

fn profile_arg(name: Option<&str>) -> Result<Profile> {
    Profile::open(&profile_name(name)?)
}

// Commands with a variable number of arguments accept an explicit existing
// profile or use the active one. A leading -- forces the active profile.
fn profile_with_args(args: &[String], required_tail: usize) -> Result<(Profile, &[String])> {
    let active = runtime::active();
    if active == "default" {
        let (name, tail) = args.split_first()
            .ok_or("Specify a profile name or enter a profile first.")?;
        return Ok((Profile::open(name)?, tail));
    }
    if let Some((first, tail)) = args.split_first() {
        if first == "--" {
            return Ok((Profile::open(&active)?, tail));
        }
        if tail.len() >= required_tail {
            if let Ok(profile) = Profile::open(first) {
                return Ok((profile, tail));
            }
        }
    }
    Ok((Profile::open(&active)?, args))
}

fn run(args: &[String]) -> Result<i32> {
    // Split command and arguments. No external parsing library is required.
    let Some((command, rest)) = args.split_first() else {
        print!("{HELP}");
        return Ok(0);
    };

    match command.as_str() {
        "help" | "--help" | "-h" if rest.is_empty() => print!("{HELP}"),
        "--version" if rest.is_empty() => println!("envbox {}", env!("CARGO_PKG_VERSION")),
        "create" if rest.len() == 1 || (rest.len() == 2 && rest[1] == "--brew") => {
            let p = Profile::create(&rest[0])?;
            println!("Created profile: {}", p.dir.display());
            if rest.len() == 2 {
                brew::install(&p)?;
            }
        }
        "install-brew" if rest.len() <= 1 => {
            let p = profile_arg(rest.first().map(String::as_str))?;
            brew::install(&p)?;
            println!("Homebrew ready: {}", p.brew().display());
        }
        "enter" if rest.len() <= 1 => return runtime::enter(&profile_arg(rest.first().map(String::as_str))?),
        "exec" => {
            let (p, command_args) = profile_with_args(rest, 1)?;
            let command_args = if command_args.first().map(String::as_str) == Some("--") {
                &command_args[1..]
            } else {
                command_args
            };
            let (program, argv) = command_args.split_first().ok_or("Missing executable")?;
            return runtime::exec(&p, program, argv);
        }
        "open" => {
            let (p, app_args) = profile_with_args(rest, 1)?;
            let by_id = app_args.first().is_some_and(|arg| arg == "--bundle-id");
            let (application, argv) = app_args[usize::from(by_id)..]
                .split_first().ok_or("Missing application")?;
            let argv = match argv.split_first() {
                None => argv,
                Some((separator, tail)) if separator == "--" => tail,
                _ => return Err("Application arguments must follow --".into()),
            };
            return runtime::open_application(&p, application, by_id, argv);
        }
        "list" if rest.is_empty() => {
            let active = runtime::active();
            let profiles = profile::list()?;
            println!("{:2} {:24} (host)", if active == "default" { "*" } else { "" }, "default");
            for p in profiles {
                let status = if p.check_layout().is_err() {
                    "incomplete (check files or retry delete)"
                } else if p.has_brew() {
                    "brew present"
                } else {
                    "no brew"
                };
                println!("{:2} {:24} {}", if active == p.name { "*" } else { "" },
                         p.name, status);
            }
        }
        "current" if rest.is_empty() => println!("{}", runtime::active()),
        "info" if rest.len() <= 1 => {
            let p = profile_arg(rest.first().map(String::as_str))?;
            println!("Name:     {}", p.name);
            println!("Home:     {}", p.home().display());
            println!("Apps:     {}", p.applications().display());
            println!("Profile:  {}", p.dir.display());
            println!("Brew:     {}", p.brew().display());
            println!("PATH:     {}", runtime::path(&p)?.to_string_lossy());
            println!("Status:   {}", if p.has_brew() { "brew present" } else { "no brew" });
        }
        "doctor" if rest.len() <= 1 => {
            let active = runtime::active();
            let name = rest.first().map(String::as_str)
                .or_else(|| (active != "default").then_some(active.as_str()));
            doctor(name)?;
        }
        "export" if rest.len() <= 2 => {
            let (p, files) = profile_with_args(rest, 0)?;
            if files.len() > 1 {
                return Err("Specify one output file for export.".into());
            }
            let snapshot = Snapshot::capture(&p)?;
            if let Some(file) = files.first() {
                snapshot.write(Path::new(file))?;
                println!("Manifest written: {file}");
            } else {
                print!("{}", snapshot.encode());
            }
        }
        "import" if rest.len() == 1 || rest.len() == 2 => {
            let manifest = Snapshot::read(Path::new(&rest[0]))?;
            let name = rest.get(1).map(String::as_str).unwrap_or(&manifest.name);
            // The user explicitly requested import; this may access the network.
            let p = manifest.recreate(name)?;
            println!("Imported: {}", p.name);
        }
        "clone" if rest.len() == 1 || rest.len() == 2 => {
            let (target, source) = rest.split_last().ok_or("Missing target profile")?;
            let manifest = Snapshot::capture(&profile_arg(source.first().map(String::as_str))?)?;
            let p = manifest.recreate(target)?;
            println!("Cloned package manifest into: {}", p.name);
        }
        "delete" => {
            let (name, confirmed) = match rest {
                [] => (None, false),
                [flag] if flag == "--yes" => (None, true),
                [name] => (Some(name.as_str()), false),
                [name, flag] if flag == "--yes" => (Some(name.as_str()), true),
                _ => return Err("Usage: envbox delete [name] --yes".into()),
            };
            let p = Profile::open_marked(&profile_name(name)?)?;
            if !confirmed {
                return Err(format!("Would delete {} including its local credentials and packages. Re-run with --yes only after closing all its sessions.", p.dir.display()).into());
            }
            let dir = p.dir.clone();
            p.remove().map_err(|e| -> Error {
                format!("Could not delete {}: {e}", dir.display()).into()
            })?;
            println!("Deleted {}", dir.display());
        }
        // Built-in command names remain available even when a profile has that name.
        name if rest.is_empty() && profile::validate_name(name).is_ok()
            && !matches!(name, "create" | "import" | "clone") => {
            return runtime::enter(&Profile::open(name)?);
        }
        _ => return Err(format!("Invalid arguments.\n\n{HELP}").into()),
    }
    Ok(0)
}

fn doctor(name: Option<&str>) -> Result<()> {
    println!("OS: {} / {}", env::consts::OS, env::consts::ARCH);
    if env::consts::OS != "macos" {
        eprintln!("Warning: Homebrew bootstrap is only supported on macOS.");
    }
    println!("Root: {}", profile::root()?.display());
    println!("Active: {}", runtime::active());
    println!("Zsh: {}", if Path::new("/bin/zsh").is_file() { "found" } else { "missing" });
    if env::consts::OS == "macos" {
        let status = std::process::Command::new("/usr/bin/xcode-select").arg("-p").output()?;
        if status.status.success() {
            println!("CLT: {}", String::from_utf8_lossy(&status.stdout).trim());
        } else {
            eprintln!("CLT not found. Run xcode-select --install.");
        }
    }
    if let Some(name) = name {
        let p = Profile::open(name)?;
        profile::warn_permissions(&p)?;
        if p.has_brew() {
            brew::verify(&p)?;
            println!("Brew prefix verified: {}", p.brew().display());
        } else {
            println!("No Homebrew installed in '{name}'.");
        }
        println!("Logical isolation only: UID, filesystem permissions and Keychain are shared.");
    }
    Ok(())
}
