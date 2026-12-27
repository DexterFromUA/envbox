use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{self, Command, Output, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

struct TestProfiles(PathBuf);

impl TestProfiles {
    fn new() -> Self {
        static NEXT_ID: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("envbox-cli-{}-{stamp}-{id}", process::id()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_envbox"));
        cmd.args(args)
            .env("ENVBOX_ROOT", &self.0)
            .env_remove("ENVBOX_ACTIVE")
            .env_remove("ENVBOX_STACK");
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn success(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }
}

impl Drop for TestProfiles {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn commands_default_to_active_profile_and_preserve_explicit_targets() {
    let profiles = TestProfiles::new();
    for name in ["work", "personal", "echo"] {
        profiles.success(&["create", name]);
    }

    let info = profiles.success(&["exec", "work", "--", "envbox", "info"]);
    assert!(info.contains("Name:     work"));
    let current = profiles.success(&[
        "exec",
        "work",
        "--",
        "envbox",
        "exec",
        "/usr/bin/printenv",
        "ENVBOX_ACTIVE",
    ]);
    assert_eq!(current.trim(), "work");
    let explicit = profiles.success(&[
        "exec",
        "work",
        "--",
        "envbox",
        "exec",
        "personal",
        "--",
        "/usr/bin/printenv",
        "ENVBOX_ACTIVE",
    ]);
    assert_eq!(explicit.trim(), "personal");
    let disambiguated = profiles.success(&[
        "exec", "work", "--", "envbox", "exec", "--", "echo", "hello",
    ]);
    assert_eq!(disambiguated.trim(), "hello");

    profiles.success(&["exec", "work", "--", "envbox", "export", "backup.envbox"]);
    assert!(profiles.0.join("work/home/backup.envbox").is_file());
    profiles.success(&["exec", "work", "--", "envbox", "clone", "copy"]);
    assert!(profiles.0.join("copy/.envbox-profile").is_file());
    profiles.success(&["exec", "work", "--", "envbox", "delete", "copy", "--yes"]);
    assert!(!profiles.0.join("copy").exists());

    let delete_active = profiles.run(&["exec", "work", "--", "envbox", "delete", "--yes"]);
    assert!(!delete_active.status.success());
    assert!(profiles.0.join("work/.envbox-profile").is_file());
    assert!(!profiles.run(&["info"]).status.success());
}

#[test]
fn interrupted_delete_stays_visible_and_can_be_retried_from_another_profile() {
    use std::os::unix::fs::symlink;

    let profiles = TestProfiles::new();
    profiles.success(&["create", "oasis"]);
    profiles.success(&["create", "test"]);
    let test = profiles.0.join("test");
    fs::remove_dir_all(test.join("home/.local")).unwrap();
    let keep = profiles.0.join("oasis/home/keep");
    fs::write(&keep, "untouched").unwrap();
    symlink(keep.parent().unwrap(), test.join("home/external")).unwrap();

    let list = profiles.success(&["list"]);
    assert!(list.lines().any(|line| line.contains("test") && line.contains("incomplete")));
    assert!(!profiles.run(&["info", "test"]).status.success());
    assert!(!profiles.run(&["delete", "test"]).status.success());
    assert!(test.join(".envbox-profile").is_file());
    profiles.success(&["exec", "oasis", "--", "envbox", "delete", "test", "--yes"]);
    assert!(!test.exists());
    assert_eq!(fs::read_to_string(keep).unwrap(), "untouched");
}

#[test]
fn delete_requires_a_real_profile_and_valid_marker() {
    use std::os::unix::fs::symlink;

    let profiles = TestProfiles::new();
    profiles.success(&["create", "work"]);
    let work = profiles.0.join("work");
    symlink(&work, profiles.0.join("alias")).unwrap();
    assert!(!profiles.run(&["delete", "alias", "--yes"]).status.success());
    let marker = work.join(".envbox-profile");
    fs::rename(&marker, profiles.0.join("keep")).unwrap();
    assert!(!profiles.run(&["delete", "work", "--yes"]).status.success());
    symlink(profiles.0.join("keep"), &marker).unwrap();
    assert!(!profiles.run(&["delete", "work", "--yes"]).status.success());
    fs::remove_file(&marker).unwrap();
    fs::write(&marker, "invalid").unwrap();
    assert!(!profiles.run(&["delete", "work", "--yes"]).status.success());
    assert!(work.join("home/.zshrc").is_file());
}

#[cfg(target_os = "macos")]
#[test]
fn failed_delete_preserves_identity_and_reports_the_blocked_path() {
    let profiles = TestProfiles::new();
    profiles.success(&["create", "test"]);
    let test = profiles.0.join("test");
    let file = test.join("locked");
    fs::write(&file, "data").unwrap();
    let acl = |flag: &str| {
        assert!(Command::new("/bin/chmod")
            .args([flag, "everyone deny delete"])
            .arg(&file)
            .status()
            .unwrap()
            .success());
    };
    acl("+a");
    let failed = profiles.run(&["delete", "test", "--yes"]);
    acl("-a");
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("test/locked"));
    assert!(test.join(".envbox-profile").is_file());
    assert!(test.join(".envbox-deleting").is_file());
    assert!(profiles.success(&["list"]).contains("incomplete"));
    assert!(!profiles.run(&["info", "test"]).status.success());
    profiles.success(&["delete", "test", "--yes"]);
    assert!(!test.exists());
}

#[cfg(target_os = "macos")]
#[test]
fn delete_handles_macos_home_folder_acls() {
    let profiles = TestProfiles::new();
    profiles.success(&["create", "test"]);
    let test = profiles.0.join("test");
    let home = test.join("home");
    for folder in ["Library", "Library/Application Support", "Downloads"] {
        let dir = home.join(folder);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("file"), "data").unwrap();
        assert!(Command::new("/bin/chmod")
            .args(["+a", "everyone deny delete"])
            .arg(dir)
            .status()
            .unwrap()
            .success());
    }
    profiles.success(&["delete", "test", "--yes"]);
    assert!(!test.exists());
}

#[test]
#[cfg(target_os = "macos")]
fn profile_name_alone_enters_its_shell() {
    let profiles = TestProfiles::new();
    profiles.success(&["create", "work"]);

    let mut child = profiles
        .command(&["work"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"printf 'SHORTCUT:%s\\n' \"$ENVBOX_ACTIVE\"\nexit\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout)
        .lines()
        .any(|line| line == "SHORTCUT:work"));
}
