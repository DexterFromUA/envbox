mod brew;
mod profile;
mod runtime;
mod snapshot;

use profile::Profile;
use snapshot::Snapshot;
use std::{env, error, path::Path, process::ExitCode};

pub type Error = Box<dyn error::Error>;
pub type Result<T> = std::result::Result<T, Error>;

const HELP: &str = r#"envbox 0.2 — native macOS application profiles

USAGE
  envbox create <name> [--brew]
  envbox install-brew <name>
  envbox enter <name>
  envbox exec <name> [--] <command> [args...]
  envbox open <name> [--bundle-id] <application> [-- args...]
  envbox list
  envbox current
  envbox info <name>
  envbox doctor [name]
  envbox export <name> [file]
  envbox import <file> [new-name]
  envbox clone <name> <new-name>
  envbox delete <name> --yes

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
        "install-brew" if rest.len() == 1 => {
            let p = Profile::open(&rest[0])?;
            brew::install(&p)?;
            println!("Homebrew ready: {}", p.brew().display());
        }
        "enter" if rest.len() == 1 => return runtime::enter(&Profile::open(&rest[0])?),
        "exec" if rest.len() >= 2 => {
            let p = Profile::open(&rest[0])?;
            let command_args = &rest[1..];
            let command_args = if command_args.first().map(String::as_str) == Some("--") {
                &command_args[1..]
            } else {
                command_args
            };
            let (program, argv) = command_args.split_first().ok_or("Missing executable")?;
            return runtime::exec(&p, program, argv);
        }
        "open" if rest.len() >= 2 => {
            let p = Profile::open(&rest[0])?;
            let app_args = &rest[1..];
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
            println!("{:2} {:24} {}", if active == "default" { "*" } else { "" }, "default", "(host)");
            for p in profiles {
                println!("{:2} {:24} {}", if active == p.name { "*" } else { "" },
                         p.name, if p.has_brew() { "brew present" } else { "no brew" });
            }
        }
        "current" if rest.is_empty() => println!("{}", runtime::active()),
        "info" if rest.len() == 1 => {
            let p = Profile::open(&rest[0])?;
            println!("Name:     {}", p.name);
            println!("Home:     {}", p.home().display());
            println!("Apps:     {}", p.applications().display());
            println!("Profile:  {}", p.dir.display());
            println!("Brew:     {}", p.brew().display());
            println!("PATH:     {}", runtime::path(&p)?.to_string_lossy());
            println!("Status:   {}", if p.has_brew() { "brew present" } else { "no brew" });
        }
        "doctor" if rest.len() <= 1 => doctor(rest.first().map(String::as_str))?,
        "export" if rest.len() == 1 || rest.len() == 2 => {
            let snapshot = Snapshot::capture(&Profile::open(&rest[0])?)?;
            if let Some(file) = rest.get(1) {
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
        "clone" if rest.len() == 2 => {
            let manifest = Snapshot::capture(&Profile::open(&rest[0])?)?;
            let p = manifest.recreate(&rest[1])?;
            println!("Cloned package manifest into: {}", p.name);
        }
        "delete" if rest.len() == 2 && rest[1] == "--yes" => {
            let p = Profile::open(&rest[0])?;
            eprintln!("Deleting {}", p.dir.display());
            p.remove()?;
        }
        "delete" if rest.len() == 1 => {
            let p = Profile::open(&rest[0])?;
            return Err(format!("Would delete {} including its local credentials and packages. Re-run with --yes only after closing all its sessions.", p.dir.display()).into());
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
