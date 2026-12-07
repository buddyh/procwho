//! Recent agent sessions and the working directories they ran in, read from the session files
//! Claude Code and Codex keep on disk. Only files modified in the last `days` days count, at
//! most [`MAX_FILES`] of them. Every `"cwd"` field in a file counts, wherever it is: a session
//! can move into a worktree partway through. No message text is kept.
//!
//! Session files are append-only JSONL and can be large, so procwho keeps a small index in its
//! own state directory (`<state>/session-cwds-v2.json`): per file, how many bytes were read and
//! which cwds they held. A scan reads only what was appended since, at most [`READ_BUDGET`]
//! bytes. A file not fully indexed yet makes the scan partial, never "no session".
//!
//! - Claude Code: `$CLAUDE_CONFIG_DIR/projects/*/*.jsonl`, else `~/.claude/projects/*/*.jsonl`.
//! - Codex: `~/.codex/sessions/YYYY/MM/DD/*.jsonl`, any day folder (a thread started weeks ago
//!   can still be active).

use crate::model::Config;
use regex::bytes::Regex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Most session files considered per scan, newest first.
pub const MAX_FILES: usize = 3000;
/// Most bytes of session files read per scan; the index carries the rest to the next scan.
pub const READ_BUDGET: u64 = 1 << 30;
/// Distinct working directories kept per file; more makes that file partial.
const CWDS_PER_FILE: usize = 256;
/// Read size; matches spanning two reads are caught by keeping an overlap.
const CHUNK: usize = 4 << 20;
const OVERLAP: usize = 4096;
/// The index file. Its name carries a version: when the way cwds are read changes, a new name
/// makes every file read again, since entries saved by the old reader are never reparsed.
/// v2: `file://` cwds count.
const INDEX_FILE: &str = "session-cwds-v2.json";
/// Index files of earlier versions, removed once the current one is saved.
const OLD_INDEX_FILES: &[&str] = &["session-cwds.json"];

/// One session file and one working directory it records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentSession {
    /// `Claude Code` or `Codex`.
    pub agent: String,
    pub cwd: String,
    /// When the session file was last written (Unix seconds).
    pub modified_unix: i64,
    pub file: String,
}

/// Result of [`recent_sessions`].
#[derive(Debug, Clone, Default, Serialize)]
pub struct SessionScan {
    pub sessions: Vec<AgentSession>,
    /// Session directories that exist and were read.
    pub checked: Vec<String>,
    /// False when a directory could not be read or the file limit was reached: a missing
    /// match is then not evidence of no session.
    pub complete: bool,
    pub days: u32,
    pub notes: Vec<String>,
}

/// The Claude Code configuration directory: `$CLAUDE_CONFIG_DIR`, else `~/.claude`.
pub fn claude_dir(home: &Path) -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".claude"))
}

/// What the index knows about one session file.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Indexed {
    /// Bytes read so far (the file's size when last read).
    read: u64,
    /// The file's inode, to notice a file replaced under the same name.
    ino: u64,
    cwds: Vec<String>,
    /// More distinct cwds than kept were seen.
    overflow: bool,
}

fn cwd_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#""cwd"\s*:\s*("(?:[^"\\]|\\.){1,1024}")"#).unwrap())
}

/// An absolute path, or a `file://` URL (Codex writes both) turned back into one.
///
/// ```
/// use procwho_proc::sessions::local_path;
/// assert_eq!(local_path("/w/a").as_deref(), Some("/w/a"));
/// assert_eq!(local_path("file:///w/my%20app").as_deref(), Some("/w/my app"));
/// assert_eq!(local_path("file://localhost/w/a").as_deref(), Some("/w/a"));
/// assert_eq!(local_path("file://host/w/a"), None);
/// assert_eq!(local_path("relative/a"), None);
/// ```
pub fn local_path(cwd: &str) -> Option<String> {
    if cwd.starts_with('/') {
        return Some(cwd.to_string());
    }
    let rest = cwd.strip_prefix("file://")?;
    // `file://localhost/x` names this machine too.
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    if !rest.starts_with('/') {
        return None; // a remote host, not this machine
    }
    // Percent-decode; a malformed escape stays as written.
    let b = rest.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).ok()
}

