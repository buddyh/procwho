//! Scheduled jobs that point into a directory: launchd job plists and the user crontab.
//!
//! A worktree with no live process can still be used every day by a scheduled job. This module
//! reads the job definitions (never `launchctl`, never writes) and keeps every path each job
//! mentions, so a worktree can be matched against them.
//!
//! - launchd: `~/Library/LaunchAgents/*.plist`, plus `/Library/LaunchAgents` and
//!   `/Library/LaunchDaemons` where readable. Keys read: `WorkingDirectory`, `Program`,
//!   `ProgramArguments`, `StandardOutPath`, `StandardErrorPath`.
//! - cron: `crontab -l` for the current user.

use crate::git::{self, GitOut};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Where a job definition came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
    Launchd,
    Cron,
    /// A user-configured keep provider (`keep_providers` in the config file).
    Provider,
}

/// One scheduled job and the paths it mentions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub source: Source,
    /// launchd `Label` (or the plist file stem), or the crontab line.
    pub label: String,
    /// The plist file for launchd jobs; `None` for cron.
    pub origin: Option<String>,
    /// The plist sets `Disabled` to true (launchd may still have it enabled by override).
    pub disabled: bool,
    /// Absolute paths the job mentions.
    pub paths: Vec<PathBuf>,
}

/// A job that references a worktree, as reported per worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScheduleRef {
    pub source: Source,
    pub label: String,
    pub origin: Option<String>,
}

impl Job {
    /// Whether any path the job mentions is `root` or inside it (whole path components).
    pub fn references(&self, roots: &[&Path]) -> bool {
        self.paths
            .iter()
            .any(|p| roots.iter().any(|r| p.starts_with(r)))
    }

    pub fn to_ref(&self) -> ScheduleRef {
        ScheduleRef {
            source: self.source,
            label: self.label.clone(),
            origin: self.origin.clone(),
        }
    }

    /// One reason line, e.g. `launchd job com.example.sync (~/Library/LaunchAgents/...)`.
    pub fn describe(&self) -> String {
        match self.source {
            Source::Launchd => format!(
                "launchd job {}{}{}",
                self.label,
                self.origin
                    .as_deref()
                    .map(|o| format!(" ({})", crate::tilde(o)))
                    .unwrap_or_default(),
                if self.disabled {
                    ", plist sets Disabled"
                } else {
                    ""
                }
            ),
            Source::Cron => format!("crontab line `{}`", self.label),
            Source::Provider => format!(
                "{} (keep provider {})",
                self.label,
                self.origin.as_deref().unwrap_or("?")
            ),
        }
    }
}

/// Default launchd directories: the user's LaunchAgents, then the system-wide ones.
pub fn launchd_dirs(home: &Path) -> Vec<PathBuf> {
    vec![
        home.join("Library/LaunchAgents"),
        PathBuf::from("/Library/LaunchAgents"),
        PathBuf::from("/Library/LaunchDaemons"),
    ]
}

/// Largest plist read; job plists are a few KB.
const PLIST_MAX: u64 = 256 * 1024;
/// Longest crontab line kept as a label.
const LINE_MAX: usize = 160;

fn expand(s: &str, home: &Path) -> Option<PathBuf> {
    let s = s.trim();
    for pre in ["~/", "$HOME/", "${HOME}/"] {
        if let Some(rest) = s.strip_prefix(pre) {
            return Some(home.join(rest));
        }
    }
    // `//host/x` is the tail of a URL split at `:`, not a path.
    (s.starts_with('/') && !s.starts_with("//")).then(|| PathBuf::from(s))
}

/// Absolute paths in a command string: whitespace/shell-separated tokens and quoted
/// substrings that start with `/`, `~/` or `$HOME/`.
///
/// ```
/// use procwho_wt::schedule::path_tokens;
/// use std::path::{Path, PathBuf};
/// let t = path_tokens(r#"cd ~/w/x && ./run --out=/tmp/o.log; sh -c '/a b/c'"#, Path::new("/h"));
/// assert!(t.contains(&PathBuf::from("/h/w/x")));
/// assert!(t.contains(&PathBuf::from("/tmp/o.log")));
/// assert!(t.contains(&PathBuf::from("/a b/c")));
/// ```
pub fn path_tokens(s: &str, home: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut push = |p: Option<PathBuf>| {
        if let Some(p) = p {
            if !out.contains(&p) {
                out.push(p);
            }
        }
    };
    // Quoted substrings first, kept whole so paths with spaces survive.
    for q in ['\'', '"'] {
        for (i, part) in s.split(q).enumerate() {
            if i % 2 == 1 {
                push(expand(part, home));
            }
        }
    }
    for t in s.split(|c: char| c.is_whitespace() || "\"'`;&|()<>=,:".contains(c)) {
        push(expand(t, home));
    }
    out
}

