//! `procwho watch --install` / `--uninstall`: a user LaunchAgent that runs `procwho sample`.
//!
//! These are the only procwho commands that write outside its state directory, and only
//! because the user asked. They touch one plist, `~/Library/LaunchAgents/dev.procwho.sample.plist`,
//! and never replace or remove a plist at that path that procwho did not write.

use std::path::{Path, PathBuf};

pub const LABEL: &str = "dev.procwho.sample";
pub const INTERVAL_SECS: u32 = 60;
/// Marks a plist as written by procwho. XML comments cannot contain "--".
const MARKER: &str = "<!-- written by procwho: watch install -->";
/// Settings `procwho sample` reads; copied into the job only when set at install time.
const ENV_KEYS: [&str; 3] = ["PROCWHO_STATE", "PROCWHO_REGISTRY", "PROCWHO_CONFIG"];

/// Runs one `launchctl` call; `Err` carries its error text.
pub type Launchctl<'a> = &'a mut dyn FnMut(&[String]) -> Result<(), String>;

/// Where and what to install.
pub struct Agent {
    /// The LaunchAgents directory.
    pub dir: PathBuf,
    /// Absolute path of the procwho binary the job runs.
    pub exe: PathBuf,
    pub env: Vec<(String, String)>,
    pub uid: u32,
    /// Shown in the output only.
    pub history: PathBuf,
}

impl Agent {
    pub fn from_env() -> Result<Agent, String> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|h| h.is_absolute())
            .ok_or("HOME is not set to an absolute path")?;
        let exe = std::env::current_exe()
            .map_err(|e| format!("cannot find the procwho binary's path: {e}"))?;
        Ok(Agent {
            dir: home.join("Library/LaunchAgents"),
            exe,
            env: ENV_KEYS
                .iter()
                .filter_map(|k| std::env::var(k).ok().map(|v| (k.to_string(), v)))
                .filter(|(_, v)| !v.is_empty())
                .collect(),
            uid: procwho_proc::sys::uid(),
            history: procwho_proc::Config::from_env().state.join("history.db"),
        })
    }

    pub fn plist_path(&self) -> PathBuf {
        self.dir.join(format!("{LABEL}.plist"))
    }

    fn domain(&self) -> String {
        format!("gui/{}", self.uid)
    }
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The plist text: run `<exe> sample` every `INTERVAL_SECS`, at background priority.
pub fn plist(exe: &Path, env: &[(String, String)]) -> String {
    let mut s = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n",
    );
    s += MARKER;
    s += "\n<plist version=\"1.0\">\n<dict>\n";
    s += &format!("\t<key>Label</key>\n\t<string>{LABEL}</string>\n");
    s += &format!(
        "\t<key>ProgramArguments</key>\n\t<array>\n\t\t<string>{}</string>\n\t\t<string>sample</string>\n\t</array>\n",
        xml(&exe.to_string_lossy())
    );
    s += &format!("\t<key>StartInterval</key>\n\t<integer>{INTERVAL_SECS}</integer>\n");
    s += "\t<key>RunAtLoad</key>\n\t<true/>\n";
    s += "\t<key>ProcessType</key>\n\t<string>Background</string>\n";
    s += "\t<key>LowPriorityIO</key>\n\t<true/>\n";
    if !env.is_empty() {
        s += "\t<key>EnvironmentVariables</key>\n\t<dict>\n";
        for (k, v) in env {
            s += &format!(
                "\t\t<key>{}</key>\n\t\t<string>{}</string>\n",
                xml(k),
                xml(v)
            );
        }
        s += "\t</dict>\n";
    }
    s += "</dict>\n</plist>\n";
    s
}

enum Existing {
    None,
    Ours,
    Foreign,
}

fn existing(path: &Path) -> Result<Existing, String> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Existing::None),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        Ok(m) if !m.file_type().is_file() => return Ok(Existing::Foreign),
        Ok(_) => {}
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    Ok(if text.contains(MARKER) {
        Existing::Ours
    } else {
        Existing::Foreign
    })
}

fn refuse(path: &Path, verb: &str) -> String {
    format!(
        "{} exists and was not written by procwho; refusing to {verb} it. Nothing was changed.",
        path.display()
    )
}

