//! Text table for a [`Report`].

use crate::{tilde, MergeBasis, Report, Verdict, Worktree};
use std::fmt::Write;

/// Bytes as `812M`, `1.5G`, `12K`; `-` when unknown.
///
/// ```
/// use procwho_wt::fmt_bytes;
/// assert_eq!(fmt_bytes(Some(1536 * 1024 * 1024)), "1.5G");
/// assert_eq!(fmt_bytes(Some(300 * 1024 * 1024)), "300M");
/// assert_eq!(fmt_bytes(None), "-");
/// ```
pub fn fmt_bytes(b: Option<u64>) -> String {
    let Some(b) = b else { return "-".into() };
    let k = 1024.0;
    let f = b as f64;
    if f >= k * k * k {
        format!("{:.1}G", f / k / k / k)
    } else if f >= k * k {
        format!("{:.0}M", f / k / k)
    } else if f >= k {
        format!("{:.0}K", f / k)
    } else {
        format!("{b}B")
    }
}

/// A duration in seconds as `45m`, `5h`, `12d`.
///
/// ```
/// assert_eq!(procwho_wt::fmt_age(90 * 60), "1h");
/// assert_eq!(procwho_wt::fmt_age(3 * 86400 + 5), "3d");
/// ```
pub fn fmt_age(secs: i64) -> String {
    if secs >= 86400 {
        format!("{}d", secs / 86400)
    } else if secs >= 3600 {
        format!("{}h", secs / 3600)
    } else {
        format!("{}m", secs / 60)
    }
}

fn cut(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(n.saturating_sub(1)).collect();
        t.push('~');
        t
    }
}

/// Rows say how old the last fetch is once it is older than this.
const FETCH_OLD_SECS: i64 = 86400;

/// One-line summary of why a worktree has its verdict.
fn summary(w: &Worktree) -> String {
    let mut parts: Vec<String> = Vec::new();
    match w.verdict {
        Verdict::InUse => parts.push(format!(
            "{} proc: {}",
            w.in_use_procs.unwrap_or(0),
            w.in_use_workloads.join(", ")
        )),
        Verdict::Scheduled => {
            let mut labels: Vec<String> = w
                .scheduled_by
                .iter()
                .take(2)
                .map(|j| match j.source {
                    crate::schedule::Source::Launchd => format!("launchd {}", j.label),
                    crate::schedule::Source::Cron => format!("cron `{}`", j.label),
                    crate::schedule::Source::Provider => format!("keep provider {}", j.label),
                })
                .collect();
            if w.scheduled_by.len() > 2 {
                labels.push(format!("+{} more", w.scheduled_by.len() - 2));
            }
            parts.push(format!("scheduled: {}", labels.join(", ")));
        }
        Verdict::HasWork => {
            for (n, what) in [
                (w.tracked_changes, "changed"),
                (w.untracked_files, "untracked"),
                (w.unpushed_commits, "unpushed"),
            ] {
                if let Some(n) = n.filter(|n| *n > 0) {
                    parts.push(format!("{n} {what}"));
                }
            }
        }
        Verdict::DefaultBranch => parts.push(format!(
            "checkout of default branch {}, usually kept on purpose",
            w.default_branch.as_deref().unwrap_or("?")
        )),
        Verdict::Ready | Verdict::Review | Verdict::MergedLocked => {
            let basis = match w.merge_basis {
                Some(MergeBasis::Ancestor) => "ancestor".to_string(),
                Some(MergeBasis::Content) => "content, squash/rebase".to_string(),
                Some(MergeBasis::Pr) => format!(
                    "pr #{}",
                    w.pr_merged.as_ref().map(|p| p.number).unwrap_or_default()
                ),
                None => "?".to_string(),
            };
            parts.push(format!(
                "merged into {} (basis: {basis})",
                w.default_branch.as_deref().unwrap_or("default")
            ));
            if let Some(n) = w.unpushed_commits.filter(|n| *n > 0) {
                parts.push(format!("{n} unpushed, content in it"));
            }
            if w.verdict == Verdict::Ready {
                parts.push("every check passed".into());
            } else if !w.blockers.is_empty() {
                let first = w
                    .checks
                    .iter()
                    .find(|c| c.status != crate::readiness::Status::Pass)
                    .map(|c| format!(" ({})", cut(&c.evidence, 90)))
                    .unwrap_or_default();
                parts.push(format!("blocked: {}{first}", w.blockers.join(", ")));
            }
        }
        Verdict::Stale => parts.push(format!(
            "not merged, idle {}",
            w.idle_secs.map(fmt_age).unwrap_or_default()
        )),
        Verdict::Missing | Verdict::OrphanedDir | Verdict::Unknown | Verdict::Active => {
            let skip = [
                "no live process",
                "in-use not checked",
                "clean, nothing",
                "main checkout",
            ];
            if let Some(r) = w
                .reasons
                .iter()
                .rev()
                .find(|r| !skip.iter().any(|s| r.starts_with(s)))
            {
                parts.push(r.clone());
            }
        }
    }
    if !w.flags.is_empty() {
        let flags: Vec<String> = w
            .flags
            .iter()
            .map(|f| match (&w.ignored_data, *f) {
                (Some(i), "ignored-data") => format!("ignored-data {}", fmt_bytes(Some(i.bytes))),
                _ => f.to_string(),
            })
            .collect();
        parts.push(format!("[{}]", flags.join(", ")));
    }
    if let Some(a) = w.fetch_age_secs.filter(|a| *a > FETCH_OLD_SECS) {
        parts.push(format!("fetched {} ago", fmt_age(a)));
    }
    if w.size_cached {
        parts.push(format!(
            "size cached {}",
            w.size_cache_age_secs.map(fmt_age).unwrap_or_default()
        ));
    }
    parts.join("; ")
}

