//! `procwho` command line: argument parsing and dispatch only.
//!
//! Read-only. No subcommand signals, stops, restarts or edits observed workloads.

mod config_command;
mod launch_agent;

use procwho_proc::{SortKey, TopOpts};
use std::io::Write;
use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");

const HELP: &str = "procwho - read-only \"which work owns this process?\" for macOS

USAGE
    procwho [COMMAND] [OPTIONS]        (no command = top)

COMMANDS
    top        workloads with resource totals (default)
    status     one-shot overview for a GUI: system, totals, by kind, workloads, findings
    why        explain a PID or workload: owner, evidence, impact, reveal
    tree       process tree of one workload
    findings   possible leftovers / runaways, with reasons
    unknown    workloads with weak or no ownership evidence
    sample     store one observation in the bounded history
    watch      sample repeatedly in the foreground, or --install a LaunchAgent that samples
    history    stored trend of one workload
    export     redacted JSON inventory
    mcp        read-only MCP server over stdio
    config     resolved configuration and its sources
    worktrees  (alias wt) git worktrees: size, status, merged or stale, live use
               (off unless \"worktrees_enabled\": true in config.json)

OPTIONS
    -h, --help       show help (also per command)
    -V, --version    show version

UNITS
    MEM   phys_footprint, what Activity Monitor calls \"Memory\" (includes compressed pages)
    CPU%  percent of ONE core averaged over the stated interval (N cores = N * 100% max)

ENVIRONMENT
    PROCWHO_STATE      state dir (default ~/.local/state/procwho)
    PROCWHO_CONFIG     settings (default ~/.config/procwho/config.json)
    PROCWHO_REGISTRY   owner rules (default ~/.config/procwho/registry.json)

procwho never stops, signals or changes observed workloads. Writes are limited to its own
state, isolated temporary git objects, explicitly requested exports, and the one LaunchAgent
plist that `watch --install` writes and `watch --uninstall` removes.
";

fn help_for(cmd: &str) -> Option<&'static str> {
    Some(match cmd {
        "config" => config_command::HELP,
        "top" => "procwho top [-n N] [--sort mem|cpu|procs] [--kind K] [--grep RE] [--interval S] [--json]

Workloads with resource totals. Defaults: -n 35, --sort mem, --interval 1.0.
--kind matches a substring of the workload kind (app, service, agent-session, agent-host,
agent-toolset, agent-command, detached, watcher, terminal-pane, simulator, system, system-opaque,
unknown).
--grep is a case-insensitive regex on the workload name. --json prints machine-readable output.
",
        "status" => "procwho status [--json] [--members] [--limit N] [--interval S]

One snapshot and one CPU read, then everything a main screen needs: system numbers (CPUs,
memory, swap, load, disk of the home directory), totals, per-kind totals, the largest workloads
and the findings. --json prints schema v3 (see docs/JSON.md); without it
a short summary is printed. --members includes every process in each JSON workload.
--limit N lists the N largest workloads (default 80; 0 = all).
--interval S is the CPU read interval (default 1.0). Read-only.
",
        "why" => "procwho why <pid|name|workload-key> [--json] [--rule]

Explains one process or workload: owner, evidence lines, ancestry, impact if stopped (descriptive
only), history and read-only commands to look at it yourself.
",
        "tree" => "procwho tree <pid|name> [-n N]

Process tree of one workload. -n limits root processes shown (default 25).
",
        "findings" => "procwho findings [--json]

Possible leftovers and runaways with reasons and what remains unknown. Trend claims need at least
three stored observations (run `procwho watch` or `procwho sample` first).
",
        "unknown" => "procwho unknown [-n N] [--json]

Workloads with weak or missing ownership evidence, worst first. Default -n 40.
",
        "sample" => "procwho sample

Store one observation in the history database (72 hour retention).
",
        "watch" => "procwho watch [--interval S] [--count N]
procwho watch --install | --uninstall

Sample in the foreground every S seconds (default 60). --count 0 (default) runs until Ctrl-C.

--install writes ~/Library/LaunchAgents/dev.procwho.sample.plist, which runs this binary's
absolute path with `sample` every 60 s, and loads it with `launchctl bootstrap gui/<uid>`.
PROCWHO_STATE, PROCWHO_REGISTRY and PROCWHO_CONFIG are copied into the job when set. It
refuses to replace a plist at that path that procwho did not write.
--uninstall unloads the job with `launchctl bootout` and removes only that plist; the history
is kept. Both print what they did. They are the only commands that write outside procwho's
state directory.

Worktree readiness (`procwho wt`) needs a day of history with no gap over an hour. The menu
bar app also records a sample every minute while it runs.
",
        "history" => "procwho history <pid|name> [--hours H] [-n N]

Stored trend of one workload. Defaults: --hours 24, -n 30.
",
        "export" => "procwho export [--out FILE] [--per N]

Redacted JSON inventory (argv redacted, no environments, no transcripts). --per sets how many
sample processes to list per workload (default 5).
",
        _ => return None,
    })
}