/// Parse one launchd plist (XML or binary). `None` when it is not a dictionary.
pub fn parse_plist(bytes: &[u8], file: &Path, home: &Path) -> Option<Job> {
    let plist::Value::Dictionary(d) =
        plist::Value::from_reader(std::io::Cursor::new(bytes)).ok()?
    else {
        return None;
    };
    let label = d
        .get("Label")
        .and_then(|v| v.as_string())
        .map(str::to_string)
        .or_else(|| file.file_stem().map(|s| s.to_string_lossy().into_owned()))?;
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut add = |p: PathBuf| {
        if !paths.contains(&p) {
            paths.push(p);
        }
    };
    for key in [
        "WorkingDirectory",
        "Program",
        "StandardOutPath",
        "StandardErrorPath",
    ] {
        if let Some(p) = d.get(key).and_then(|v| v.as_string()) {
            expand(p, home).into_iter().for_each(&mut add);
        }
    }
    if let Some(args) = d.get("ProgramArguments").and_then(|v| v.as_array()) {
        for a in args.iter().filter_map(|v| v.as_string()) {
            expand(a, home).into_iter().for_each(&mut add);
            path_tokens(a, home).into_iter().for_each(&mut add);
        }
    }
    Some(Job {
        source: Source::Launchd,
        label,
        origin: Some(file.display().to_string()),
        disabled: d.get("Disabled").and_then(|v| v.as_boolean()) == Some(true),
        paths,
    })
}

/// The `*.plist` paths among directory entries, and how many entries could not be read.
/// A skipped entry could be a job, so the caller must treat any error as an incomplete scan.
fn plist_files(entries: impl Iterator<Item = std::io::Result<PathBuf>>) -> (Vec<PathBuf>, usize) {
    let mut files = Vec::new();
    let mut errors = 0;
    for entry in entries {
        match entry {
            Ok(p) if p.extension().is_some_and(|x| x == "plist") => files.push(p),
            Ok(_) => {}
            Err(_) => errors += 1,
        }
    }
    (files, errors)
}

/// Read every `*.plist` in `dirs`. Missing directories are skipped (the system ones may be
/// absent); a directory that exists but cannot be read, and unparsable plists, are named in
/// the returned note, which makes the scheduled check unknown.
pub fn read_launchd(dirs: &[PathBuf], home: &Path) -> (Vec<Job>, Option<String>) {
    use std::io::Read;
    let mut jobs = Vec::new();
    let mut bad = 0;
    let mut unreadable: Vec<String> = Vec::new();
    for dir in dirs {
        let rd = match std::fs::read_dir(dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                unreadable.push(crate::tilde(&dir.display().to_string()));
                continue;
            }
        };
        let (mut files, errors) = plist_files(rd.map(|e| e.map(|e| e.path())));
        if errors > 0 {
            unreadable.push(format!(
                "{} ({errors} entr{} unreadable)",
                crate::tilde(&dir.display().to_string()),
                if errors == 1 { "y" } else { "ies" }
            ));
        }
        files.sort();
        for f in files {
            let mut buf = Vec::new();
            let read = std::fs::File::open(&f)
                .and_then(|h| h.take(PLIST_MAX).read_to_end(&mut buf))
                .is_ok();
            match read.then(|| parse_plist(&buf, &f, home)).flatten() {
                Some(j) => jobs.push(j),
                None => bad += 1,
            }
        }
    }
    let mut parts: Vec<String> = Vec::new();
    if bad > 0 {
        parts.push(format!(
            "{bad} launchd plist(s) could not be read or parsed"
        ));
    }
    if !unreadable.is_empty() {
        parts.push(format!(
            "launchd folder(s) not readable: {}",
            unreadable.join(", ")
        ));
    }
    let note = (!parts.is_empty()).then(|| parts.join("; "));
    (jobs, note)
}

