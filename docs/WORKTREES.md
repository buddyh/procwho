# Git worktrees

Worktree detection is off by default. Turn it on with `"worktrees_enabled": true` in
`~/.config/procwho/config.json` (see [Configuration](CONFIGURATION.md)). While it is off,
`procwho worktrees` exits 2 without running git, and the MCP worktree tools return an error.

`procwho worktrees` (alias `wt`) lists every git worktree on the machine with its disk usage,
rebuildable bytes, time since last activity, git status, merge state and whether a live process
has its cwd inside it, plus a review label and the facts behind that label.

```sh
procwho wt                               # largest first, 40 rows, totals per verdict
procwho wt --verdict ready -n 100       # merged worktrees whose every check passed
procwho wt --verdict review              # merged, but something blocks; see blockers
procwho wt --check ~/code/wt/feature-x   # one worktree's full readiness checklist
procwho wt --sort age --repo example-project
procwho wt --no-size                     # skip disk usage (git status only)
procwho wt --json > worktrees.json
procwho wt --pr                          # also ask GitHub (gh) which PRs were merged
procwho wt --all                         # include main checkouts
procwho wt --root ~/code --container ~/agent-worktrees
```

## Discovery and folder choice

Repositories are found from running agent workloads and workloads linked to agents,
agent worktree containers, selected project roots, and procwho's remembered repositories.
Agent cwds are deduplicated before resolving at most 256 directories per scan. Resolution
reads Git's `.git` file/directory and `commondir` layout without a subprocess per process.
Each distinct common Git directory is scanned once. `git worktree list --porcelain` finds
all its linked worktrees, wherever they live. Git's safe read flags still apply.

`repos[].discovered_via` and `worktrees[].discovered_via` report `live_process`, `container`,
`root`, or `remembered`. The first source wins in that order. Orphaned directories use their
walk source. `repos[]` includes discovered repositories with no linked worktrees too.
`--no-procs` disables live seeding and live-use checks; remembered discovery still applies.

Live-discovered repo roots are kept in `<state>/known-repos.json`, with `last_seen_unix`.
The list retains the 500 most recently seen unique roots and drops paths that no longer exist.
Later scans can find their worktrees without a running agent. `procwho worktrees --forget-known`
clears only this procwho-owned list and exits; a later scan can learn live repos again.

Without config, existing conventional candidates are searched at depth 3: `~/repos`, `~/code`,
`~/src`, `~/dev`, `~/Developer`, `~/Projects`, `~/projects`, `~/workspace`, `~/work`,
`~/git`, `~/github`, `~/Code`, `~/Sites`, and `~/go/src`. Case-equivalent paths are deduplicated.
`~/Documents` and `~/Desktop` remain selectable candidates but are never default roots or probed.
The home directory itself is no longer walked. Automatic Git-file pointers and linked-worktree
entries into protected folders are not read unless that folder was explicitly selected as a
root/container. Such skipped linked entries produce a scan note. Configured `worktree_roots` replaces the default
roots; explicit `--root` wins. `--no-default-roots` permits an empty explicit selection.
Containers and live/remembered discovery apply independently of that selection.

The app's first **Scan worktrees** opens **Where are your projects?**, also reachable from
Settings > Worktrees > **Choose folders…**. A bounded, off-main-thread CLI probe counts repos
at depth 2 with a shared two-second/20,000-entry budget. Counts are suggestions, not the
full depth-3 scan. Folders with repos start selected; empty folders do not. Documents and Desktop
start unchecked with “macOS will ask for permission” and are not probed, even in the scriptable
`procwho worktrees --suggest-roots --json` output. Their `repo_count` is null; existence is
assumed so listing candidates never opens protected folders. Other unprobed/timed-out counts
are null too. Add folder accepts other locations, including external drives. **Scan** saves
roots in UserDefaults and scans; **Not now** leaves them unchanged. An empty selection still
finds automatic sources. The empty result names folders searched and offers the chooser again.

## Worktrees found automatically

