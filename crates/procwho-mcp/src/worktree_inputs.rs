//! Worktree scan options and readiness inputs that come from procwho-proc: configuration,
//! live processes, the process history, agent sessions and keep providers. Shared by the
//! `procwho worktrees` command and the MCP worktree tools so both decide `ready` the same way.

use procwho_proc::config::LoadedConfig;
use procwho_wt::{Input, Options};
use std::path::PathBuf;

/// Documented defaults with configured roots, `stale_days` and `fetch_max_days` applied.
pub fn defaults(config: &LoadedConfig) -> Options {
    let mut o = Options::default();
    if let Some(roots) = &config.values.worktree_roots {
        o.roots = roots.iter().map(|p| (p.clone(), 3)).collect();
    }
    if let Some(days) = config.values.stale_days {
        o.stale_days = days;
    }
    if let Some(days) = config.values.fetch_max_days {
        o.fetch_max_days = days;
    }
    o
}

/// Live processes with a working directory.
pub fn live_uses(snap: &procwho_proc::Snapshot) -> Vec<procwho_wt::LiveUse> {
    snap.live_uses()
        .into_iter()
        .map(|u| procwho_wt::LiveUse {
            pid: u.pid,
            cwd: u.cwd,
            workload: u.workload,
            kind: u.kind,
            agent_related: u.agent_related,
        })
        .collect()
}

/// Read the process history, recent agent sessions and keep providers into `o`.
/// Everything here is read-only except the keep providers' own cache files.
pub fn add_readiness_inputs(o: &mut Options, config: &LoadedConfig) {
    let cfg = procwho_proc::Config::from_env();
    let home = PathBuf::from(&cfg.home);
    let now = procwho_proc::sys::now() as i64;

    o.history = match procwho_proc::History::read_cwds(&cfg.state) {
        Ok(Some(h)) => Input::Read(procwho_wt::SeenHistory {
            uses: h
                .rows
                .into_iter()
                .map(|r| procwho_wt::SeenUse {
                    cwd: r.path,
                    workload: r.name,
                    kind: r.kind,
                    last_unix: r.last_ts as i64,
                })
                .collect(),
            oldest_sample: h.oldest_sample.map(|t| t as i64),
            newest_sample: h.newest_sample.map(|t| t as i64),
            samples: h.samples,
            max_gap: h.max_gap.map(|g| g as i64),
            db: cfg.state.join("history.db"),
        }),
        Ok(None) => Input::Failed(
            "no process history yet (run `procwho watch` to record where processes run)".into(),
        ),
        Err(e) => Input::Failed(e),
    };

    let claude = procwho_proc::sessions::claude_dir(&home);
    let s = procwho_proc::sessions::recent_sessions(&cfg, &claude, o.recent_days, now);
    o.sessions = Input::Read(procwho_wt::Sessions {
        sessions: s
            .sessions
            .into_iter()
            .map(|x| procwho_wt::AgentSession {
                agent: x.agent,
                cwd: x.cwd,
                modified_unix: x.modified_unix,
                file: x.file,
            })
            .collect(),
        checked: s.checked,
        complete: s.complete,
        days: s.days,
        notes: s.notes,
    });
    o.claude_dir = Some(claude);

    o.keep = procwho_proc::providers::collect_keep(&cfg, &config.values.keep_providers)
        .into_iter()
        .map(|k| procwho_wt::KeepSource {
            jobs: k
                .rows
                .into_iter()
                .map(|row| {
                    // scan() adds the canonical forms.
                    let paths: Vec<PathBuf> = row.paths.iter().map(PathBuf::from).collect();
                    procwho_wt::schedule::Job {
                        source: procwho_wt::schedule::Source::Provider,
                        label: row.label,
                        origin: Some(k.name.clone()),
                        disabled: false,
                        paths,
                    }
                })
                .collect(),
            name: k.name,
            complete: k.complete,
        })
        .collect();
}