/// Render the report as a table with at most `limit` worktrees, then totals and notes.
pub fn render(report: &Report, limit: usize) -> String {
    let mut o = String::new();
    let shown = report.worktrees.len().min(limit);
    let _ = writeln!(
        o,
        "Procwho worktrees: {} worktrees in {} repositories{}. Scan took {:.1}s ({}); sizes: {} measured, {} cached.",
        report.worktrees.len(),
        report.repos_found,
        report.filter.as_ref().map(|f| format!(" [{f}, {} before filter]", report.worktrees_found)).unwrap_or_default(),
        report.scan_secs,
        report.phase_secs.iter().map(|(k, v)| format!("{} {v:.1}s", &k[2..])).collect::<Vec<_>>().join(", "),
        report.sizes_walked,
        report.sizes_cached
    );
    let _ = writeln!(o);
    let rw = report
        .worktrees
        .iter()
        .take(shown)
        .map(|w| w.repo.chars().count())
        .max()
        .unwrap_or(4)
        .clamp(4, 24);
    let _ = writeln!(
        o,
        "{:>6} {:>7} {:>4}  {:<14} {:<rw$} Branch",
        "Size", "Rebuild", "Age", "Verdict", "Repo"
    );
    for w in report.worktrees.iter().take(shown) {
        let branch = match (&w.branch, &w.head) {
            (Some(b), _) => b.clone(),
            (None, Some(h)) if w.detached => format!("(detached {})", &h[..h.len().min(8)]),
            _ => "-".into(),
        };
        let _ = writeln!(
            o,
            "{:>6} {:>7} {:>4}  {:<14} {:<rw$} {}",
            fmt_bytes(w.size_bytes),
            fmt_bytes(w.rebuildable_bytes),
            w.idle_secs.map(fmt_age).unwrap_or_else(|| "?".into()),
            w.verdict.as_str(),
            cut(&w.repo, rw),
            cut(&branch, 48)
        );
        let s = summary(w);
        let _ = writeln!(
            o,
            "       {}{}",
            tilde(&w.path),
            if s.is_empty() {
                String::new()
            } else {
                format!("  - {s}")
            }
        );
    }
    if shown < report.worktrees.len() {
        let _ = writeln!(
            o,
            "       ... {} more (use -n)",
            report.worktrees.len() - shown
        );
    }

    let _ = writeln!(
        o,
        "\n{:<14} {:>5} {:>8} {:>8}",
        "Verdict", "Count", "Size", "Rebuild"
    );
    let (mut c, mut s, mut r, mut u) = (0, 0u64, 0u64, 0);
    for t in &report.totals {
        let _ = writeln!(
            o,
            "{:<14} {:>5} {:>8} {:>8}{}",
            t.verdict.as_str(),
            t.count,
            fmt_bytes((t.size_unknown < t.count).then_some(t.size_bytes)),
            fmt_bytes((t.size_unknown < t.count).then_some(t.rebuildable_bytes)),
            if t.size_unknown > 0 {
                format!("  ({} unsized)", t.size_unknown)
            } else {
                String::new()
            }
        );
        c += t.count;
        s += t.size_bytes;
        r += t.rebuildable_bytes;
        u += t.size_unknown;
    }
    let _ = writeln!(
        o,
        "{:<14} {:>5} {:>8} {:>8}{}",
        "Total",
        c,
        fmt_bytes((u < c).then_some(s)),
        fmt_bytes((u < c).then_some(r)),
        if u > 0 {
            format!("  ({u} unsized)")
        } else {
            String::new()
        }
    );
    let rd = &report.readiness;
    if rd.ready + rd.review > 0 {
        let _ = writeln!(
            o,
            "\n{} ready ({}{}), {} need review.",
            rd.ready,
            fmt_bytes(Some(rd.ready_bytes)),
            if rd.ready_unsized > 0 {
                format!(", plus {} unsized", rd.ready_unsized)
            } else {
                String::new()
            },
            rd.review
        );
        let _ = writeln!(
            o,
            "  Ready means merged, clean, idle and every readiness check passed; --json lists each check with a read-only command to verify it."
        );
        if !rd.top_blockers.is_empty() {
            let top: Vec<String> = rd
                .top_blockers
                .iter()
                .take(6)
                .map(|(id, n)| format!("{id} {n}"))
                .collect();
            let _ = writeln!(o, "  Blockers: {}", top.join(", "));
        }
        if rd.ready > 0 {
            let _ = writeln!(
                o,
                "  Sizes are allocated blocks; APFS clones can reduce the space removal frees."
            );
        }
    }
    let (n, b) = report
        .totals
        .iter()
        .filter(|t| {
            matches!(
                t.verdict,
                Verdict::Ready | Verdict::Review | Verdict::MergedLocked
            )
        })
        .fold((0, 0), |(n, b), t| {
            (n + t.ignored_data_worktrees, b + t.ignored_data_bytes)
        });
    if n > 0 {
        let _ = writeln!(
            o,
            "\n{n} merged worktree(s) hold {} of gitignored files git cannot rebuild (.env, data, logs, ...); see [ignored-data].",
            fmt_bytes(Some(b))
        );
    }
    if !report.notes.is_empty() {
        let _ = writeln!(o, "\nNotes");
        for n in &report.notes {
            let _ = writeln!(o, "  - {n}");
        }
    }
    o
}