Only existing containers are walked. Locations below are observed filesystem layouts or
supported by the linked official docs/source; these do not prove every version uses them.
Repo-local folders are entered when their main repo is discovered. Custom locations are found
through live/remembered repos or `--container PATH`.

| Product | Location | Evidence / scope |
|---|---|---|
| T3 Code | `~/.t3/worktrees` (depth 3) | Observed managed and temporary checkouts on macOS; historical defaults, custom roots vary |
| Codex app | `~/.codex/worktrees` (depth 3) | Observed local linked checkouts; [worktree docs](https://developers.openai.com/codex/app/worktrees) |
| Cursor | `~/.cursor/worktrees` (depth 3) | Observed local `.git` file checkouts; [parallel/worktree docs](https://cursor.com/docs/configuration/worktrees) |
| Claude Code / Desktop | `<repo>/.claude/worktrees` (depth 2); `~/.claude/worktrees` (depth 3, legacy compatibility) | [Documented repo-local default](https://code.claude.com/docs/en/desktop#run-a-session-in-its-own-worktree); global layout retained from prior local observation, absent on this check |
| Conductor | `~/conductor/workspaces` (depth 3) | [Documented default since 0.25.0](https://www.conductor.build/changelog/0.25.0-workspace-storage-improvements-ai-response-metadata-and-slash-commands) |
| Windsurf / Cascade | `~/.windsurf/worktrees` (depth 3) | [Documented legacy Cascade location](https://docs.devin.ai/desktop/cascade#location) |
| Factory / Droid | `~/.factory/worktrees` (depth 3) | [Documented desktop default](https://docs.factory.com/factory-app/worktrees); CLI supports a [custom managed root](https://github.com/Factory-AI/factory/blob/main/docs/reference/cli-reference.mdx#git-worktrees) |
| OpenCode | `~/.local/share/opencode/worktree` (depth 3) | [Upstream default under global data](https://github.com/anomalyco/opencode/blob/dev/packages/core/src/worktree/strategies.ts); XDG relocation/custom strategies require `--container` or live seeding |
| Gemini CLI | `<repo>/.gemini/worktrees` (depth 2) | [Documented experimental worktree mode](https://github.com/google-gemini/gemini-cli/blob/main/docs/cli/git-worktrees.md) |
| Kilo Code | `<repo>/.kilo/worktrees` (depth 2) | [Upstream WorktreeManager](https://github.com/Kilo-Org/kilocode/blob/main/packages/kilo-vscode/src/agent-manager/WorktreeManager.ts) |
| Vibe Kanban | `$TMPDIR/vibe-kanban/worktrees`, `$TMPDIR/vibe-kanban-dev/worktrees` (depth 3) | [macOS temp root](https://github.com/BloopAI/vibe-kanban/blob/main/crates/utils/src/path.rs), [worktree suffix](https://github.com/BloopAI/vibe-kanban/blob/main/crates/worktree-manager/src/worktree_manager.rs); custom workspace overrides need live seeding or `--container` |

No guessed global container is added for Antigravity, Grok, Kiro, Amp, Zed, pi or Crush.
[Antigravity documents worktree support](https://antigravity.google/docs/features) but a stable
full container path was not verified; `.system_generated/worktrees` alone is not a root.
[Kiro workflows](https://kiro.dev/docs/workflows/) can use worktrees but no fixed global root
was verified. [Amp creates sibling folders](https://ampcode.com/news/one-runner-many-worktrees);
[Zed defaults to a project-relative `../worktrees` location](https://zed.dev/docs/reference/all-settings).
Those repos are covered by Git enumeration after root/live discovery. Upstream
[pi](https://github.com/badlogic/pi-mono) and [Crush](https://github.com/charmbracelet/crush)
source trees supplied no native worktree-container module; extension-defined paths remain custom.
Grok's observed grove directory and worktree database filename do not establish a checkout container.
The local `.gemini`, `.antigravity`, `.kiro`, OpenCode config/data and selected agent application
support directories supplied no additional `.git` file container in the bounded directory-only check.
Cloud/background agents on remote machines are outside the local process/disk inventory.

| Verdict | Meaning (precedence order) |
|---|---|
| `missing` | directory gone; git calls the entry prunable |
| `orphaned-dir` | has a `.git` file, but its repo does not list it (or the repo is gone); copies of a worktree land here |
| `in-use` | a live process cwd is inside it (`--no-procs` skips this check) |
| `scheduled` | a launchd job, crontab line or keep provider mentions the worktree or a path inside it (`--no-schedules` skips launchd and cron); the reason names the job. A merged, clean, unlocked worktree is `review` instead, with `scheduled` as its blocker |
| `has-work` | tracked changes, untracked files, or commits on no remote-tracking ref whose changes are not in the default branch |
| `default-branch` | a checkout of the repo's default branch (the branch has the default branch's name, for example local `main` when the default is `origin/main`; a feature branch that merely tracks `origin/main` does not count); merged trivially, but usually kept on purpose, so not a leftover |
| `ready` | merged (see below), clean, not locked, and every [readiness check](#readiness-checks) passed |
| `review` | merged, clean, not locked, but at least one readiness check failed or is unknown |
| `merged-locked` | merged and clean, but `git worktree lock`ed |
| `stale` | not merged, clean, idle, no activity for `--stale-days` (default 7) |
| `active` | none of the above |
| `unknown` | a fact the decision needed could not be determined; the reason says which |

These labels are for review, not instructions. Unknown is never reported as "no": a field that
could not be read is `null` in JSON, with a note.

## Readiness checks

A wrong "ready" loses someone's work; a missed cleanup only costs disk space. So a merged,
clean worktree starts as `review` and becomes `ready` only when every check below passes.
A check that fails, could not be read, was not run or rests on stale facts is a blocker.

| Check | Passes when | Unknown when |
|---|---|---|
| `verdict` | the facts above give a merged, clean, unlocked candidate | |
| `merged` | ancestor, content or PR merge (see below) | merge state unreadable |
| `clean` | no tracked changes, no untracked files, no tracked file hidden from status by assume-unchanged or skip-worktree (sparse-checkout files absent from disk excepted), and no rebase, merge, cherry-pick, revert or bisect in progress | `git status` failed |
| `unpushed` | no commits on no remote, or their changes are in the default branch | `rev-list` failed |
| `fetch` | last fetch within `--fetch-days` (config `fetch_max_days`, default 7), or the repo has no remotes | never fetched |
| `in-use` | no live process cwd inside it | `--no-procs` |
| `last-seen` | procwho's process history saw no process with its cwd there | no history, or one recorded by an older procwho without working directories; the newest unbroken run of samples (no gap over an hour) spans less than `--history-hours` (default 24); newest sample older than an hour |
| `scheduled` | no launchd plist, crontab line or keep provider names a path in it | `--no-schedules`; `crontab -l` or a plist unreadable; a keep provider failed or is stale |
| `recent-writes` | no file outside rebuildable directories and `.git` was written in the last `--recent-days` (default 7) more than a minute after git last moved its HEAD (checkout, commit or reset: HEAD, its reflog, or the tip commit time; not the index, which any `git status` rewrites) | the walk was cut short or hit unreadable entries |
| `agent-session` | no Claude Code or Codex session file from the last `--recent-days` has its cwd there | session files unreadable, not fully indexed yet, holding more than 256 cwds, or more than 3000 of them |
| `stash` | no `git stash` entry was made on its branch (detached: at its commit) | `stash list` failed; detached, and a stash made on a detached HEAD with its own message (which names no commit) exists |
| `dependent-branches` | no unmerged local branch is built on top of it | `for-each-ref` failed |
| `nested-repos` | no other repository or worktree inside it | it has a submodule (commits and changes inside it are not checked, and in a linked worktree its git dir goes with the worktree); another filesystem is mounted inside it; the walk was cut short |
| `ignored-data` | no gitignored files git cannot rebuild (see below) | `ls-files` failed |
| `open-pr` | (`--pr` only) no open PR whose head is its branch name or its tip | `gh` failed; 200 or more open PRs and none matched |

Each check in JSON is `{id, status, evidence, verify}`: `status` is `pass`, `fail` or
`unknown`, `evidence` says what was found, and `verify` is one read-only shell command that
shows the same fact (`git --no-optional-locks ...`, `find`, `grep`, `lsof`, `stat`,
`sqlite3 -readonly`, `gh pr list`). procwho never prints a command that changes anything.
Each worktree also has `ready` and `blockers[]` (ids of checks that did not pass), and the
report has `readiness {ready, ready_bytes, ready_unsized, review, top_blockers}`. Checks are
built for `ready`, `review` and `merged-locked` worktrees and for every `--check` path.

Where the inputs come from:

- **Process history.** Each `procwho sample` stores each workload's working directories in
  `<state>/history.db` for 72 hours. The scan opens it read-only. Without a history that
  spans `--history-hours`, has a sample from the last hour and no gap over an hour,
  `last-seen` is unknown, so nothing is ready. This is on purpose: a job that runs once a
  day is invisible to a single process snapshot. Three ways to record it:
  - the menu bar app samples about every 60 s while it runs, also with the panel closed or
    the display asleep (Settings > Worktrees > Record process history, on by default; it
    pauses on battery below 20%, and skips a minute while a refresh is taking its own
    snapshot);
  - `procwho watch --install` writes `~/Library/LaunchAgents/dev.procwho.sample.plist`, which
    runs the procwho binary's absolute path with `sample` every 60 s (`StartInterval`), and
    loads it with `launchctl bootstrap gui/<uid>`. `procwho watch --uninstall` runs
    `launchctl bootout` and removes only that plist; the history is kept. Both refuse to
    touch a plist at that path that procwho did not write, and print what they did. They
    are the only procwho commands that write outside its state directory. If the procwho
    binary moves, run `--install` again;
  - `procwho watch` in a terminal, or `procwho sample` from a scheduler of your own.
- **Agent sessions.** Session files of Claude Code (`$CLAUDE_CONFIG_DIR/projects/*/*.jsonl`,
  else `~/.claude/projects`) and Codex (`~/.codex/sessions/YYYY/MM/DD/*.jsonl`, any day
  folder) modified in the last `--recent-days`, at most the newest 3000. Every `"cwd"` field in
  a file counts, wherever it is, since a session can move into a worktree partway through. No
  message text is kept. Session files are append-only and can total gigabytes, so procwho
  keeps an index in `<state>/session-cwds-v2.json` (per file: bytes read, cwds seen) and reads only
  what was appended since, at most 1 GiB per scan. Until every file is indexed (a few scans
  the first time), `agent-session` is unknown for worktrees no session matched.
- **Newest write and nested repositories** come from the size walk, or with `--no-size` or a
  cached size, from the same walk without entering rebuildable directories (500,000 entries
  at most). `.DS_Store` does not count as a write.
- **Keep providers** (off unless configured) let you declare schedulers procwho cannot read:
  each prints `[{"label": "...", "paths": ["/abs/path", "~/path"]}]`. See
  [CONFIGURATION.md](CONFIGURATION.md#keep-providers).

The table ends with `N ready (size), M need review.` and the most common blockers, for
example `Blockers: last-seen 12, recent-writes 5, fetch 3`.

## Limits to keep in mind

- Merged, ahead/behind and unpushed are only as fresh as each repo's last fetch
  (`FETCH_HEAD` in the common git dir). procwho never fetches. Each worktree carries
  `fetched_at` and `fetch_age_secs` (`null` if never fetched), and its row adds
  "fetched 3d ago" once the last fetch is older than 24 hours.
- Merged means any of: the tip is an ancestor of the default branch (`merged`); every change
  on the branch is already in the default branch (`content_merged`, see below); or, with
  `--pr`, a GitHub PR was merged with exactly this tip as its head. The reasons say which,
  `merge_basis` records it (`ancestor`, `content` or `pr`, checked in that order; `null` when
  not merged), and merged rows show it as `(basis: ...)`.
  Unpushed commits of a merged branch do not make it `has-work`; tracked changes and
  untracked files always do.
- `content_merged` catches squash and rebase merges offline: procwho merges the tip into the
  default branch in memory (`git merge-tree --write-tree`, git 2.38+) and compares the result
  tree with the default branch's tree. Equal trees mean merging would change nothing:
  "all changes on this branch are already in origin/main (squash or rebase merge), as of last
  fetch". A conflict or error means not contained (or unknown, with a note). It is only run
  for tips that are not ancestors of the default branch. Caveats: it compares against the
  local copy of the default branch ref (as of the last fetch), so something merged since
  shows as not contained; it is also true for a branch with no net changes; and if the
  default branch later changed the same lines again, a squash-merged branch shows as not
  contained (the cautious direction).
- `scheduled` catches worktrees that no process uses right now but a job runs from. procwho
  reads `~/Library/LaunchAgents/*.plist`, plus `/Library/LaunchAgents` and
  `/Library/LaunchDaemons` where readable, and looks at `WorkingDirectory`, `Program`,
  `ProgramArguments`, `StandardOutPath` and `StandardErrorPath`. It also reads the user crontab
  (`crontab -l`; comments and `NAME=value` lines are skipped). A worktree matches when one of
  those values, or an absolute, `~/` or `$HOME/` path inside a command string, is the worktree
  root or a path under it. Only the job definition is read: procwho does not ask launchd
  whether the job is loaded (a plist with `Disabled` set says so in the reason). Jobs run by
  other schedulers are not seen unless a keep provider names them.
  `worktrees[].scheduled_by` lists `{source, label, origin}` per job (`source` is `launchd`,
  `cron` or `provider`; `origin` is the plist file or the provider name).
- Flags (facts, not verdicts) are shown on the reasons line: `upstream-gone` (the branch's
  upstream was deleted, typically after its PR was merged), `locked`, `detached`, and
  `ignored-data` with its size.
- `ignored-data` flags that a `ready`, `review`, `merged-locked` or `stale` worktree holds
  gitignored files git cannot rebuild: `.env*`, `state/`, `data/`, `backups/`, `*.db`,
  `*.sqlite`, `logs/`, `runs/`, `output/` and the like. procwho lists ignored paths with
  `git ls-files --others --ignored --exclude-standard --directory` (a fully ignored directory
  is one entry) and counts every entry that is not, and is not inside, a rebuildable
  directory; rebuildable directories inside a counted entry are subtracted. `.DS_Store` is
  not counted. A file that merely has a rebuildable name (a file called `build`) counts.
  Ignored rebuildable build-output folders (`target/`, `build/`, `dist/`, `.next/`,
  `.cache/`, ...) are also searched for data files (`.env*` other than examples, `*.db`,
  `*.sqlite`, `*.sqlite3`) and for other git repositories (listed by their `.git`), up to
  200,000 entries per worktree; past that, or in an unreadable folder or entry, the check is
  unknown. Package installs (`node_modules`, `.venv`, `venv`, `.tox`,
  `.gradle`, `__pycache__`) are not searched: they ship their own fixture databases. `worktrees[].ignored_data` is `{bytes, count, top}` with the five largest
  `{path, bytes}` entries (`null` when none, or for other verdicts), and `totals[]` adds
  `ignored_data_bytes` and `ignored_data_worktrees`. Removing the worktree deletes these
  files. For a merged worktree it is a blocker (the `ignored-data` check), so it stays in
  `review`. It is measured even with `--no-size`.
- `--pr` (off by default) runs one `gh pr list --state merged --limit 200` and one
  `gh pr list --state open --limit 200` per repo with a GitHub remote, passing only that
  remote's `owner/name`; 10 s timeout; cached in `<state>/worktree-prs.json` for 6 hours
  (open PRs: 10 minutes). A missing, logged-out or failing `gh` is a note.
  The match is by branch name; only a PR merged at exactly the worktree's tip
  (`head_matches_tip`) into the default branch (`into_default`) counts as merged. A
  same-named PR at another tip, or one merged at this tip into another branch such as a
  release branch, is a reason line only.
  Without `--pr`, `pr_merged` is `null` and the notes say PR state was not checked.
- Sizes are allocated blocks (`st_blocks * 512`, lstat, hard links counted once, symlinks not
  followed, one filesystem). APFS clones share blocks, so the sum can be larger than what
  removing the worktree would free. Sizes are cached in `<state>/worktree-sizes.json` for
  `--size-ttl` minutes (default 30) and marked `size cached` with their age.
- Last activity is the newest of: tip commit date, the worktree's `index`, `HEAD` and
  `logs/HEAD` mtimes, and the worktree directory mtime.
- Under the totals: `N ready (size), M need review.` with the most common blockers and the
  APFS clone caveat. procwho never deletes anything and prints no deletion commands.

See [JSON output](JSON.md#worktrees) for the worktree fields.

Read-only and low impact: only read commands run (`worktree list`, `for-each-ref`,
`symbolic-ref`, `branch --merged`, `merge-base --is-ancestor`, `log`, `status`, `rev-list`,
`rev-parse`, `config --get-regexp`, `ls-files`, `stash list`, `merge-base`), plus `merge-tree --write-tree`, which writes objects. It
runs with `GIT_OBJECT_DIRECTORY` set to a fresh temp dir and the repo's objects as an
alternate, under `sandbox-exec` with every file write denied outside that temp dir. The
sandbox is needed because git "freshens" (touches the mtime of) an existing object instead of
writing a copy. The temp dir is removed afterwards, and a test checks that the repo's `.git`
is byte- and mtime-identical. Every git call runs with `-c core.fsmonitor=false -c core.untrackedCache=false --no-optional-locks`, so no
`git fsmonitor--daemon` is started and no index lock is taken. Each call has a 10 s timeout
(the field becomes unknown), work runs on `--jobs` threads (default 4), and git children and
walker threads run with iCloud materialization turned off, so a worktree under an
iCloud-synced folder reports unknown instead of downloading evicted files. Nothing is pruned,
removed, fetched or checked out. Outside git, procwho reads launchd job plists and runs
`crontab -l` (10 s timeout) for the `scheduled` verdict; it never calls `launchctl`. For the
readiness checks it opens its own history database read-only and reads the head and tail of
recent agent session files. Keep providers run in the same no-write, no-network sandbox as
label providers. The size cache, known-repo list and, with `--pr`, the PR cache are procwho-owned files.

Library: `procwho_wt::scan(&Options::default(), Some(&live))` returns a serializable `Report`;
`procwho_wt::render(&report, n)` formats it. `live` is a list of `procwho_wt::LiveUse`
(the CLI maps `procwho_proc::Snapshot::collect().live_uses()` into it). The readiness inputs
are `Options::history`, `sessions` and `keep`; left at their defaults they are unchecked,
so nothing is ready. `procwho_mcp::worktree_inputs` fills them the way the CLI does.


The menu bar app searches repo, branch and path locally and sorts by Size,
Idle time or Repo. The verdict legend filters the list; the hero's "N ready"
and "M need review" captions apply those filters too. Expanded review rows list
their blockers with evidence. Clearable chips show active filters even when
no rows match. Free space is the home volume's latest status measurement,
not a claim about every worktree volume. Measure sizes runs a read-only sizing
scan; errors explain the failed read, and cached sizes retain measurement time.

Shared system temporary directories (`/tmp`, `/private/tmp`) are not default containers:
they can hold other users' data and large unrelated trees. Agents and review tools sometimes
create throwaway worktrees there. Select a specific folder with `--root` or `--container`;
live agent repositories and remembered repositories can also identify them without walking
the shared directory.