fn add_cwds(bytes: &[u8], e: &mut Indexed) {
    for c in cwd_re().captures_iter(bytes) {
        let Ok(cwd) = serde_json::from_slice::<String>(&c[1]) else {
            continue;
        };
        let Some(cwd) = local_path(&cwd) else {
            continue;
        };
        if !e.cwds.contains(&cwd) {
            if e.cwds.len() < CWDS_PER_FILE {
                e.cwds.push(cwd);
            } else {
                e.overflow = true;
            }
        }
    }
}

/// Read `path` from `e.read` to `size`, adding its cwds to `e`. A resumed read starts
/// [`OVERLAP`] bytes early, so a record cut off by the last scan is seen whole. Returns the
/// bytes read, or `None` when the file could not be read (then `e` is unchanged).
fn read_from(path: &Path, e: &mut Indexed, size: u64) -> Option<u64> {
    use std::io::{Read, Seek, SeekFrom};
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    if !f.metadata().ok()?.is_file() {
        return None;
    }
    let start = e.read.min(size).saturating_sub(OVERLAP as u64);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut next = e.clone();
    let mut buf = vec![0u8; CHUNK + OVERLAP];
    let mut keep = 0usize;
    let mut total = 0u64;
    let mut f = f.take(size - start);
    loop {
        let n = f.read(&mut buf[keep..]).ok()?;
        if n == 0 {
            break;
        }
        total += n as u64;
        let end = keep + n;
        add_cwds(&buf[..end], &mut next);
        keep = end.min(OVERLAP);
        buf.copy_within(end - keep..end, 0);
    }
    next.read = start + total;
    *e = next;
    Some(total)
}

/// Distinct `"cwd"` values anywhere in a JSONL session file.
pub fn cwds_in(path: &Path) -> Vec<String> {
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let mut e = Indexed::default();
    read_from(path, &mut e, size);
    e.cwds
}

fn load_index(state: &Path) -> BTreeMap<String, Indexed> {
    crate::config::read_bounded(&state.join(INDEX_FILE), 64 << 20)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_index(state: &Path, index: &BTreeMap<String, Indexed>) -> std::io::Result<()> {
    std::fs::create_dir_all(state)?;
    let path = state.join(INDEX_FILE);
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(
        &tmp,
        serde_json::to_vec(index).map_err(std::io::Error::other)?,
    )?;
    std::fs::rename(&tmp, &path)?;
    for old in OLD_INDEX_FILES {
        let _ = std::fs::remove_file(state.join(old));
    }
    Ok(())
}

/// Every `*.jsonl` file modified since `since`, in `root` and in folders up to `depth` levels
/// below it. `complete` turns false when a folder, an entry or a file's details could not be
/// read; only something that is not there (`NotFound`) is skipped quietly.
fn jsonl_files(root: &Path, depth: usize, since: i64, complete: &mut bool) -> Vec<(i64, PathBuf)> {
    let mut out = Vec::new();
    let mut dirs = vec![(root.to_path_buf(), 0)];
    while let Some((d, level)) = dirs.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            *complete = false;
            continue;
        };
        for e in rd {
            let Ok(e) = e else {
                *complete = false;
                continue;
            };
            let p = e.path();
            // Follows symlinks, as the reads that come after do.
            let meta = match std::fs::metadata(&p) {
                Ok(m) => m,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => {
                    *complete = false;
                    continue;
                }
            };
            if meta.is_dir() {
                if level < depth {
                    dirs.push((p, level + 1));
                }
            } else if meta.is_file()
                && p.extension().is_some_and(|x| x == "jsonl")
                && meta.mtime() >= since
            {
                out.push((meta.mtime(), p));
            }
        }
    }
    out
}

