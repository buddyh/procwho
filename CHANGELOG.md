# Changelog

All notable changes to this project are documented here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).
Versions follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.0] - 2026-11-23

### Changed

- Worktree detection is off by default. Set `"worktrees_enabled": true` in
  `~/.config/procwho/config.json` to turn it on. While it is off, `procwho worktrees` exits 2
  without running git (`--forget-known` still works), the MCP tools `procwho_worktrees` and
  `procwho_worktree_check` return an error naming the key, and the menu bar app runs no
  worktree scans. `procwho config` shows the value.
- The menu bar app's Record process history follows worktree detection unless you set it.

### Added

- Worktree removal readiness. A merged, clean worktree is now `ready` only when every check
  passes, and `review` otherwise; this replaces `merged-idle`. Checks: verdict, merged,
  clean, unpushed, fetch age (`--fetch-days`, config `fetch_max_days`, default 7), live
  use, last seen in procwho's process history, scheduled jobs, recent writes after git last
  touched the worktree, recent Claude Code / Codex sessions, stashes on the branch, branches
  built on top, nested repositories, ignored data, and with `--pr` an open PR. Unknown,
  unchecked or stale facts are blockers. JSON adds `ready`, `blockers[]`, `checks[]` (each
  with evidence and a read-only `verify` command), `tree_facts` and `readiness`; schema 4.
- The worktree table ends with "N ready (size), M need review" and the top blockers,
  instead of how much removing every merged worktree could free.
- `procwho worktrees --check PATH` prints one worktree's full checklist.
- MCP tool `procwho_worktree_check(paths)`; the server instructions say to call it before
  recommending any removal.
- The process history stores each workload's working directories (72 hours).
- The menu bar app records a process history sample about every 60 s while worktree
  detection is on, never at the same time as another process snapshot, so worktrees can
  become ready. Settings > Worktrees > Record process history overrides it.
- `procwho watch --install` writes and loads a user LaunchAgent
  (`~/Library/LaunchAgents/dev.procwho.sample.plist`) that runs `procwho sample` every 60 s;
  `procwho watch --uninstall` unloads it and removes that plist. Both refuse to touch a plist
  procwho did not write.
- Optional `keep_providers` in the config: commands that print `[{label, paths}]` for
  schedulers procwho cannot read, run in the label-provider sandbox.
- Worktree verdict `scheduled`: a launchd job plist or crontab line mentions the worktree
  (after `in-use`). The reason names the job label or crontab line; JSON adds
  `scheduled_by`. `--no-schedules` skips the check.
- Worktree verdict `default-branch` for checkouts of the repo's default branch (after
  `has-work`), so they no longer show as `merged-idle`.
- `ignored-data` flag on merged-idle, merged-locked and stale worktrees that hold gitignored
  files git cannot rebuild, with sizes in the row and `ignored_data` paths in JSON and MCP.
- Per-worktree `merge_basis` (`ancestor`, `content`, `pr`), `fetched_at` and
  `fetch_age_secs`; rows show the basis and a fetch age older than 24 hours.

### Fixed

- With `--pr`, a PR merged at the worktree's tip into a branch other than the default (a
  release branch, say) no longer counts as merged. `pr_merged` adds `base_ref` and
  `into_default`.

### Changed

- `.pytest_cache`, `.mypy_cache`, `.ruff_cache`, `.tox`, `.gradle` and `*.egg-info` count
  as rebuildable.

## [0.1.0] - 2026-11-16

### Added

- Plain-language ownership evidence, impact descriptions, findings and CLI summaries,
  with complete redaction at report output boundaries.

- App attribution for macOS code-sign clones, including Chrome, using matching
  installed bundle IDs and executable paths at medium confidence.

- Nullable, existing outer app `bundle_path` in workload JSON for native app icons.

- Exclusive process members in `status --json --members` and `why`, with sorted,
  redacted commands and bounded MCP explanations.

- Worktree discovery from deduplicated live-agent and associated-process directories,
  bounded remembered repositories, per-row discovery sources, and verified Cursor,
  Conductor, Windsurf, Factory, OpenCode, Gemini, Kilo and Vibe Kanban containers.
- First-scan project folder chooser, bounded CLI root suggestions, protected-folder
  permission notes, custom folders and an empty-results chooser shortcut.
- RAM-relative swap meter and pressure/disk-aware colour, GB-based Automatic swap
  alerts, critical-pressure alerts and migration from legacy percentage preferences.
- Conventional `git`, `github`, `Code`, `Sites` and `go/src` root candidates;
  Documents/Desktop are opt-in and never probed. `worktrees --forget-known` clears
  procwho-owned repository memory.

- Physical Memory Used, available, wired and compressed bytes from macOS VM
  counters, plus kernel memory pressure in CLI, MCP and the menu bar app.
- Evidence-based agent associations and exclusive agent/associated/medium totals.
- Three persisted Overview views, matching menu bar choices, partial strip
  highlights, linked workload badges and a Pressure gauge with Load fallback.
- Copy naming rule in workload detail, `why --rule`, and MCP `suggested_rule`,
  with safe matcher selection, current match counts and a worked naming guide.
- Schema v3 status, workload reports and MCP results; shared glossary and neutral
  screenshots cover the new memory views and naming workflow.

- First public release of the macOS CLI and Swift menu bar app.
- Process ownership labels for apps, launchd services, coding-agent sessions,
  shared hosts, tool sets, detached leftovers, and unknown workloads.
- Globally ranked workloads with optional family grouping, a separate Unknown owner
  family, session/helper counts, visible filters and system visibility controls.
- Footprint accounting, estimated nonresident memory, explicit composition and RAM-relative swap
  context, CPU sample states and ages, ownership evidence and bounded history.
- Neutral review scope and machine pressure context before individual findings.
- Searchable and sortable git worktrees with usage, measured disk sizes and ages,
  home-volume free space, git state and descriptive review labels.
- Timestamped, versioned JSON and redacted text output with named inclusive and
  exclusive accounting; complete workload names and descriptive impact.
- Read-only MCP over stdio with untrusted-host-data warnings and instance-bound
  protection for the calling connection's ancestors, session, host and tool helpers.
- A "~mostly not in RAM" estimate badge and explicit identity-confidence labels.
- Alerts that default off, with separate macOS notification permission controls.
- Optional configuration for scan roots, label providers, and additional agent rules.
- MIT licence, contribution guidance, CI, and local release packaging scripts.

[Unreleased]: https://github.com/buddyh/procwho/compare/v0.2.0...HEAD
[0.2.0]: https://github.com/buddyh/procwho/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/buddyh/procwho/releases/tag/v0.1.0