/// Parse `crontab -l` output: one job per schedule line. Comments, blank lines and
/// environment assignments (`NAME=value`) are skipped.
pub fn parse_crontab(text: &str, home: &Path) -> Vec<Job> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter(|l| {
            let first = l.split_whitespace().next().unwrap_or("");
            !first.contains('=') || first.starts_with('@')
        })
        .filter_map(|l| {
            let paths = path_tokens(l, home);
            (!paths.is_empty()).then(|| {
                let mut label: String = l.chars().take(LINE_MAX).collect();
                if l.chars().count() > LINE_MAX {
                    label.push('~');
                }
                Job {
                    source: Source::Cron,
                    label,
                    origin: None,
                    disabled: false,
                    paths,
                }
            })
        })
        .collect()
}

/// Run `crontab -l` for the current user. "no crontab" is an empty list, not an error.
pub fn read_crontab(home: &Path, timeout: Duration) -> Result<Vec<Job>, String> {
    let mut cmd = Command::new("/usr/bin/crontab");
    cmd.arg("-l");
    match git::exec(cmd, timeout) {
        GitOut::Done {
            code: 0, stdout, ..
        } => Ok(parse_crontab(&stdout, home)),
        GitOut::Done { stderr, .. } if stderr.contains("no crontab") => Ok(Vec::new()),
        GitOut::NotInstalled => Ok(Vec::new()),
        other => Err(format!(
            "crontab -l: {}",
            other.ok().err().unwrap_or_default()
        )),
    }
}