/// Boots out the job. Returns whether it was loaded. A failed bootout is accepted only when
/// `launchctl print` then finds no such job; if the job is still loaded, nothing may change.
fn unload(
    launchctl: &mut dyn FnMut(&[String]) -> Result<(), String>,
    target: &str,
) -> Result<bool, String> {
    let Err(e) = launchctl(&["bootout".into(), target.into()]) else {
        return Ok(true);
    };
    if launchctl(&["print".into(), target.into()]).is_ok() {
        return Err(format!(
            "launchctl bootout {target} failed ({e}) and the job is still loaded. Nothing was changed."
        ));
    }
    Ok(false)
}

/// Writes the plist and loads it. Returns one line per action taken.
pub fn install(a: &Agent, launchctl: Launchctl) -> Result<Vec<String>, String> {
    if !a.exe.is_absolute() {
        return Err(format!(
            "the procwho binary's path is not absolute ({}); nothing was changed",
            a.exe.display()
        ));
    }
    let path = a.plist_path();
    let mut done = Vec::new();
    let replacing = match existing(&path)? {
        Existing::Foreign => return Err(refuse(&path, "overwrite")),
        Existing::Ours => true,
        Existing::None => false,
    };
    if replacing {
        let target = format!("{}/{LABEL}", a.domain());
        if unload(launchctl, &target)? {
            done.push(format!(
                "unloaded the previous job: launchctl bootout {target}"
            ));
        } else {
            done.push(format!("the previous {LABEL} job was not loaded"));
        }
    }
    if !a.dir.is_dir() {
        std::fs::create_dir_all(&a.dir)
            .map_err(|e| format!("cannot create {}: {e}", a.dir.display()))?;
        done.push(format!("created {}", a.dir.display()));
    }
    let tmp = a
        .dir
        .join(format!(".{LABEL}.plist.tmp-{}", std::process::id()));
    std::fs::write(&tmp, plist(&a.exe, &a.env))
        .and_then(|_| std::fs::rename(&tmp, &path))
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("cannot write {}: {e}", path.display())
        })?;
    done.push(format!(
        "{} {}: runs {} sample every {INTERVAL_SECS} s",
        if replacing { "replaced" } else { "wrote" },
        path.display(),
        a.exe.display()
    ));
    for (k, v) in &a.env {
        done.push(format!("  with {k}={v}"));
    }
    let args = ["bootstrap".into(), a.domain(), path.display().to_string()];
    if let Err(e) = launchctl(&args) {
        done.push(format!(
            "launchctl {} failed: {e}. The plist stays in place and loads at next login.",
            args.join(" ")
        ));
        return Err(done.join("\n"));
    }
    done.push(format!("loaded it: launchctl {}", args.join(" ")));
    done.push(format!(
        "Samples go to {}. Worktrees can be ready once the history spans a day.",
        a.history.display()
    ));
    Ok(done)
}

/// Unloads the job and removes the plist, only if procwho wrote it.
pub fn uninstall(a: &Agent, launchctl: Launchctl) -> Result<Vec<String>, String> {
    let path = a.plist_path();
    match existing(&path)? {
        Existing::None => {
            return Ok(vec![format!(
                "nothing to do: {} does not exist",
                path.display()
            )])
        }
        Existing::Foreign => return Err(refuse(&path, "remove")),
        Existing::Ours => {}
    }
    let mut done = Vec::new();
    let target = format!("{}/{LABEL}", a.domain());
    if unload(launchctl, &target)? {
        done.push(format!("unloaded the job: launchctl bootout {target}"));
    } else {
        done.push(format!("the {LABEL} job was not loaded"));
    }
    std::fs::remove_file(&path).map_err(|e| {
        done.push(format!("cannot remove {}: {e}", path.display()));
        done.join("\n")
    })?;
    done.push(format!("removed {}", path.display()));
    done.push(format!("The history at {} is kept.", a.history.display()));
    Ok(done)
}