/// Parsed arguments for one command: flags with values, switches and positionals.
struct Args {
    pos: Vec<String>,
    flags: Vec<(String, String)>,
    switches: Vec<String>,
}

impl Args {
    fn parse(raw: &[String], value_flags: &[&str], switch_flags: &[&str]) -> Result<Args, String> {
        let (mut pos, mut flags, mut switches) = (Vec::new(), Vec::new(), Vec::new());
        let mut i = 0;
        while i < raw.len() {
            let a = &raw[i];
            if a.starts_with('-') && a.len() > 1 {
                let (name, inline) = match a.split_once('=') {
                    Some((n, v)) if n.starts_with("--") => (n.to_string(), Some(v.to_string())),
                    _ => (a.clone(), None),
                };
                if value_flags.contains(&name.as_str()) {
                    let v = match inline {
                        Some(v) => v,
                        None => {
                            i += 1;
                            raw.get(i)
                                .cloned()
                                .ok_or(format!("option {name} needs a value"))?
                        }
                    };
                    flags.push((name, v));
                } else if switch_flags.contains(&name.as_str()) && inline.is_none() {
                    switches.push(name);
                } else {
                    return Err(format!("unknown option '{a}'"));
                }
            } else {
                pos.push(a.clone());
            }
            i += 1;
        }
        Ok(Args {
            pos,
            flags,
            switches,
        })
    }

