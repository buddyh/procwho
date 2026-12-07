//! Worktree detection is off unless config.json sets "worktrees_enabled": true. While it is
//! off, `procwho wt` must not run git at all and must say how to turn it on.
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Sandbox {
    dir: PathBuf,
}

impl Sandbox {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("procwho-optin-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["home", "state", "bin", "root/repo/.git"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        // A git that only leaves a marker, so the test can tell whether procwho ran it.
        let git = dir.join("bin/git");
        std::fs::write(
            &git,
            format!(
                "#!/bin/sh\n: > '{}'\nexit 1\n",
                dir.join("git-ran").display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self { dir }
    }

    fn config(&self, body: Option<&str>) -> PathBuf {
        let path = self.dir.join("config.json");
        if let Some(body) = body {
            std::fs::write(&path, body).unwrap();
        }
        path
    }

    fn run(&self, config: &Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_procwho"))
            .args(args)
            .env_clear()
            .env("HOME", self.dir.join("home"))
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.dir.join("bin").display()),
            )
            .env("PROCWHO_CONFIG", config)
            .env("PROCWHO_STATE", self.dir.join("state"))
            .output()
            .unwrap()
    }

    fn git_ran(&self) -> bool {
        self.dir.join("git-ran").exists()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn off_by_default_runs_no_git_and_says_how_to_turn_it_on() {
    let s = Sandbox::new("off");
    let root = s.dir.join("root");
    for config in [None, Some(r#"{"worktrees_enabled":false}"#)] {
        let path = s.config(config);
        for args in [
            vec!["wt", "--no-procs", "--root", root.to_str().unwrap()],
            vec!["worktrees", "--json", "--check", root.to_str().unwrap()],
            vec!["wt", "--suggest-roots", "--json"],
        ] {
            let out = s.run(&path, &args);
            assert_eq!(out.status.code(), Some(2), "{args:?}");
            assert!(out.stdout.is_empty(), "{args:?}");
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(err.contains("\"worktrees_enabled\": true"), "{err}");
        }
    }
    assert!(!s.git_ran(), "procwho ran git with worktree detection off");
    // Clearing procwho's own state needs no scan, so it works while detection is off.
    let out = s.run(&s.config(None), &["wt", "--forget-known"]);
    assert!(out.status.success());
    assert!(!s.git_ran());
}

#[test]
fn turned_on_scans() {
    let s = Sandbox::new("on");
    let path = s.config(Some(r#"{"worktrees_enabled":true,"worktree_roots":[]}"#));
    let root = s.dir.join("root");
    let out = s.run(
        &path,
        &[
            "wt",
            "--json",
            "--no-procs",
            "--no-schedules",
            "--no-size",
            "--root",
            root.to_str().unwrap(),
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(s.git_ran(), "the scan should have asked git about the repo");
}
