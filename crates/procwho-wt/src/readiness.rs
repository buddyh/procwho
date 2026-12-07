//! Removal readiness: the checklist a merged worktree must pass to be `ready`.
//!
//! Every check is `pass`, `fail` or `unknown`. A worktree is ready only when every check
//! passes; a failed, unknown, unchecked or stale fact is a blocker. Each check carries the
//! evidence it was decided from and one read-only shell command to verify it by hand. No check
//! ever suggests a command that changes anything.

use crate::size::{TreeFacts, REBUILDABLE};
use crate::{fmt_age, tilde, MergeBasis, Verdict, Worktree};
use serde::Serialize;
use std::path::{Path, PathBuf};

/// Outcome of one check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Pass,
    Fail,
    Unknown,
}

/// One readiness check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Check {
    /// Stable id, e.g. `last-seen`. See [`IDS`].
    pub id: &'static str,
    pub status: Status,
    /// What was found, in plain words.
    pub evidence: String,
    /// One read-only shell command that shows the same fact.
    pub verify: String,
}

/// Every check id, in report order. `open-pr` is present only with `--pr`.
pub const IDS: [&str; 16] = [
    "verdict",
    "merged",
    "clean",
    "unpushed",
    "fetch",
    "in-use",
    "last-seen",
    "scheduled",
    "recent-writes",
    "agent-session",
    "stash",
    "reflog",
    "dependent-branches",
    "nested-repos",
    "ignored-data",
    "open-pr",
];

/// An input that was read, could not be read, or was not asked for.
#[derive(Debug, Clone, Default)]
pub enum Input<T> {
    /// Not collected (for example `--no-procs`, or a library caller that did not supply it).
    #[default]
    Unchecked,
    /// Collection failed; the text says why.
    Failed(String),
    Read(T),
}

/// A working directory procwho's own history saw a process in.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SeenUse {
    pub cwd: String,
    pub workload: String,
    pub kind: String,
    pub last_unix: i64,
}

/// The process history (`procwho watch` / `procwho sample`) as the readiness checks use it.
#[derive(Debug, Clone, Default)]
pub struct SeenHistory {
    pub uses: Vec<SeenUse>,
    pub oldest_sample: Option<i64>,
    pub newest_sample: Option<i64>,
    pub samples: i64,
    /// Longest stretch between consecutive samples; `None` with fewer than two samples.
    pub max_gap: Option<i64>,
    /// The database file, for the verify command.
    pub db: PathBuf,
}

/// One agent session file and a working directory it records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentSession {
    pub agent: String,
    pub cwd: String,
    pub modified_unix: i64,
    pub file: String,
}

/// Recent agent sessions, as read by the caller (procwho-proc).
#[derive(Debug, Clone, Default)]
pub struct Sessions {
    pub sessions: Vec<AgentSession>,
    /// Session directories that were read.
    pub checked: Vec<String>,
    /// False when a directory could not be read or a file limit was reached.
    pub complete: bool,
    pub days: u32,
    /// What could not be read, for the report notes.
    pub notes: Vec<String>,
}

/// Paths a user-configured keep provider named.
#[derive(Debug, Clone)]
pub struct KeepSource {
    pub name: String,
    pub jobs: Vec<crate::schedule::Job>,
    /// The provider ran (or its cache was within TTL); false means its paths are unknown.
    pub complete: bool,
}

/// For "not seen" to count, the newest history sample must be at most this old, and no two
/// consecutive samples may be further apart: a job can run unseen inside a gap.
pub const HISTORY_MAX_GAP_SECS: i64 = 3600;
/// A write this long after git last touched the worktree counts as a write.
pub const WRITE_SLACK_SECS: i64 = 60;