    fn value(&self, name: &str) -> Option<&str> {
        self.flags
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    fn num<T: std::str::FromStr>(&self, name: &str, default: T) -> Result<T, String> {
        match self.value(name) {
            None => Ok(default),
            Some(v) => v
                .parse()
                .map_err(|_| format!("option {name}: invalid number '{v}'")),
        }
    }

    fn has(&self, name: &str) -> bool {
        self.switches.iter().any(|s| s == name)
    }

    fn target(&self) -> Result<&str, String> {
        match self.pos.as_slice() {
            [t] => Ok(t),
            [] => Err("missing <pid|name> argument".into()),
            _ => Err("too many arguments".into()),
        }
    }

    fn no_positionals(&self) -> Result<(), String> {
        if self.pos.is_empty() {
            Ok(())
        } else {
            Err(format!("unexpected argument '{}'", self.pos[0]))
        }
    }
}

enum Outcome {
    Text(String),
    Done,
}

fn run(cmd: &str, rest: &[String]) -> Result<Outcome, String> {
    let text = |r: Result<String, String>| r.map(Outcome::Text);
    match cmd {
        "config" => text(config_command::run(rest)),
        "top" => {
            let a = Args::parse(
                rest,
                &["-n", "--sort", "--kind", "--grep", "--interval"],
                &["--json"],
            )?;
            a.no_positionals()?;
            let sort = match a.value("--sort").unwrap_or("mem") {
                "mem" => SortKey::Mem,
                "cpu" => SortKey::Cpu,
                "procs" => SortKey::Procs,
                other => {
                    return Err(format!(
                        "--sort: invalid choice '{other}' (mem, cpu, procs)"
                    ))
                }
            };
            text(procwho_proc::top(&TopOpts {
                n: a.num("-n", 35usize)?,
                sort,
                kind: a.value("--kind").map(str::to_string),
                grep: a.value("--grep").map(str::to_string),
                interval: a.num("--interval", 1.0f64)?,
                json: a.has("--json"),
            }))
        }
        "status" => {
            let a = Args::parse(rest, &["--limit", "--interval"], &["--json", "--members"])?;
            a.no_positionals()?;
            text(procwho_proc::status(&procwho_proc::StatusOpts {
                members: a.has("--members"),
                limit: a.num("--limit", procwho_proc::status::DEFAULT_LIMIT)?,
                interval: a.num("--interval", 1.0f64)?,
                json: a.has("--json"),
            }))
        }
        "why" => {
            let a = Args::parse(rest, &[], &["--json", "--rule"])?;
            if a.has("--rule") {
                text(procwho_proc::render::why_rule(a.target()?))
            } else {
                text(procwho_proc::why(a.target()?, a.has("--json")))
            }
        }
        "tree" => {
            let a = Args::parse(rest, &["-n"], &[])?;
            text(procwho_proc::tree(a.target()?, a.num("-n", 25usize)?))
        }
        "findings" => {
            let a = Args::parse(rest, &[], &["--json"])?;
            a.no_positionals()?;
            text(procwho_proc::findings_cmd(a.has("--json")))
        }
        "unknown" => {
            let a = Args::parse(rest, &["-n"], &["--json"])?;
            a.no_positionals()?;
            text(procwho_proc::unknown(
                a.num("-n", 40usize)?,
                a.has("--json"),
            ))
        }
        "sample" => {
            let a = Args::parse(rest, &[], &[])?;
            a.no_positionals()?;
            text(procwho_proc::sample())
        }
        "watch" => {
            let a = Args::parse(
                rest,
                &["--interval", "--count"],
                &["--install", "--uninstall"],
            )?;
            a.no_positionals()?;
            let (install, uninstall) = (a.has("--install"), a.has("--uninstall"));
            if install || uninstall {
                if (install && uninstall) || !a.flags.is_empty() {
                    return Err(
                        "unexpected options: --install and --uninstall take no other options"
                            .into(),
                    );
                }
                let agent = launch_agent::Agent::from_env()?;
                let mut launchctl = launch_agent::system_launchctl;
                let lines = if install {
                    launch_agent::install(&agent, &mut launchctl)?
                } else {
                    launch_agent::uninstall(&agent, &mut launchctl)?
                };
                return text(Ok(lines.join("\n")));
            }
            let interval = a.num("--interval", 60.0f64)?;
            let count = a.num("--count", 0u32)?;
            let stdout = std::io::stdout();
            procwho_proc::watch(interval, count, &mut |line| {
                let mut o = stdout.lock();
                if writeln!(o, "{line}").and_then(|_| o.flush()).is_err() {
                    std::process::exit(0); // closed pipe
                }
            })?;
            Ok(Outcome::Done)
        }
        "history" => {
            let a = Args::parse(rest, &["--hours", "-n"], &[])?;
            text(procwho_proc::history(
                a.target()?,
                a.num("--hours", 24.0f64)?,
                a.num("-n", 30usize)?,
            ))
        }
        "export" => {
            let a = Args::parse(rest, &["--out", "--per"], &[])?;
            a.no_positionals()?;
            text(procwho_proc::export(
                a.value("--out"),
                a.num("--per", 5usize)?,
            ))
        }
        _ => unreachable!("dispatch checked the command"),
    }
}

const WT_HELP: &str = "procwho worktrees [OPTIONS]        (alias: wt)

Every git worktree on the machine: size, rebuildable bytes, age since last activity, git status,
merged or stale, and whether a live process has its cwd inside it. Linked worktrees only unless
--all. Read-only: no fetch, prune, remove or checkout; every git call runs with fsmonitor and the
untracked cache off and --no-optional-locks. Squash/rebase merges are found with git merge-tree,
which writes only to a temp object dir under a sandbox that denies other writes. The only files
kept are the size cache (and the PR cache with --pr). It never prints a command that deletes.

Off by default. Turn it on with \"worktrees_enabled\": true in ~/.config/procwho/config.json
(or the file PROCWHO_CONFIG names). While it is off, this command exits 2 and runs no git;
--forget-known still works.

VERDICTS (review labels, in precedence order; not instructions)
    missing       directory gone (git calls it prunable)
    orphaned-dir  has a .git file, but its main repo does not list it or no longer exists
    in-use        a live process cwd is inside it
    scheduled     a launchd job (~/Library/LaunchAgents, /Library/LaunchAgents,
                  /Library/LaunchDaemons), a crontab line or a keep provider mentions the
                  worktree or a path in it: WorkingDirectory, Program, ProgramArguments,
                  StandardOutPath or StandardErrorPath. A merged, clean worktree is review
                  instead, with the job as a blocker
    has-work      tracked changes, untracked files, or commits on no remote whose changes are
                  not in the default branch
    default-branch a checkout of the repo's default branch (say local main tracking
                  origin/main). Merged trivially, but usually kept on purpose: not a leftover
    ready         merged, clean, idle, unlocked, and every readiness check below passed
    review        merged and clean, but at least one readiness check failed or is unknown.
                  Merged = tip contained in the default branch, or all its changes already are
                  (squash/rebase merge), or (--pr) a PR merged at exactly this tip into
                  the default branch
    merged-locked merged and clean, but the worktree is locked (git worktree lock)
    stale         not merged, clean, idle, no activity for --stale-days
    active        none of the above
    unknown       a needed fact could not be determined (see reasons / notes)