/// Every launchd and cron job on this machine, with paths also in canonical form (so
/// `/tmp/x` in a plist matches a worktree under `/private/tmp/x`). Notes say what could not
/// be read.
pub fn collect(home: &Path, timeout: Duration) -> (Vec<Job>, Vec<String>) {
    let mut notes = Vec::new();
    let (mut jobs, note) = read_launchd(&launchd_dirs(home), home);
    notes.extend(note);
    match read_crontab(home, timeout) {
        Ok(c) => jobs.extend(c),
        Err(e) => notes.push(format!("scheduled jobs: {e}")),
    }
    for j in &mut jobs {
        let extra: Vec<PathBuf> = j
            .paths
            .iter()
            .map(|p| crate::discover::canon_lenient(p))
            .filter(|c| !j.paths.contains(c))
            .collect();
        j.paths.extend(extra);
    }
    (jobs, notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = "/Users/u";

    const AGENT: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>com.example.recap</string>
  <key>ProgramArguments</key>
  <array>
    <string>/bin/zsh</string>
    <string>-lc</string>
    <string>cd ~/repos/wt/recap &amp;&amp; ./run.sh --out "/Users/u/My Logs/recap.log"</string>
  </array>
  <key>WorkingDirectory</key><string>/Users/u/repos/wt/work dir</string>
  <key>StandardOutPath</key><string>~/logs/recap.out</string>
  <key>StandardErrorPath</key><string>/Users/u/repos/wt/errs/recap.err</string>
  <key>StartCalendarInterval</key><dict><key>Hour</key><integer>6</integer></dict>
</dict>
</plist>"#;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn plist_keys_and_arguments() {
        let j = parse_plist(
            AGENT.as_bytes(),
            Path::new("/Users/u/Library/LaunchAgents/com.example.recap.plist"),
            Path::new(HOME),
        )
        .unwrap();
        assert_eq!(j.label, "com.example.recap");
        assert_eq!(j.source, Source::Launchd);
        assert!(!j.disabled);
        for want in [
            "/Users/u/repos/wt/recap",
            "/Users/u/My Logs/recap.log",
            "/Users/u/repos/wt/work dir",
            "/Users/u/logs/recap.out",
            "/Users/u/repos/wt/errs/recap.err",
            "/bin/zsh",
        ] {
            assert!(j.paths.contains(&p(want)), "{want} not in {:?}", j.paths);
        }
        // Matching is by whole path components, and covers the worktree root itself.
        assert!(j.references(&[Path::new("/Users/u/repos/wt/recap")]));
        assert!(j.references(&[Path::new("/Users/u/repos/wt/work dir")]));
        assert!(j.references(&[Path::new("/Users/u/repos/wt/errs")]));
        assert!(!j.references(&[Path::new("/Users/u/repos/wt/rec")]));
        assert!(!j.references(&[Path::new("/Users/u/repos/wt/recap-old")]));
        assert!(j
            .describe()
            .starts_with("launchd job com.example.recap (/Users/u/Library/LaunchAgents"));
    }

    #[test]
    fn plist_binary_program_disabled_and_no_label() {
        let mut d = plist::Dictionary::new();
        d.insert("Program".into(), "/opt/wt/tool/bin/x".into());
        d.insert("Disabled".into(), true.into());
        let mut buf = Vec::new();
        plist::Value::Dictionary(d)
            .to_writer_binary(&mut buf)
            .unwrap();
        let j = parse_plist(&buf, Path::new("/L/org.x.tool.plist"), Path::new(HOME)).unwrap();
        assert_eq!(j.label, "org.x.tool");
        assert!(j.disabled);
        assert!(j.references(&[Path::new("/opt/wt/tool")]));
        assert!(j.describe().ends_with(", plist sets Disabled"));
        assert!(parse_plist(b"not a plist", Path::new("/L/a.plist"), Path::new(HOME)).is_none());
    }

    #[test]
    fn plist_files_counts_entry_errors() {
        let entries = vec![
            Ok(PathBuf::from("/L/a.plist")),
            Ok(PathBuf::from("/L/notes.txt")),
            Err(std::io::Error::other("entry failed")),
            Ok(PathBuf::from("/L/b.plist")),
        ];
        let (files, errors) = plist_files(entries.into_iter());
        assert_eq!(
            files,
            vec![PathBuf::from("/L/a.plist"), PathBuf::from("/L/b.plist")]
        );
        assert_eq!(errors, 1);
    }

    #[test]
    fn launchd_dir_read_skips_missing_and_counts_bad() {
        let d = std::env::temp_dir().join(format!("procwho-wt-sched-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("com.example.recap.plist"), AGENT).unwrap();
        std::fs::write(d.join("broken.plist"), "<plist><dict>").unwrap();
        std::fs::write(d.join("notes.txt"), "/Users/u/repos/wt/recap").unwrap();
        let (jobs, note) = read_launchd(&[d.clone(), d.join("absent")], Path::new(HOME));
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].label, "com.example.recap");
        assert_eq!(
            note.as_deref(),
            Some("1 launchd plist(s) could not be read or parsed")
        );
        // A path that exists but is not a readable folder is named, not skipped.
        let (_, note) = read_launchd(&[d.join("notes.txt")], Path::new(HOME));
        assert!(
            note.as_deref().unwrap_or("").contains("not readable"),
            "{note:?}"
        );
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn crontab_lines() {
        let text = "\
# m h dom mon dow command
SHELL=/bin/zsh
PATH=/Users/u/repos/wt/recap/bin:/usr/bin

0 6 * * * cd ~/repos/wt/recap && ./daily.sh >> $HOME/logs/daily.log 2>&1
@reboot /Users/u/repos/wt/boot/start.sh
*/5 * * * * curl -s https://example.com/ping
";
        let jobs = parse_crontab(text, Path::new(HOME));
        assert_eq!(jobs.len(), 2, "{jobs:?}");
        assert_eq!(jobs[0].source, Source::Cron);
        assert!(jobs[0].label.starts_with("0 6 * * * cd ~/repos/wt/recap"));
        assert!(jobs[0].references(&[Path::new("/Users/u/repos/wt/recap")]));
        assert!(jobs[0].references(&[Path::new("/Users/u/logs")]));
        assert!(jobs[1].references(&[Path::new("/Users/u/repos/wt/boot")]));
        // Environment lines are not jobs, even when they mention a worktree.
        assert!(!jobs
            .iter()
            .any(|j| j.label.starts_with("PATH=") || j.label.starts_with("SHELL=")));
        assert_eq!(
            jobs[1].describe(),
            "crontab line `@reboot /Users/u/repos/wt/boot/start.sh`"
        );
        let long = format!("0 * * * * /x/{}", "a".repeat(400));
        assert!(parse_crontab(&long, Path::new(HOME))[0]
            .label
            .ends_with('~'));
    }
}