/// Everything the checks are decided from, gathered by the scan.
pub struct Inputs<'a> {
    pub w: &'a Worktree,
    /// The verdict before readiness (`review` for a merged, clean, idle candidate).
    pub decided: Verdict,
    pub now: i64,
    pub has_remotes: Option<bool>,
    /// The repository's common git dir.
    pub git_dir: Option<&'a Path>,
    /// Latest time git moved this worktree's HEAD (checkout, commit, reset: HEAD and its
    /// reflog) or committed its tip; times in the future are ignored. Not the index, which any
    /// status rewrites.
    pub git_baseline: Option<i64>,
    /// Tracked files marked assume-unchanged or skip-worktree (present on disk): git status
    /// cannot see changes to them. `Err` when the listing failed.
    pub hidden: Result<Vec<String>, String>,
    /// The branch's name and every earlier name from its rename history.
    pub branch_names: Vec<String>,
    /// Commits only this worktree's HEAD reflog reaches that came after its tip: logged after
    /// it or committed later (short shas).
    pub reflog_only: Result<Vec<String>, String>,
    /// Git operations left in progress in this worktree (rebase, merge, cherry-pick, ...).
    pub in_progress: Vec<&'static str>,
    pub tree: Option<&'a Result<TreeFacts, String>>,
    /// `Err` when the ignored-file listing failed or did not run.
    pub ignored_checked: Result<(), String>,
    pub seen: &'a Input<SeenHistory>,
    pub seen_here: Vec<&'a SeenUse>,
    pub sessions: &'a Input<Sessions>,
    pub sessions_here: Vec<&'a AgentSession>,
    /// Why scheduled jobs are not fully known, if they are not.
    pub schedules_incomplete: Vec<String>,
    pub stashes: &'a Result<Vec<(String, String)>, String>,
    pub dependents: Result<Vec<String>, String>,
    /// `None` without `--pr`.
    pub open_pr: Option<Result<Option<u64>, String>>,
    pub github_repo: Option<&'a str>,
    pub fetch_max_days: u32,
    pub recent_days: u32,
    pub history_min_hours: u32,
    pub home: &'a Path,
    pub claude_dir: Option<&'a Path>,
}