READINESS CHECKS (ready needs every one to pass; unknown or unchecked counts as a blocker)
    verdict, merged, clean, unpushed  the facts above
    fetch          the repo was fetched within --fetch-days (merge facts go stale)
    in-use         no live process cwd inside it (unknown with --no-procs)
    last-seen      procwho's history (procwho watch) saw no process there; needs a history that
                   spans --history-hours, has a sample from the last hour and no
                   gap over an hour between samples
    scheduled      no launchd plist, crontab line or keep provider names a path in it
    recent-writes  no file outside rebuildable dirs was written in the last --recent-days
                   after git last touched the worktree (a job writing logs, say)
    agent-session  no Claude Code or Codex session file from the last --recent-days ran there
    stash          no git stash was made on its branch
    dependent-branches  no unmerged local branch is built on top of it
    nested-repos   no other repository or worktree inside it
    ignored-data   no gitignored files git cannot rebuild (.env*, *.db, data/, logs/, ...)
    open-pr        no open PR from its branch (only with --pr)
JSON has ready, blockers[] and checks[] {id, status, evidence, verify}; verify is a read-only
command that shows the same fact.

OPTIONS
    --json               machine-readable report (all matching worktrees unless -n is given)
    -n N                 rows to show (default 40)
    --sort K             size (default), age, repo
    --verdict V          only this verdict
    --repo NAME          only repos whose name contains NAME
    --check PATH         only this worktree, with its full readiness checklist whatever its
                         verdict; found even outside the roots (repeatable)
    --all                include main checkouts
    --no-size            skip disk usage (the readiness walk still runs, without sizes)
    --size-ttl MIN       reuse cached sizes younger than MIN minutes (default 30)
    --no-procs           skip the process snapshot (in-use unknown; nothing is ready)
    --no-schedules       skip reading launchd plists and crontab -l (nothing is ready)
    --pr                 ask GitHub which PRs were merged or are open: two `gh pr list` calls per
                         repo with a GitHub remote (10 s timeout; merged cached 6 h, open 10 min).
                         Off by default. Only a PR merged at exactly the worktree's tip into the default branch counts
    --stale-days D       default from config, otherwise 7
    --fetch-days D       last fetch older than D days blocks ready (config fetch_max_days, else 7)
    --recent-days D      writes and agent sessions newer than D days block ready (default 7)
    --history-hours H    process history must span H hours to count (default 24)
    --jobs N             worker threads (default 4)
    --root PATH          search root for repos, depth 3 (repeatable; replaces the defaults
                         existing developer directories at depth 3; Documents/Desktop excluded)
    --container PATH     extra worktree container, depth 3 (repeatable; agent defaults still apply)
    --suggest-roots       JSON candidates with existence and depth-2 repository counts (2 s budget)
                         Documents/Desktop are never probed
    --forget-known        clear procwho's remembered repo list and exit
    --no-default-roots    scan only explicit --root paths and automatic discovery sources

FLAGS (facts, not verdicts): upstream-gone, locked, detached, ignored-data.
    ignored-data  a merged or stale worktree holds gitignored files git cannot rebuild (.env*,
                  state/, data/, *.db, logs/, output/, ...). Anything ignored that is not a
                  rebuildable cache counts. The row shows the size; JSON has ignored_data
                  {bytes, count, top: [{path, bytes}]}. Removing the worktree deletes these.

Merged rows say how merged was decided: (basis: ancestor), (basis: content, squash/rebase) or
(basis: pr #N); JSON has merge_basis. Merged / ahead data is only as fresh as each repo's last
fetch (FETCH_HEAD in the common git dir): JSON has fetched_at and fetch_age_secs per worktree,
and rows add \"fetched 3d ago\" once the last fetch is older than 24 hours. Sizes are allocated
blocks; APFS clones can make them larger than what removal would free. The table ends with
\"N ready (size), M need review\" and the most common blockers. JSON has schema_version 4 (see
docs/JSON.md).
";