/// Session files under one agent's session folder. A folder that is not there adds nothing;
/// one that cannot be read, wholly or in part, makes the scan incomplete.
fn agent_files(
    scan: &mut SessionScan,
    root: &Path,
    agent: &'static str,
    depth: usize,
    since: i64,
) -> Vec<(i64, &'static str, PathBuf)> {
    match std::fs::metadata(root) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            scan.complete = false;
            scan.notes.push(format!(
                "{agent} sessions not read: {} ({})",
                root.display(),
                e.kind()
            ));
            return Vec::new();
        }
        Ok(_) => {}
    }
    if let Err(e) = std::fs::read_dir(root) {
        scan.complete = false;
        scan.notes.push(format!(
            "{agent} sessions not read: {} ({})",
            root.display(),
            e.kind()
        ));
        return Vec::new();
    }
    scan.checked.push(root.display().to_string());
    let mut ok = true;
    let files = jsonl_files(root, depth, since, &mut ok)
        .into_iter()
        .map(|(m, p)| (m, agent, p))
        .collect();
    if !ok {
        scan.complete = false;
        scan.notes
            .push(format!("some {agent} session folders could not be read"));
    }
    files
}

/// Session files of Claude Code and Codex written in the last `days` days, with their cwds.
pub fn recent_sessions(cfg: &Config, claude: &Path, days: u32, now: i64) -> SessionScan {
    scan_sessions(cfg, claude, days, now, READ_BUDGET)
}