/// Quote for a POSIX shell: bare when it is plainly safe, else single quotes.
///
/// ```
/// use procwho_wt::readiness::shq;
/// assert_eq!(shq("/w/feat-1"), "/w/feat-1");
/// assert_eq!(shq("/w/it's here"), r"'/w/it'\''s here'");
/// ```
pub fn shq(s: &str) -> String {
    if !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/._-+@:,=".contains(&b))
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

/// `find` arguments that skip rebuildable directories, as the walk does.
fn prune_rebuildable() -> String {
    let mut names: Vec<String> = REBUILDABLE.iter().map(|n| format!("-name {n}")).collect();
    names.push("-name '*.egg-info'".into());
    format!("\\( {} \\) -prune", names.join(" -o "))
}

/// Whether a stash subject was made on this branch (or, detached, at this commit).
///
/// ```
/// use procwho_wt::readiness::stash_on;
/// assert!(stash_on("WIP on feat: 1a2b3c4 msg", Some("feat"), None));
/// assert!(stash_on("On feat: keep this", Some("feat"), None));
/// assert!(!stash_on("On feature: x", Some("feat"), None));
/// assert!(stash_on("WIP on (no branch): 1a2b3c4 m", None, Some("1a2b3c4d5e")));
/// assert!(!stash_on("On (no branch): keep this", None, Some("1a2b3c4d5e")));
/// ```
pub fn stash_on(subject: &str, branch: Option<&str>, head: Option<&str>) -> bool {
    let rest = subject
        .strip_prefix("WIP on ")
        .or_else(|| subject.strip_prefix("On "));
    let Some(rest) = rest else { return false };
    match branch {
        Some(b) => rest.strip_prefix(b).is_some_and(|r| r.starts_with(':')),
        None => rest
            .strip_prefix("(no branch): ")
            .and_then(|r| r.split_whitespace().next())
            .zip(head)
            .is_some_and(|(abbr, h)| abbr.len() >= 7 && h.starts_with(abbr)),
    }
}

/// The open PR for a worktree: matched by branch name, or by tip (a branch pushed under
/// another name has the same head). A full list with no match is unknown: the PR may be past
/// its end.
pub fn open_pr_for(
    prs: &[crate::pr::MergedPr],
    branch: Option<&str>,
    head: Option<&str>,
) -> Result<Option<u64>, String> {
    let lim = crate::pr::LIST_LIMIT;
    match prs
        .iter()
        .find(|p| branch == Some(p.head_ref_name.as_str()) || head == Some(p.head_ref_oid.as_str()))
    {
        Some(p) => Ok(Some(p.number)),
        None if prs.len() >= lim => Err(format!(
            "{lim} or more open PRs; only the first {lim} were listed"
        )),
        None => Ok(None),
    }
}

/// Extended regex for a `"cwd"` field naming `path` as a whole path (ending at `"` or `/`,
/// so `/w/a` does not match `/w/ab`), plain or as a `file://` URL.
pub fn session_needle(path: &str) -> String {
    let ere = |s: &str| -> String {
        s.chars()
            .flat_map(|c| {
                if "\\.^$*+?()[]{}|".contains(c) {
                    vec!['\\', c]
                } else {
                    vec![c]
                }
            })
            .collect()
    };
    // A file:// URL may percent-encode anything but unreserved characters.
    let encoded: String = path
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"/_.~-".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    let raw = ere(path);
    let url = if encoded == path {
        format!("file://(localhost)?{raw}")
    } else {
        format!("file://(localhost)?({raw}|{})", ere(&encoded))
    };
    format!("\"cwd\":\"({raw}|{url})(\"|/)")
}

fn check(id: &'static str, status: Status, evidence: String, verify: String) -> Check {
    Check {
        id,
        status,
        evidence,
        verify,
    }
}

fn ago(now: i64, t: i64) -> String {
    format!("{} ago", fmt_age((now - t).max(0)))
}

/// Build every check for one worktree.
pub fn evaluate(i: &Inputs<'_>) -> Vec<Check> {
    use Status::*;
    let w = i.w;
    let wt = shq(&w.path);
    let target = w.default_branch.as_deref().unwrap_or("the default branch");
    let dref = shq(w.default_branch.as_deref().unwrap_or("origin/main"));
    let repo = i
        .git_dir
        .map(|g| shq(&g.display().to_string()))
        .unwrap_or_else(|| shq(&w.repo_path));
    let git = format!("git --no-optional-locks -C {wt}");
    let mut out: Vec<Check> = Vec::new();

    // verdict
    let why = w
        .reasons
        .iter()
        .rev()
        .find(|r| !r.starts_with("no live process") && !r.starts_with("in-use"))
        .cloned()
        .unwrap_or_default();
    // The main checkout holds the repository's git directory: refs, stashes and every
    // linked worktree's metadata. It is never a leftover.
    let main = w.kind == "main";
    out.push(check(
        "verdict",
        if i.decided == Verdict::Review && !main {
            Pass
        } else {
            Fail
        },
        if main {
            "main checkout: removing it removes the repository's .git with every branch, stash and linked worktree".into()
        } else if i.decided == Verdict::Review {
            "merged, clean and not locked; no other label applies".into()
        } else {
            format!("verdict is {}: {why}", i.decided.as_str())
        },
        format!("git -C {wt} worktree list --porcelain"),
    ));

    // merged
    let (status, evidence, verify) = match w.merge_basis {
        Some(MergeBasis::Ancestor) => (
            Pass,
            format!("tip is an ancestor of {target}"),
            format!("{git} merge-base --is-ancestor HEAD {dref} && echo merged"),
        ),
        Some(MergeBasis::Content) => {
            // The scan's own check: merge in memory into a temp object dir, under a sandbox
            // that denies every other write, and compare with the default branch's tree.
            let objects = i
                .git_dir
                .map(|g| shq(&g.join("objects").display().to_string()))
                .unwrap_or_else(|| "OBJECTS".into());
            (
                Pass,
                format!(
                    "every change on the branch is already in {target} (squash or rebase merge)"
                ),
                format!(
                    "T=$(cd \"$(mktemp -d)\" && pwd -P) && [ \"$(GIT_OBJECT_DIRECTORY=\"$T\" GIT_ALTERNATE_OBJECT_DIRECTORIES={objects} /usr/bin/sandbox-exec -p \"(version 1)(allow default)(deny file-write*)(allow file-write* (subpath \\\"$T\\\"))(allow file-write-data (literal \\\"/dev/null\\\"))\" {git} merge-tree --write-tree --no-messages {dref} HEAD | head -1)\" = \"$({git} rev-parse {dref}^{{tree}})\" ] && echo content-merged"
                ),
            )
        }
        Some(MergeBasis::Pr) => {
            let n = w.pr_merged.as_ref().map(|p| p.number).unwrap_or_default();
            (
                Pass,
                format!("GitHub PR #{n} was merged with exactly this tip as its head"),
                format!(
                    "gh pr view {n} -R {} --json state,headRefOid,mergedAt",
                    shq(i.github_repo.unwrap_or("OWNER/REPO"))
                ),
            )
        }
        None => (
            if w.merged.is_none() { Unknown } else { Fail },
            if w.merged.is_none() {
                format!("could not determine whether merged into {target}")
            } else {
                format!("not merged into {target}")
            },
            format!("{git} log --oneline {dref}..HEAD"),
        ),
    };
    out.push(check("merged", status, evidence, verify));

    // clean
    let (status, evidence) = match (w.tracked_changes, w.untracked_files) {
        _ if !i.in_progress.is_empty() => (
            Fail,
            format!(
                "a git operation is in progress: {}",
                i.in_progress.join(", ")
            ),
        ),
        _ if i.hidden.as_ref().is_ok_and(|h| !h.is_empty()) => {
            let h = i.hidden.as_ref().map(Vec::as_slice).unwrap_or_default();
            (
                Fail,
                format!(
                    "{} file(s) marked assume-unchanged or skip-worktree, so status cannot see changes to them: {}",
                    h.len(),
                    h.iter().take(3).cloned().collect::<Vec<_>>().join(", ")
                ),
            )
        }
        _ if i.hidden.is_err() => (
            Unknown,
            format!(
                "could not list files hidden from status: {}",
                i.hidden.as_ref().err().cloned().unwrap_or_default()
            ),
        ),
        (Some(0), Some(0)) => (Pass, "no tracked changes, no untracked files".to_string()),
        (Some(t), Some(u)) => (
            Fail,
            format!("{t} tracked change(s), {u} untracked file(s)"),
        ),
        _ => (Unknown, "git status could not be read".to_string()),
    };
    out.push(check(
        "clean",
        status,
        evidence,
        // The long form also says when a rebase, merge or cherry-pick is in progress.
        format!("{git} status --untracked-files=normal; {git} ls-files -v | grep -E '^([a-z]|S) '"),
    ));

    // unpushed
    let (status, evidence) = match w.unpushed_commits {
        Some(0) => (
            Pass,
            "every commit is on a remote-tracking branch".to_string(),
        ),
        Some(n) if w.merge_basis.is_some() => (
            Pass,
            format!("{n} commit(s) on no remote, but their changes are in {target}"),
        ),
        Some(n) => (Fail, format!("{n} commit(s) on no remote")),
        None => (Unknown, "unpushed commits could not be counted".to_string()),
    };
    out.push(check(
        "unpushed",
        status,
        evidence,
        format!("{git} log --oneline HEAD --not --remotes"),
    ));

    // fetch
    let fetch_head = i
        .git_dir
        .map(|g| shq(&g.join("FETCH_HEAD").display().to_string()))
        .unwrap_or_else(|| "FETCH_HEAD".into());
    let limit = i64::from(i.fetch_max_days) * 86400;
    let (status, evidence) = match (i.has_remotes, w.fetch_age_secs) {
        (Some(false), _) => (
            Pass,
            format!("repo has no remotes; merge was checked against local {target}"),
        ),
        (_, None) => (
            Unknown,
            "never fetched (no FETCH_HEAD), so merge facts may be out of date".to_string(),
        ),
        (_, Some(a)) if a < 0 => (
            Unknown,
            "FETCH_HEAD is dated in the future, so its age says nothing".to_string(),
        ),
        (None, Some(_)) => (
            Unknown,
            "whether the repo has remotes could not be read".to_string(),
        ),
        (_, Some(a)) if a > limit => (
            Fail,
            format!(
                "last fetch {} ago, older than {} days: merge facts may be out of date",
                fmt_age(a),
                i.fetch_max_days
            ),
        ),
        (_, Some(a)) => (Pass, format!("last fetch {} ago", fmt_age(a))),
    };
    out.push(check(
        "fetch",
        status,
        evidence,
        format!("stat -f %Sm {fetch_head}"),
    ));

    // in-use
    let (status, evidence) = match w.in_use {
        Some(false) => (Pass, "no live process has its cwd here".to_string()),
        Some(true) => (
            Fail,
            format!(
                "{} live process(es): {}",
                w.in_use_procs.unwrap_or(0),
                w.in_use_workloads.join(", ")
            ),
        ),
        None => (
            Unknown,
            "live processes were not checked (--no-procs)".to_string(),
        ),
    };
    out.push(check(
        "in-use",
        status,
        evidence,
        format!("lsof -d cwd | grep -F -- {wt}"),
    ));

    // last-seen
    let db = match i.seen {
        Input::Read(h) => h.db.display().to_string(),
        _ => "~/.local/state/procwho/history.db".into(),
    };
    let lit = w.path.replace('\'', "''");
    let sql = format!(
        "SELECT name, kind, datetime(last_ts,'unixepoch','localtime') FROM cwd WHERE path = '{lit}' OR substr(path, 1, {}) = '{lit}/' ORDER BY last_ts DESC",
        w.path.chars().count() + 1
    );
    let last_seen_verify = format!("sqlite3 -readonly {} {}", shq(&db), shq(&sql));
    let (status, evidence) = match i.seen {
        Input::Unchecked => (Unknown, "process history was not checked".to_string()),
        Input::Failed(e) => (Unknown, format!("process history could not be read: {e}")),
        Input::Read(h) => {
            let newest = i.seen_here.iter().max_by_key(|u| u.last_unix);
            let span = match (h.oldest_sample, h.newest_sample) {
                (Some(o), Some(n)) => Some((o, n)),
                _ => None,
            };
            match (newest, span) {
                (Some(u), _) => (
                    Fail,
                    format!(
                        "seen in use {}: {} ({}){}",
                        ago(i.now, u.last_unix),
                        u.workload,
                        u.kind,
                        if i.seen_here.len() > 1 {
                            format!(", and {} other workload(s)", i.seen_here.len() - 1)
                        } else {
                            String::new()
                        }
                    ),
                ),
                (None, None) => (
                    Unknown,
                    "process history is empty (run `procwho watch` to record it)".to_string(),
                ),
                (None, Some((_, n))) if i.now - n > HISTORY_MAX_GAP_SECS => (
                    Unknown,
                    format!(
                        "process history is stale: last sample {} (is `procwho watch` running?)",
                        ago(i.now, n)
                    ),
                ),
                (None, Some(_)) if h.max_gap.is_none_or(|g| g > HISTORY_MAX_GAP_SECS) => (
                    Unknown,
                    format!(
                        "process history has a gap of {} between samples (allowed {})",
                        h.max_gap.map(fmt_age).unwrap_or_else(|| "?".into()),
                        fmt_age(HISTORY_MAX_GAP_SECS)
                    ),
                ),
                (None, Some((o, n))) if n - o < i64::from(i.history_min_hours) * 3600 => (
                    Unknown,
                    format!(
                        "process history covers only {}, needs {}h",
                        fmt_age(n - o),
                        i.history_min_hours
                    ),
                ),
                (None, Some((o, _))) => (
                    Pass,
                    format!(
                        "no process had its cwd here in the last {} of history ({} samples)",
                        fmt_age(i.now - o),
                        h.samples
                    ),
                ),
            }
        }
    };
    out.push(check("last-seen", status, evidence, last_seen_verify));

    // scheduled
    let mut sched_verify = format!(
        "grep -rlF -- {wt} {} /Library/LaunchAgents /Library/LaunchDaemons; crontab -l | grep -F -- {wt}",
        shq(&i.home.join("Library/LaunchAgents").display().to_string())
    );
    if w.scheduled_by
        .iter()
        .any(|s| s.source == crate::schedule::Source::Provider)
    {
        sched_verify.push_str("; procwho config");
    }
    let (status, evidence) = if !w.scheduled_by.is_empty() {
        let names: Vec<String> = w
            .scheduled_by
            .iter()
            .take(3)
            .map(|s| match s.source {
                crate::schedule::Source::Launchd => format!("launchd job {}", s.label),
                crate::schedule::Source::Cron => format!("crontab line `{}`", s.label),
                crate::schedule::Source::Provider => format!(
                    "{} (keep provider {})",
                    s.label,
                    s.origin.as_deref().unwrap_or("?")
                ),
            })
            .collect();
        (Fail, format!("referenced by {}", names.join("; ")))
    } else if !i.schedules_incomplete.is_empty() {
        (
            Unknown,
            format!(
                "scheduled jobs not fully read: {}",
                i.schedules_incomplete.join("; ")
            ),
        )
    } else {
        (
            Pass,
            "no launchd plist, crontab line or keep provider names a path here".to_string(),
        )
    };
    out.push(check("scheduled", status, evidence, sched_verify));

    // recent-writes
    let days = i.recent_days;
    let after = i
        .git_baseline
        .map(|b| {
            // BSD find takes neither @epoch nor ISO `Z`; it does take a UTC date like this.
            let t = crate::utc(b + WRITE_SLACK_SECS)
                .replace('T', " ")
                .replace('Z', " UTC");
            format!(" -newermt {}", shq(&t))
        })
        .unwrap_or_default();
    let writes_verify = format!(
        "find {wt} -name .git -prune -o {} -o -type f -mtime -{days}{after} ! -name .DS_Store -print",
        prune_rebuildable()
    );
    let (status, evidence) = match i.tree {
        None => (Unknown, "files were not walked".to_string()),
        Some(Err(e)) => (Unknown, format!("files could not be walked: {e}")),
        Some(Ok(t)) => {
            let recent = t
                .newest_write_unix
                .filter(|n| i.now - n < i64::from(days) * 86400);
            let path = t.newest_write_path.as_deref().unwrap_or("?");
            match (recent, i.git_baseline) {
                (Some(n), Some(b)) if n > b + WRITE_SLACK_SECS => (
                    Fail,
                    format!(
                        "{path} was written {}, after git last touched this worktree ({})",
                        ago(i.now, n),
                        ago(i.now, b)
                    ),
                ),
                (Some(n), None) => (
                    Unknown,
                    format!(
                        "{path} was written {}; when git last touched this worktree is unknown",
                        ago(i.now, n)
                    ),
                ),
                _ if t.truncated => (
                    Unknown,
                    "too many files to walk; newest write unknown".to_string(),
                ),
                _ if t.unreadable > 0 => (
                    Unknown,
                    format!(
                        "{} entries could not be read; newest write unknown",
                        t.unreadable
                    ),
                ),
                (Some(n), Some(_)) => (
                    Pass,
                    format!(
                        "newest write {} ({path}), not after git's last change",
                        ago(i.now, n)
                    ),
                ),
                (None, _) => (
                    Pass,
                    match t.newest_write_unix {
                        Some(n) => format!("newest write {} ({path})", ago(i.now, n)),
                        None => "no files outside rebuildable directories".to_string(),
                    },
                ),
            }
        }
    };
    out.push(check("recent-writes", status, evidence, writes_verify));

    // agent-session
    let claude = i
        .claude_dir
        .map(|c| c.join("projects").display().to_string())
        .unwrap_or_else(|| i.home.join(".claude/projects").display().to_string());
    let needle = session_needle(&w.path);
    // Read what the check reads: every session file written in the last `recent_days`, in
    // full. Directories, not file names: names hold ids that redaction would hide.
    let scan = |dir: &str, depth: &str| {
        format!(
            "find {dir} {depth}-name '*.jsonl' -mtime -{} -exec grep -lE -- {} {{}} +",
            i.recent_days,
            shq(&needle)
        )
    };
    let session_verify = match i.sessions_here.first() {
        Some(x) => scan(
            &Path::new(&x.file)
                .parent()
                .map(|d| shq(&d.display().to_string()))
                .unwrap_or_default(),
            "-maxdepth 1 ",
        ),
        None => format!(
            "{}; {}",
            scan(&shq(&claude), "-mindepth 2 -maxdepth 2 "),
            scan(
                &shq(&i.home.join(".codex/sessions").display().to_string()),
                "-maxdepth 4 "
            )
        ),
    };
    let (status, evidence) = match (i.sessions, i.sessions_here.first()) {
        (_, Some(s)) => (
            Fail,
            format!(
                "{} session written {} ran here ({}){}",
                s.agent,
                ago(i.now, s.modified_unix),
                tilde(&s.file),
                if i.sessions_here.len() > 1 {
                    format!(", and {} more", i.sessions_here.len() - 1)
                } else {
                    String::new()
                }
            ),
        ),
        (Input::Unchecked, None) => (Unknown, "agent sessions were not checked".to_string()),
        (Input::Failed(e), None) => (Unknown, format!("agent sessions could not be read: {e}")),
        (Input::Read(s), None) if !s.complete => (
            Unknown,
            "agent session files were only partly read".to_string(),
        ),
        (Input::Read(s), None) if s.checked.is_empty() => (
            Pass,
            "no Claude Code or Codex session directories on this machine".to_string(),
        ),
        (Input::Read(s), None) => (
            Pass,
            format!("no agent session in the last {} days ran here", s.days),
        ),
    };
    out.push(check("agent-session", status, evidence, session_verify));

    // stash
    let (status, evidence) = match i.stashes {
        Err(e) => (Unknown, format!("stash list could not be read: {e}")),
        Ok(all) => {
            let mine: Vec<String> = all
                .iter()
                .filter(|(_, s)| {
                    if i.branch_names.is_empty() {
                        stash_on(s, w.branch.as_deref(), w.head.as_deref())
                    } else {
                        i.branch_names
                            .iter()
                            .any(|b| stash_on(s, Some(b), w.head.as_deref()))
                    }
                })
                .map(|(r, s)| format!("{r} {s}"))
                .collect();
            // On a detached HEAD, a stash with its own message names no commit, so it cannot
            // be tied to (or ruled out for) this worktree.
            let untied = w.branch.is_none()
                && all.iter().any(|(_, s)| {
                    (s.starts_with("On (no branch):") || s.starts_with("WIP on (no branch):"))
                        && !stash_on(s, None, w.head.as_deref())
                });
            if mine.is_empty() && untied {
                (
                    Unknown,
                    "detached HEAD, and a stash made on a detached HEAD cannot be tied to a commit"
                        .to_string(),
                )
            } else if mine.is_empty() {
                (
                    Pass,
                    if i.branch_names.len() > 1 {
                        format!(
                            "no stash was made on this branch or its earlier names ({})",
                            i.branch_names[1..].join(", ")
                        )
                    } else {
                        "no stash was made on this branch".to_string()
                    },
                )
            } else {
                (
                    Fail,
                    format!("{} stash(es) made here: {}", mine.len(), mine.join("; ")),
                )
            }
        }
    };
    out.push(check(
        "stash",
        status,
        evidence,
        format!("git --no-optional-locks --git-dir={repo} stash list"),
    ));

    // reflog
    let (status, evidence) = match &i.reflog_only {
        Err(e) => (Unknown, format!("HEAD reflog could not be read: {e}")),
        Ok(v) if v.is_empty() => (
            Pass,
            "no commit that came after the tip is reachable only from this worktree's reflog"
                .to_string(),
        ),
        Ok(v) => (
            Fail,
            format!(
                "{}{} commit(s) that came after the tip are reachable only from this worktree's HEAD reflog, which removal drops: {}",
                v.len(),
                if v.len() >= 20 { "+" } else { "" },
                v.iter().take(5).cloned().collect::<Vec<_>>().join(", ")
            ),
        ),
    };
    out.push(check(
        "reflog",
        status,
        evidence,
        format!(
            "{git} log -1 --format='tip %h %ct' HEAD; {git} log --no-walk --format='%h %ct %s' $({git} rev-list $({git} log -g --format=%H HEAD) --not --branches --tags --remotes)"
        ),
    ));

    // dependent-branches
    let tip = match w.branch.as_deref() {
        Some(b) => shq(&format!("refs/heads/{b}")),
        None => format!("$({git} rev-parse HEAD)"),
    };
    let (status, evidence) = match &i.dependents {
        Err(e) => (
            Unknown,
            format!("branches built on it could not be listed: {e}"),
        ),
        Ok(v) if v.is_empty() => (
            Pass,
            "no unmerged local branch is built on top of this one".to_string(),
        ),
        Ok(v) => (
            Fail,
            format!("built on by unmerged branch(es): {}", v.join(", ")),
        ),
    };
    let gd = format!("git --no-optional-locks --git-dir={repo}");
    // A tip that is the default branch's own commit has nothing of its own to build on.
    let ancestor = w.merge_basis == Some(MergeBasis::Ancestor);
    let contains = if ancestor {
        format!(" --contains {tip}")
    } else {
        String::new()
    };
    let mut list = format!(
        "[ \"$({gd} rev-parse {tip})\" != \"$({gd} rev-parse {dref})\" ] && {gd} for-each-ref --format='%(refname:short)'{contains} --no-merged {dref} refs/heads"
    );
    for b in [
        w.branch.as_deref(),
        w.default_branch
            .as_deref()
            .map(|d| d.split_once('/').map_or(d, |x| x.1)),
    ]
    .into_iter()
    .flatten()
    {
        list.push_str(&format!(" | grep -vxF -- {}", shq(b)));
    }
    if ancestor {
        // Merged by ancestry: only branches that forked exactly at the tip are built on it.
        list.push_str(&format!(
            " | while read -r b; do [ \"$({gd} merge-base \"$b\" {dref})\" = \"$({gd} rev-parse {tip})\" ] && echo \"$b\"; done"
        ));
    } else {
        // Otherwise: any branch that shares a commit of this one not in the default branch.
        list.push_str(&format!(
            " | while read -r b; do m=$({gd} merge-base \"$b\" {tip}) && ! {gd} merge-base --is-ancestor \"$m\" {dref} && echo \"$b\"; done"
        ));
    }
    out.push(check("dependent-branches", status, evidence, list));

    // nested-repos
    let (status, evidence) = match i.tree {
        None => (Unknown, "files were not walked".to_string()),
        Some(Err(e)) => (Unknown, format!("files could not be walked: {e}")),
        Some(Ok(t)) if !t.nested_repos.is_empty() => (
            Fail,
            format!(
                "holds other git repositories or worktrees: {}",
                t.nested_repos
                    .iter()
                    .take(5)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ),
        Some(Ok(t)) if !t.submodules.is_empty() => (
            Unknown,
            format!(
                "has submodule(s) {}: commits and changes inside them are not checked",
                t.submodules
                    .iter()
                    .take(5)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ),
        Some(Ok(t)) if t.other_devices > 0 => (
            Unknown,
            "another filesystem is mounted inside it and was not walked".to_string(),
        ),
        Some(Ok(t)) if t.truncated || t.unreadable > 0 => (
            Unknown,
            "the walk was incomplete; nested repositories unknown".to_string(),
        ),
        Some(Ok(_)) => (Pass, "no nested repository or worktree".to_string()),
    };
    out.push(check(
        "nested-repos",
        status,
        evidence,
        format!(
            "find {wt} -mindepth 1 {} -o -mindepth 2 -name .git -print",
            prune_rebuildable()
        ),
    ));

    // ignored-data
    let (status, evidence) = match (&w.ignored_data, &i.ignored_checked) {
        (Some(d), _) => (
            Fail,
            format!(
                "{} ignored file(s) git cannot rebuild ({}): {}",
                d.count,
                crate::fmt_bytes(Some(d.bytes)),
                d.top
                    .iter()
                    .map(|e| e.path.clone())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ),
        (None, Err(e)) => (Unknown, format!("ignored files not checked: {e}")),
        (None, Ok(())) => (
            Pass,
            "no ignored files outside rebuildable directories".to_string(),
        ),
    };
    out.push(check(
        "ignored-data",
        status,
        evidence,
        format!("{git} ls-files --others --ignored --exclude-standard --directory"),
    ));

    // open-pr (--pr only)
    if let Some(open) = &i.open_pr {
        let b = w.branch.as_deref().unwrap_or("");
        let (status, evidence) = match open {
            Err(e) => (Unknown, format!("open PRs not checked: {e}")),
            Ok(Some(n)) => (Fail, format!("PR #{n} from this branch is still open")),
            Ok(None) => (Pass, "no open PR from this branch".to_string()),
        };
        out.push(check(
            "open-pr",
            status,
            evidence,
            format!(
                "gh pr list -R {} --state open --head {}",
                shq(i.github_repo.unwrap_or("OWNER/REPO")),
                shq(b)
            ),
        ));
    }
    out
}

/// Ids of the checks that did not pass.
pub fn blockers(checks: &[Check]) -> Vec<&'static str> {
    checks
        .iter()
        .filter(|c| c.status != Status::Pass)
        .map(|c| c.id)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_pr_matches_by_name_or_tip_and_distrusts_a_full_list() {
        let pr = |n: u64, b: &str, oid: &str| crate::pr::MergedPr {
            number: n,
            head_ref_name: b.into(),
            head_ref_oid: oid.into(),
            merged_at: String::new(),
            base_ref_name: String::new(),
        };
        let prs = vec![pr(1, "feat", "aaa"), pr(2, "user/other-name", "bbb")];
        assert_eq!(open_pr_for(&prs, Some("feat"), Some("zzz")), Ok(Some(1)));
        // Pushed under another name: same tip.
        assert_eq!(
            open_pr_for(&prs, Some("other-name"), Some("bbb")),
            Ok(Some(2))
        );
        assert_eq!(open_pr_for(&prs, Some("none"), Some("ccc")), Ok(None));
        assert_eq!(open_pr_for(&prs, None, None), Ok(None));
        let full: Vec<_> = (0..crate::pr::LIST_LIMIT as u64)
            .map(|n| pr(n, &format!("b{n}"), "x"))
            .collect();
        assert!(open_pr_for(&full, Some("none"), Some("ccc")).is_err());
        assert_eq!(open_pr_for(&full, Some("b7"), None), Ok(Some(7)));
    }

    #[test]
    fn session_needle_matches_whole_paths_only() {
        let d = std::env::temp_dir().join(format!("procwho-needle-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        for (f, body) in [
            ("exact.jsonl", r#"{"cwd":"/w/a.b"}"#),
            ("sub.jsonl", r#"{"cwd":"/w/a.b/src"}"#),
            ("url.jsonl", r#"{"cwd":"file:///w/a.b"}"#),
            ("longer.jsonl", r#"{"cwd":"/w/a.b-catchup"}"#),
            ("dot.jsonl", r#"{"cwd":"/w/aXb"}"#),
        ] {
            std::fs::write(d.join(f), body).unwrap();
        }
        let out = std::process::Command::new("/usr/bin/grep")
            .arg("-lE")
            .arg("--")
            .arg(session_needle("/w/a.b"))
            .args([
                "exact.jsonl",
                "sub.jsonl",
                "url.jsonl",
                "longer.jsonl",
                "dot.jsonl",
            ])
            .current_dir(&d)
            .output()
            .unwrap();
        let mut hits: Vec<String> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::to_string)
            .collect();
        hits.sort();
        assert_eq!(hits, vec!["exact.jsonl", "sub.jsonl", "url.jsonl"]);

        // A path with a space: plain, and percent-encoded in a file:// URL.
        std::fs::write(
            d.join("enc.jsonl"),
            r#"{"cwd":"file://localhost/w/my%20app"}"#,
        )
        .unwrap();
        std::fs::write(d.join("raw.jsonl"), r#"{"cwd":"/w/my app/src"}"#).unwrap();
        std::fs::write(d.join("other.jsonl"), r#"{"cwd":"/w/my app2"}"#).unwrap();
        let out = std::process::Command::new("/usr/bin/grep")
            .arg("-lE")
            .arg("--")
            .arg(session_needle("/w/my app"))
            .args(["enc.jsonl", "raw.jsonl", "other.jsonl"])
            .current_dir(&d)
            .output()
            .unwrap();
        let mut hits: Vec<String> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::to_string)
            .collect();
        hits.sort();
        assert_eq!(hits, vec!["enc.jsonl", "raw.jsonl"]);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn verify_commands_never_change_anything() {
        let banned = [
            "rm ",
            "worktree remove",
            "worktree prune",
            "branch -",
            "delete",
            "--force",
            "reset",
            "checkout",
            "git fetch",
            "push",
            "stash drop",
            "stash pop",
            " clean",
        ];
        for cmd in [
            prune_rebuildable(),
            format!(
                "find /w -name .git -prune -o {} -o -print",
                prune_rebuildable()
            ),
        ] {
            for b in banned {
                assert!(!cmd.contains(b), "{cmd} contains {b}");
            }
        }
        assert_eq!(IDS.len(), 16);
    }
}