fn worktrees(rest: &[String]) -> Result<String, String> {
    let a = Args::parse(
        rest,
        &[
            "-n",
            "--sort",
            "--verdict",
            "--repo",
            "--stale-days",
            "--jobs",
            "--size-ttl",
            "--root",
            "--container",
            "--check",
            "--fetch-days",
            "--recent-days",
            "--history-hours",
        ],
        &[
            "--json",
            "--no-size",
            "--no-procs",
            "--no-schedules",
            "--all",
            "--pr",
            "--suggest-roots",
            "--forget-known",
            "--no-default-roots",
            "--no-probe",
        ],
    )?;
    a.no_positionals()?;
    if a.has("--suggest-roots") {
        let suggestions = procwho_wt::discover::suggest_roots_with_budget(
            &procwho_wt::discover::home(),
            std::time::Duration::from_secs(if a.has("--no-probe") { 0 } else { 2 }),
        );
        return serde_json::to_string_pretty(&suggestions)
            .map(|s| s + "\n")
            .map_err(|e| e.to_string());
    }
    if a.has("--forget-known") {
        procwho_wt::known::forget_known(&procwho_wt::Options::default().state_dir)
            .map_err(|e| e.to_string())?;
        return Ok(if a.has("--json") {
            "{\"forgot_known\":true}\n".into()
        } else {
            "Forgot remembered repositories.\n".into()
        });
    }
    let sort = match a.value("--sort").unwrap_or("size") {
        "size" => procwho_wt::Sort::Size,
        "age" => procwho_wt::Sort::Age,
        "repo" => procwho_wt::Sort::Repo,
        other => {
            return Err(format!(
                "--sort: invalid choice '{other}' (size, age, repo)"
            ))
        }
    };
    let verdict = match a.value("--verdict") {
        None => None,
        Some(v) => Some(procwho_wt::Verdict::parse(v).ok_or_else(|| {
            let all: Vec<&str> = procwho_wt::Verdict::ALL
                .iter()
                .map(|v| v.as_str())
                .collect();
            format!("--verdict: invalid choice '{v}' ({})", all.join(", "))
        })?),
    };
    let all = |name: &'static str| -> Vec<(std::path::PathBuf, usize)> {
        a.flags
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, v)| (config_command::cli_path(v), 3))
            .collect()
    };
    let config = procwho_proc::config::LoadedConfig::from_env(&procwho_wt::discover::home());
    let d = config_command::worktree_defaults(&config);
    let roots = all("--root");
    // A path asked for with --check is discovered even outside the roots, main checkout or not.
    let check_paths: Vec<std::path::PathBuf> = all("--check").into_iter().map(|(p, _)| p).collect();
    let o = procwho_wt::Options {
        roots: if a.has("--no-default-roots") && roots.is_empty() {
            Vec::new()
        } else if roots.is_empty() {
            d.roots.clone()
        } else {
            roots
        },
        containers: d
            .containers
            .iter()
            .cloned()
            .chain(all("--container"))
            .chain(check_paths.iter().map(|p| (p.clone(), 0)))
            .collect(),
        include_main: a.has("--all") || !check_paths.is_empty(),
        size: !a.has("--no-size"),
        size_ttl_min: a.num("--size-ttl", 30u64)?,
        stale_days: a.num("--stale-days", d.stale_days)?,
        jobs: a.num("--jobs", 4usize)?.max(1),
        sort,
        verdict,
        repo: a.value("--repo").map(str::to_string),
        pr: a.has("--pr"),
        fetch_max_days: a.num("--fetch-days", d.fetch_max_days)?,
        recent_days: a.num("--recent-days", d.recent_days)?,
        history_min_hours: a.num("--history-hours", d.history_min_hours)?,
        check_paths,
        schedules: if a.has("--no-schedules") {
            procwho_wt::Schedules::Off
        } else {
            procwho_wt::Schedules::System
        },
        ..d
    };
    let mut o = o;
    procwho_mcp::worktree_inputs::add_readiness_inputs(&mut o, &config);
    let live: Option<Vec<procwho_wt::LiveUse>> = (!a.has("--no-procs"))
        .then(|| procwho_mcp::worktree_inputs::live_uses(&procwho_proc::Snapshot::collect()));
    let mut report = procwho_wt::scan(&o, live.as_deref());
    if !o.check_paths.is_empty() {
        let wanted: Vec<std::path::PathBuf> = o
            .check_paths
            .iter()
            .flat_map(|p| [p.clone(), procwho_wt::discover::canon(p)])
            .collect();
        report.worktrees.retain(|w| {
            let p = std::path::Path::new(&w.path);
            wanted.iter().any(|x| x == p) || wanted.contains(&procwho_wt::discover::canon(p))
        });
        if report.worktrees.is_empty() {
            return Err("--check: no worktree found at that path".into());
        }
    }
    report.notes.extend(config.notes);
    if a.has("--json") {
        if let Some(n) = a.value("-n") {
            let n: usize = n
                .parse()
                .map_err(|_| format!("option -n: invalid number '{n}'"))?;
            report.worktrees.truncate(n);
        }
        serde_json::to_string_pretty(&report)
            .map(|s| s + "\n")
            .map_err(|e| e.to_string())
    } else {
        Ok(procwho_wt::render(&report, a.num("-n", 40usize)?))
    }
}