/// The real `launchctl`, by absolute path.
pub fn system_launchctl(args: &[String]) -> Result<(), String> {
    let out = std::process::Command::new("/bin/launchctl")
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("cannot run launchctl: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
    Err(if err.is_empty() {
        format!("exit status {}", out.status.code().unwrap_or(-1))
    } else {
        err
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh temp directory; never the real ~/Library/LaunchAgents.
    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "procwho-launch-agent-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn agent(dir: &Path) -> Agent {
        Agent {
            dir: dir.join("LaunchAgents"),
            exe: PathBuf::from("/opt/procwho/bin/procwho"),
            env: vec![],
            uid: 501,
            history: PathBuf::from("/state/history.db"),
        }
    }

    /// Records calls instead of running launchctl.
    fn recorder(
        calls: &mut Vec<Vec<String>>,
        fail: bool,
    ) -> impl FnMut(&[String]) -> Result<(), String> + '_ {
        move |args| {
            calls.push(args.to_vec());
            if fail {
                Err("Boot-out failed: 3: No such process".into())
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn plist_runs_sample_every_minute_by_absolute_path() {
        let p = plist(
            Path::new("/Applications/Procwho.app/Contents/Resources/procwho"),
            &[],
        );
        assert!(p.contains(MARKER));
        assert!(p.contains("<key>Label</key>\n\t<string>dev.procwho.sample</string>"));
        assert!(p.contains(
            "<string>/Applications/Procwho.app/Contents/Resources/procwho</string>\n\t\t<string>sample</string>"
        ));
        assert!(p.contains("<key>StartInterval</key>\n\t<integer>60</integer>"));
        assert!(!p.contains("EnvironmentVariables"));
        assert!(
            !MARKER[4..MARKER.len() - 3].contains("--"),
            "XML comments cannot hold --"
        );
    }

    #[test]
    fn plist_escapes_paths_and_carries_set_environment() {
        let p = plist(
            Path::new("/Users/a&b/<bin>/procwho"),
            &[("PROCWHO_STATE".into(), "/tmp/s\"t".into())],
        );
        assert!(p.contains("<string>/Users/a&amp;b/&lt;bin&gt;/procwho</string>"));
        assert!(p.contains("<key>PROCWHO_STATE</key>\n\t\t<string>/tmp/s&quot;t</string>"));
    }

    #[test]
    fn plist_is_valid_for_plutil() {
        let dir = temp("lint");
        let file = dir.join("x.plist");
        std::fs::write(
            &file,
            plist(
                Path::new("/a & b/procwho"),
                &[("PROCWHO_STATE".into(), "/s".into())],
            ),
        )
        .unwrap();
        let ok = std::process::Command::new("/usr/bin/plutil")
            .arg("-lint")
            .arg(&file)
            .output()
            .unwrap();
        assert!(
            ok.status.success(),
            "{}",
            String::from_utf8_lossy(&ok.stdout)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn install_writes_plist_then_bootstraps_it() {
        let dir = temp("install");
        let a = agent(&dir);
        let mut calls = Vec::new();
        let lines = install(&a, &mut recorder(&mut calls, false)).unwrap();
        let path = a.plist_path();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), plist(&a.exe, &[]));
        assert_eq!(
            calls,
            vec![vec![
                "bootstrap".to_string(),
                "gui/501".into(),
                path.display().to_string()
            ]]
        );
        assert!(lines.iter().any(|l| l.starts_with("created ")));
        assert!(lines.iter().any(|l| l.starts_with("wrote ")));
        assert!(lines
            .iter()
            .any(|l| l.contains("launchctl bootstrap gui/501")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn install_refuses_to_overwrite_a_plist_procwho_did_not_write() {
        let dir = temp("foreign");
        let a = agent(&dir);
        std::fs::create_dir_all(&a.dir).unwrap();
        let foreign =
            "<plist><dict><key>Label</key><string>dev.procwho.sample</string></dict></plist>";
        std::fs::write(a.plist_path(), foreign).unwrap();
        let mut calls = Vec::new();
        let err = install(&a, &mut recorder(&mut calls, false)).unwrap_err();
        assert!(err.contains("not written by procwho"), "{err}");
        assert_eq!(std::fs::read_to_string(a.plist_path()).unwrap(), foreign);
        assert!(calls.is_empty());
        let err = uninstall(&a, &mut recorder(&mut calls, false)).unwrap_err();
        assert!(err.contains("refusing to remove"), "{err}");
        assert!(a.plist_path().exists());
        assert!(calls.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn install_replaces_its_own_plist_after_unloading_it() {
        let dir = temp("replace");
        let mut a = agent(&dir);
        let mut calls = Vec::new();
        install(&a, &mut recorder(&mut calls, false)).unwrap();
        a.exe = PathBuf::from("/usr/local/bin/procwho");
        calls.clear();
        let lines = install(&a, &mut recorder(&mut calls, false)).unwrap();
        assert_eq!(
            calls[0],
            vec!["bootout".to_string(), "gui/501/dev.procwho.sample".into()]
        );
        assert_eq!(calls[1][0], "bootstrap");
        assert!(std::fs::read_to_string(a.plist_path())
            .unwrap()
            .contains("/usr/local/bin/procwho"));
        assert!(lines.iter().any(|l| l.starts_with("replaced ")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn failed_bootstrap_reports_what_was_written() {
        let dir = temp("bootfail");
        let a = agent(&dir);
        let mut calls = Vec::new();
        let err = install(&a, &mut recorder(&mut calls, true)).unwrap_err();
        assert!(err.contains("wrote "), "{err}");
        assert!(err.contains("launchctl bootstrap gui/501"), "{err}");
        assert!(a.plist_path().exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn install_refuses_a_relative_binary_path() {
        let dir = temp("relative");
        let mut a = agent(&dir);
        a.exe = PathBuf::from("target/debug/procwho");
        let mut calls = Vec::new();
        assert!(install(&a, &mut recorder(&mut calls, false)).is_err());
        assert!(!a.plist_path().exists());
        assert!(calls.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn uninstall_unloads_and_removes_only_its_own_plist() {
        let dir = temp("uninstall");
        let a = agent(&dir);
        let mut calls = Vec::new();
        install(&a, &mut recorder(&mut calls, false)).unwrap();
        let neighbour = a.dir.join("com.example.other.plist");
        std::fs::write(&neighbour, "<plist/>").unwrap();
        calls.clear();
        let lines = uninstall(&a, &mut recorder(&mut calls, false)).unwrap();
        assert_eq!(
            calls,
            vec![vec![
                "bootout".to_string(),
                "gui/501/dev.procwho.sample".into()
            ]]
        );
        assert!(!a.plist_path().exists());
        assert!(neighbour.exists());
        assert!(lines.iter().any(|l| l.starts_with("removed ")));
        // Nothing left to do the second time.
        calls.clear();
        let lines = uninstall(&a, &mut recorder(&mut calls, false)).unwrap();
        assert!(lines[0].starts_with("nothing to do"));
        assert!(calls.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_job_that_will_not_unload_leaves_everything_in_place() {
        let dir = temp("stuck");
        let mut a = agent(&dir);
        let mut calls = Vec::new();
        install(&a, &mut recorder(&mut calls, false)).unwrap();
        let before = std::fs::read_to_string(a.plist_path()).unwrap();
        // bootout fails, but print still finds the job.
        let mut stuck = |args: &[String]| -> Result<(), String> {
            if args[0] == "bootout" {
                Err("Boot-out failed: 5: Input/output error".into())
            } else {
                Ok(())
            }
        };
        a.exe = PathBuf::from("/usr/local/bin/procwho");
        let err = install(&a, &mut stuck).unwrap_err();
        assert!(err.contains("still loaded"), "{err}");
        assert_eq!(std::fs::read_to_string(a.plist_path()).unwrap(), before);
        let err = uninstall(&a, &mut stuck).unwrap_err();
        assert!(err.contains("still loaded"), "{err}");
        assert!(a.plist_path().exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn uninstall_removes_the_plist_even_when_the_job_was_not_loaded() {
        let dir = temp("notloaded");
        let a = agent(&dir);
        let mut calls = Vec::new();
        install(&a, &mut recorder(&mut calls, false)).unwrap();
        let lines = uninstall(&a, &mut recorder(&mut calls, true)).unwrap();
        assert!(lines[0].contains("was not loaded"));
        assert!(!a.plist_path().exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