/// [`recent_sessions`] with at most `read_budget` bytes read this scan.
fn scan_sessions(
    cfg: &Config,
    claude: &Path,
    days: u32,
    now: i64,
    read_budget: u64,
) -> SessionScan {
    let mut scan = SessionScan {
        complete: true,
        days,
        ..Default::default()
    };
    let since = now - i64::from(days) * 86400;
    // Claude Code: projects/<project>/<session>.jsonl. Codex: sessions/YYYY/MM/DD/*.jsonl.
    let mut files = agent_files(&mut scan, &claude.join("projects"), "Claude Code", 1, since);
    let codex = Path::new(&cfg.home).join(".codex/sessions");
    files.extend(agent_files(&mut scan, &codex, "Codex", 3, since));

    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    if files.len() > MAX_FILES {
        scan.complete = false;
        scan.notes.push(format!(
            "{} agent session files in the last {days} days; only the newest {MAX_FILES} were read",
            files.len()
        ));
        files.truncate(MAX_FILES);
    }
    let mut index = load_index(&cfg.state);
    let mut budget = read_budget;
    let (mut unread, mut partial) = (0usize, 0usize);
    let mut kept: BTreeMap<String, Indexed> = BTreeMap::new();
    for (m, agent, f) in files {
        let key = f.display().to_string();
        let Ok(meta) = std::fs::metadata(&f) else {
            partial += 1;
            continue;
        };
        let (size, ino) = (meta.len(), meta.ino());
        let mut e = index.remove(&key).unwrap_or_default();
        if e.ino != ino || e.read > size {
            // Replaced or truncated: start over.
            e = Indexed {
                ino,
                ..Default::default()
            };
        }
        if e.read < size && budget > 0 {
            // A file bigger than what is left of the budget is read in part; the index
            // remembers how far, and the next scan carries on from there.
            let end = size.min(e.read.saturating_add(budget));
            match read_from(&f, &mut e, end) {
                Some(n) => budget = budget.saturating_sub(n),
                None => partial += 1,
            }
        }
        if e.read < size {
            unread += 1;
        }
        if e.read < size || e.overflow {
            partial += 1;
        }
        for cwd in &e.cwds {
            scan.sessions.push(AgentSession {
                agent: agent.to_string(),
                cwd: cwd.clone(),
                modified_unix: m,
                file: key.clone(),
            });
        }
        kept.insert(key, e);
    }
    if unread > 0 {
        scan.notes.push(format!(
            "{unread} agent session file(s) not indexed yet ({} MB read this scan; later scans continue)",
            (read_budget - budget) >> 20
        ));
    }
    if partial > 0 {
        scan.complete = false;
        scan.notes.push(format!(
            "{partial} agent session file(s) not fully read (unreadable, too many working directories, or not indexed yet)"
        ));
    }
    // Only files still in the window are kept, so the index stays small.
    if let Err(e) = save_index(&cfg.state, &kept) {
        scan.notes
            .push(format!("agent session index not saved: {}", e.kind()));
    }
    scan
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_cwds_from_claude_and_codex_files_within_the_window() {
        let home = std::env::temp_dir().join(format!("procwho-sessions-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let claude = home.join(".claude");
        let proj = claude.join("projects").join("-w-feat");
        std::fs::create_dir_all(&proj).unwrap();
        // A long file: the first cwd is in the head, a later one only in the tail.
        let mut body = String::from("{\"type\":\"summary\"}\n{\"cwd\":\"/w/feat\",\"x\":1}\n");
        body.push_str(&"{\"pad\":\"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"}\n".repeat(3000));
        body.push_str("{\"cwd\":\"/w/feat \\\"q\\\"/sub\"}\n");
        std::fs::write(proj.join("a.jsonl"), body).unwrap();
        std::fs::write(proj.join("notes.txt"), "{\"cwd\":\"/nope\"}").unwrap();

        let now = crate::sys::now() as i64;
        let day = crate::sys::strftime("%Y/%m/%d", now as f64);
        let codex = home.join(".codex/sessions").join(day);
        std::fs::create_dir_all(&codex).unwrap();
        std::fs::write(
            codex.join("rollout-2026-01-02T03-04-05-0199a1b2-c3d4-e5f6-a7b8-c9d0e1f2a3b4.jsonl"),
            "{\"payload\":{\"cwd\":\"/w/other\",\"originator\":\"codex_cli_rs\"}}\n",
        )
        .unwrap();

        let cfg = Config {
            home: home.display().to_string(),
            state: home.join("state"),
            registry: home.join("none"),
        };
        // An index left by an earlier version, which skipped file:// cwds, claims a file is
        // fully read with none in it. It is ignored, so the file is read again.
        let url_file = proj.join("url-old.jsonl");
        std::fs::write(&url_file, "{\"cwd\":\"file:///w/old%20url\"}\n").unwrap();
        let stale = format!(
            r#"{{"{}":{{"read":{},"ino":{},"cwds":[],"overflow":false}}}}"#,
            url_file.display(),
            std::fs::metadata(&url_file).unwrap().len(),
            std::fs::metadata(&url_file).unwrap().ino()
        );
        std::fs::create_dir_all(&cfg.state).unwrap();
        std::fs::write(cfg.state.join("session-cwds.json"), stale).unwrap();
        let s = recent_sessions(&cfg, &claude, 7, now);
        assert!(
            s.sessions.iter().any(|x| x.cwd == "/w/old url"),
            "stale index reread"
        );
        assert!(!cfg.state.join("session-cwds.json").exists());
        std::fs::remove_file(&url_file).unwrap();
        let s = recent_sessions(&cfg, &claude, 7, now);
        assert!(s.complete, "{:?}", s.notes);
        assert_eq!(s.checked.len(), 2);
        let cwds: Vec<(&str, &str)> = s
            .sessions
            .iter()
            .map(|x| (x.agent.as_str(), x.cwd.as_str()))
            .collect();
        assert!(cwds.contains(&("Claude Code", "/w/feat")), "{cwds:?}");
        assert!(
            cwds.contains(&("Claude Code", "/w/feat \"q\"/sub")),
            "{cwds:?}"
        );
        assert!(cwds.contains(&("Codex", "/w/other")), "{cwds:?}");
        assert!(!cwds.iter().any(|c| c.1 == "/nope"));

        // A file with more distinct cwds than are kept makes the read partial.
        let many: String = (0..CWDS_PER_FILE + 1)
            .map(|n| format!("{{\"cwd\":\"/w/{n}\"}}\n"))
            .collect();
        std::fs::write(proj.join("many.jsonl"), many).unwrap();
        let s2 = recent_sessions(&cfg, &claude, 7, now);
        assert!(!s2.complete, "{:?}", s2.notes);
        std::fs::remove_file(proj.join("many.jsonl")).unwrap();

        // Appending to a file: the next scan reads only the new bytes and finds the new cwd,
        // even far from the head and tail.
        let mut long = std::fs::read(proj.join("a.jsonl")).unwrap();
        long.extend_from_slice(b"{\"cwd\":\"/w/mid\"}\n");
        long.extend(std::iter::repeat_n(b'x', 200_000));
        long.extend_from_slice(b"\n{\"cwd\":\"/w/feat\"}\n");
        std::fs::write(proj.join("a.jsonl"), &long).unwrap();
        let s3 = recent_sessions(&cfg, &claude, 7, now);
        assert!(s3.complete, "{:?}", s3.notes);
        assert!(
            s3.sessions.iter().any(|x| x.cwd == "/w/mid"),
            "mid-file cwd"
        );

        // Codex also records the cwd as a file:// URL; it counts as the same path.
        std::fs::write(
            proj.join("url.jsonl"),
            "{\"cwd\":\"file:///w/url%20only\"}\n",
        )
        .unwrap();
        let s4 = recent_sessions(&cfg, &claude, 7, now);
        assert!(
            s4.sessions.iter().any(|x| x.cwd == "/w/url only"),
            "file:// cwd"
        );
        let idx = load_index(&cfg.state);
        let e = &idx[&proj.join("a.jsonl").display().to_string()];
        assert_eq!(e.read, long.len() as u64);

        // A cwd cut off at the end of one scan is found once the rest is appended.
        let mut cut = long.clone();
        cut.extend_from_slice(b"{\"cwd\":\"/w/sp");
        std::fs::write(proj.join("a.jsonl"), &cut).unwrap();
        let s4 = recent_sessions(&cfg, &claude, 7, now);
        assert!(!s4.sessions.iter().any(|x| x.cwd.starts_with("/w/sp")));
        cut.extend_from_slice(b"lit\"}\n");
        std::fs::write(proj.join("a.jsonl"), &cut).unwrap();
        let s5 = recent_sessions(&cfg, &claude, 7, now);
        assert!(s5.sessions.iter().any(|x| x.cwd == "/w/split"), "split cwd");

        // A file bigger than the read budget is indexed a part per scan, and finished.
        let big = proj.join("big.jsonl");
        let mut body = b"{\"cwd\":\"/w/big-head\"}\n".to_vec();
        body.extend(std::iter::repeat_n(b'x', 50_000));
        body.extend_from_slice(b"\n{\"cwd\":\"/w/big-tail\"}\n");
        std::fs::write(&big, &body).unwrap();
        let mut found_tail = false;
        let mut finished = false;
        for _ in 0..10 {
            let s = scan_sessions(&cfg, &claude, 7, now, 20_000);
            found_tail |= s.sessions.iter().any(|x| x.cwd == "/w/big-tail");
            if s.complete {
                finished = true;
                break;
            }
        }
        assert!(finished && found_tail);
        std::fs::remove_file(&big).unwrap();

        // Files older than the window are not read.
        let s = recent_sessions(&cfg, &claude, 7, now + 30 * 86400);
        assert!(s.sessions.is_empty());

        // A project folder that cannot be listed makes the scan incomplete.
        use std::os::unix::fs::PermissionsExt;
        let locked = claude.join("projects").join("-w-locked");
        std::fs::create_dir_all(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let s6 = recent_sessions(&cfg, &claude, 7, now);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!s6.complete, "{:?}", s6.notes);

        // No session directories: nothing to read, and that is complete.
        let empty = recent_sessions(&cfg, &home.join("absent"), 7, now);
        assert!(empty.sessions.iter().all(|x| x.agent == "Codex"));
        std::fs::remove_dir_all(&home).unwrap();
    }
}