const COMMANDS: [&str; 11] = [
    "config", "top", "status", "why", "tree", "findings", "unknown", "sample", "watch", "history",
    "export",
];

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let (cmd, rest): (String, Vec<String>) = match argv.first() {
        None => ("top".into(), Vec::new()),
        Some(first) if first.starts_with('-') => ("top".into(), argv.clone()),
        Some(first) => (first.clone(), argv[1..].to_vec()),
    };
    // Global flags are handled before any collection work.
    let wants_help = rest.iter().any(|a| a == "-h" || a == "--help");
    if cmd == "--version" || cmd == "-V" {
        println!("procwho {VERSION}");
        return ExitCode::SUCCESS;
    }
    if argv.first().is_some_and(|a| a == "-h" || a == "--help") || cmd == "help" {
        print!("{HELP}");
        return ExitCode::SUCCESS;
    }
    if cmd == "mcp" {
        return procwho_mcp::main(&rest);
    }
    if cmd == "worktrees" || cmd == "wt" {
        if wants_help {
            print!("{WT_HELP}");
            return ExitCode::SUCCESS;
        }
        // --forget-known only clears procwho's own state, so it works with detection off.
        let config = procwho_proc::config::LoadedConfig::from_env(&procwho_wt::discover::home());
        if !config.worktrees_enabled() && !rest.iter().any(|a| a == "--forget-known") {
            eprintln!("procwho worktrees: {}", procwho_proc::config::WORKTREES_OFF);
            return ExitCode::from(2);
        }
        return match worktrees(&rest) {
            Ok(t) => {
                let mut o = std::io::stdout().lock();
                let _ = o.write_all(t.as_bytes()); // closed pipe is fine
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("procwho worktrees: {e}\n\n{WT_HELP}");
                ExitCode::from(2)
            }
        };
    }
    if !COMMANDS.contains(&cmd.as_str()) {
        eprintln!("procwho: unknown command '{cmd}'\n\n{HELP}");
        return ExitCode::from(2);
    }
    if wants_help || rest.iter().any(|a| a == "--version" || a == "-V") {
        if wants_help {
            print!("{}", help_for(&cmd).unwrap_or(HELP));
        } else {
            println!("procwho {VERSION}");
        }
        return ExitCode::SUCCESS;
    }
    match run(&cmd, &rest) {
        Ok(Outcome::Text(t)) => {
            let mut o = std::io::stdout().lock();
            if o.write_all(t.as_bytes())
                .and_then(|_| {
                    if t.ends_with('\n') {
                        Ok(())
                    } else {
                        o.write_all(b"\n")
                    }
                })
                .is_err()
            {
                return ExitCode::SUCCESS; // closed pipe
            }
            ExitCode::SUCCESS
        }
        Ok(Outcome::Done) => ExitCode::SUCCESS,
        Err(e) => {
            // Usage errors are exit 2, runtime lookups exit 1 (like the prototype's sys.exit).
            let usage = e.starts_with("unknown option")
                || e.starts_with("option ")
                || e.starts_with("missing")
                || e.starts_with("too many")
                || e.starts_with("unexpected")
                || e.starts_with("--sort");
            if usage {
                eprintln!("procwho {cmd}: {e}\n\n{}", help_for(&cmd).unwrap_or(""));
                ExitCode::from(2)
            } else {
                eprintln!("{e}");
                ExitCode::from(1)
            }
        }
    }
}
