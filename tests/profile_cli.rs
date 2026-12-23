use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{self, Command, Output, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

struct TestProfiles(PathBuf);

impl TestProfiles {
    fn new() -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("envbox-cli-{}-{stamp}", process::id()));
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
