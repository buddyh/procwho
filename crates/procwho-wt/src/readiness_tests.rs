//! Readiness traps and controls with real git repositories.
//!
//! Every trap is a merged, clean worktree that someone still uses or that holds something git
//! cannot give back. Each must come out `review` with the blocker that names the trap. The
//! controls (one squash-merged, one merged by ancestry, nothing else going on) must come out
//! `ready`.

use super::*;
use crate::readiness::Status;
use crate::tests::{by_path, sh_git};

fn set_mtime(p: &Path, t: i64) {
    let tv = [
        libc::timeval {
            tv_sec: t,
            tv_usec: 0,
        },
        libc::timeval {
            tv_sec: t,
            tv_usec: 0,
        },
    ];
    let c = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).unwrap();
    assert_eq!(unsafe { libc::utimes(c.as_ptr(), tv.as_ptr()) }, 0, "{p:?}");
}

/// Set the mtime of every file under `dir` (not `.git`) to `t`.
fn backdate_tree(dir: &Path, t: i64) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if e.file_name() == ".git" {
            continue;
        }
        if p.is_dir() {
            backdate_tree(&p, t);
        } else {
            set_mtime(&p, t);
        }
    }
}

/// The same path spelled through the temp dir's symlink (`/var/...` for `/private/var/...`).
fn canon_lenient_alias(p: &Path) -> PathBuf {
    let real = canon(&std::env::temp_dir());
    match p.strip_prefix(&real) {
        Ok(rest) => std::env::temp_dir().join(rest),
        Err(_) => p.to_path_buf(),
    }
}

fn commit(dir: &Path, file: &str, body: &str) {
    std::fs::write(dir.join(file), body).unwrap();
    sh_git(dir, &["add", file]);
    sh_git(dir, &["commit", "-q", "-m", file]);
}

/// Commit with author and committer dates `secs_ago` seconds in the past.
fn commit_dated(dir: &Path, file: &str, secs_ago: i64) {
    std::fs::write(dir.join(file), "x\n").unwrap();
    sh_git(dir, &["add", file]);
    let date = format!("{} +0000", now_unix() - secs_ago);
    let out = std::process::Command::new("git")
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "user.name=t",
            "-c",
            "user.email=fixture",
        ])
        .args(["commit", "-q", "-m", file])
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_DATE", &date)
        .env("GIT_COMMITTER_DATE", &date)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Inputs under which nothing but the fixture itself can block `ready`.
fn quiet_inputs(now: i64) -> (Input<SeenHistory>, Input<Sessions>) {
    (
        Input::Read(SeenHistory {
            uses: Vec::new(),
            oldest_sample: Some(now - 48 * 3600),
            newest_sample: Some(now - 60),
            samples: 2880,
            max_gap: Some(60),
            db: PathBuf::from("/nonexistent/history.db"),
        }),
        Input::Read(Sessions {
            sessions: Vec::new(),
            checked: vec!["/nonexistent/sessions".into()],
            complete: true,
            days: 7,
            notes: Vec::new(),
        }),
    )
}

fn blockers(r: &Report, p: &Path) -> Vec<&'static str> {
    by_path(r, p).blockers.clone()
}

#[test]
fn traps_need_review_and_plain_merges_are_ready() {
    let base = std::env::temp_dir().join(format!("procwho-ready-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let base = canon(&base);
    let (origin, main, wts) = (base.join("origin.git"), base.join("main"), base.join("wts"));
    for d in [&origin, &main, &wts] {
        std::fs::create_dir_all(d).unwrap();
    }
    sh_git(&origin, &["init", "-q", "--bare", "-b", "main"]);
    sh_git(&main, &["init", "-q", "-b", "main"]);
    commit(&main, ".gitignore", ".env\n*.db\nvendor/\ntarget/\n");
    commit(&main, "report.txt", "report\n");
    sh_git(
        &main,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    sh_git(&main, &["push", "-q", "-u", "origin", "main"]);

    // One branch and worktree per case; all but `squash` are merged into main by merge commit.
    let names = [
        "plain", "squash", "logs", "envdb", "stash", "base", "nest", "sched", "session", "seen",
        "submod", "lost", "builddb",
    ];
    for n in names {
        let p = wts.join(n);
        sh_git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                n,
                p.to_str().unwrap(),
                "main",
            ],
        );
        if n == "logs" || n == "lost" {
            // The job runs days after the last commit.
            commit_dated(&p, &format!("{n}.txt"), 2 * 86400);
        } else {
            commit(&p, &format!("{n}.txt"), &format!("{n}\n"));
        }
    }
    // `child` is built on top of `base`, and not merged.
    let child = wts.join("child");
    sh_git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "child",
            child.to_str().unwrap(),
            "base",
        ],
    );
    commit(&child, "child.txt", "child\n");
    sh_git(&main, &["worktree", "remove", child.to_str().unwrap()]);
    for n in names.iter().filter(|n| **n != "squash") {
        sh_git(&main, &["merge", "-q", "--no-ff", "-m", n, n]);
    }
    sh_git(&main, &["merge", "-q", "--squash", "squash"]);
    sh_git(&main, &["commit", "-q", "-m", "squash"]);
    // sqbase: two commits, squash-merged. sqchild was started from its FIRST commit, so it
    // does not contain the tip but still shares this branch's work.
    let sqbase = wts.join("sqbase");
    sh_git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "sqbase",
            sqbase.to_str().unwrap(),
            "main",
        ],
    );
    commit(&sqbase, "sq1.txt", "one\n");
    sh_git(&main, &["branch", "sqchild", "sqbase"]);
    commit(&sqbase, "sq2.txt", "two\n");
    sh_git(&main, &["merge", "-q", "--squash", "sqbase"]);
    sh_git(&main, &["commit", "-q", "-m", "sqbase"]);
    let sqchild = wts.join("sqchild");
    sh_git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            sqchild.to_str().unwrap(),
            "sqchild",
        ],
    );
    commit(&sqchild, "sqchild.txt", "child\n");
    sh_git(&main, &["worktree", "remove", sqchild.to_str().unwrap()]);
    sh_git(&main, &["push", "-q", "origin", "main"]);
    sh_git(&main, &["fetch", "-q", "origin"]);
    sh_git(
        &main,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );

    let now = now_unix();
    // logs: a daily job rewrites a tracked report with the same bytes. Git sees no change,
    // but the file was written an hour after git last touched the worktree.
    let logs = wts.join("logs");
    backdate_tree(&logs, now - 3 * 3600);
    let gd = main.join(".git/worktrees/logs");
    for f in ["index", "HEAD", "logs/HEAD"] {
        set_mtime(&gd.join(f), now - 3 * 3600);
    }
    std::fs::write(logs.join("report.txt"), "report\n").unwrap();
    // Then an editor runs a plain `git status`, which rewrites the index: still a recent write.
    set_mtime(&gd.join("index"), now);
    // envdb: gitignored secrets and a database.
    std::fs::write(wts.join("envdb/.env"), "TOKEN=x\n").unwrap();
    std::fs::write(wts.join("envdb/app.db"), vec![0u8; 8192]).unwrap();
    // stash: work set aside on the branch, which was then renamed.
    std::fs::write(wts.join("stash/stash.txt"), "changed\n").unwrap();
    sh_git(&wts.join("stash"), &["stash", "-q"]);
    sh_git(&wts.join("stash"), &["branch", "-m", "stash-renamed"]);
    // nest: an ignored clone of another repository inside the worktree.
    std::fs::create_dir_all(wts.join("nest/vendor/tool/.git")).unwrap();
    std::fs::write(
        wts.join("nest/vendor/tool/.git/HEAD"),
        "ref: refs/heads/main\n",
    )
    .unwrap();
    // builddb: a database written inside a rebuildable build folder.
    std::fs::create_dir_all(wts.join("builddb/target/cache")).unwrap();
    std::fs::write(wts.join("builddb/target/cache/state.sqlite"), "x").unwrap();
    std::fs::write(wts.join("builddb/target/cache/lib.rlib"), "x").unwrap();
    // lost: an experiment committed on a detached HEAD after the merge, then abandoned by
    // switching back. Only this worktree's reflog still reaches it.
    let lost = wts.join("lost");
    sh_git(&lost, &["checkout", "-q", "--detach"]);
    commit(&lost, "experiment.txt", "try\n");
    sh_git(&lost, &["checkout", "-q", "lost"]);
    // submod: a submodule checkout whose git dir lives under this worktree's metadata.
    std::fs::create_dir_all(wts.join("submod/vendor/lib")).unwrap();
    std::fs::write(
        wts.join("submod/vendor/lib/.git"),
        "gitdir: ../../../main/.git/worktrees/submod/modules/lib\n",
    )
    .unwrap();

    let (history, sessions) = quiet_inputs(now);
    let mut history = history;
    if let Input::Read(h) = &mut history {
        h.uses.push(SeenUse {
            cwd: wts.join("seen/sub").display().to_string(),
            workload: "nightly sync".into(),
            kind: "detached".into(),
            last_unix: now - 5 * 3600,
        });
    }
    let mut sessions = sessions;
    if let Input::Read(s) = &mut sessions {
        // Recorded under the uncanonical spelling of the temp dir (/var vs /private/var).
        let alias = std::env::temp_dir()
            .join(format!("procwho-ready-{}", std::process::id()))
            .join("wts/session");
        assert_ne!(
            alias,
            wts.join("session"),
            "temp dir should be a symlink alias"
        );
        s.sessions.push(AgentSession {
            agent: "Claude Code".into(),
            cwd: alias.display().to_string(),
            modified_unix: now - 2 * 3600,
            file: "/nonexistent/sessions/p/s.jsonl".into(),
        });
    }
    let keep = vec![KeepSource {
        name: "my scheduler".into(),
        jobs: vec![schedule::Job {
            source: schedule::Source::Provider,
            label: "nightly-export".into(),
            origin: Some("my scheduler".into()),
            disabled: false,
            // A log the job has not written yet: the folder does not exist.
            paths: vec![canon_lenient_alias(&wts.join("sched/out/nightly.log"))],
        }],
        complete: true,
    }];
    let opts = Options {
        roots: vec![(base.clone(), 1)],
        containers: vec![],
        state_dir: base.join("state"),
        jobs: 2,
        schedules: Schedules::Given(Vec::new()),
        keep,
        history,
        sessions,
        ..Default::default()
    };
    let r = scan(&opts, Some(&[]));
    let w = |n: &str| wts.join(n);

    // Controls: ready, every check passed.
    for (n, basis) in [
        ("plain", MergeBasis::Ancestor),
        ("squash", MergeBasis::Content),
    ] {
        let x = by_path(&r, &w(n));
        assert_eq!(
            x.verdict,
            Verdict::Ready,
            "{n}: {:?} {:#?}",
            x.reasons,
            x.checks
        );
        assert!(x.ready && x.blockers.is_empty(), "{n}");
        assert_eq!(x.merge_basis, Some(basis));
        assert!(x.checks.iter().all(|c| c.status == Status::Pass));
        let ids: Vec<&str> = x.checks.iter().map(|c| c.id).collect();
        assert_eq!(
            ids,
            readiness::IDS[..15].to_vec(),
            "every check but open-pr"
        );
    }

    // Traps: review, with exactly the blocker that names them.
    for (n, want) in [
        ("logs", vec!["recent-writes"]),
        ("envdb", vec!["ignored-data"]),
        ("stash", vec!["stash"]),
        ("base", vec!["dependent-branches"]),
        ("sched", vec!["scheduled"]),
        ("session", vec!["agent-session"]),
        ("seen", vec!["last-seen"]),
        ("lost", vec!["reflog"]),
        ("builddb", vec!["ignored-data"]),
        ("sqbase", vec!["dependent-branches"]),
    ] {
        let x = by_path(&r, &w(n));
        assert_eq!(x.verdict, Verdict::Review, "{n}: {:?}", x.reasons);
        assert!(!x.ready);
        assert_eq!(blockers(&r, &w(n)), want, "{n}: {:#?}", x.checks);
    }
    // The nested clone sits in an ignored folder, so ignored-data fires as well.
    let nest = blockers(&r, &w("nest"));
    assert!(nest.contains(&"nested-repos"), "{nest:?}");
    let ev = |n: &str, id: &str| {
        by_path(&r, &w(n))
            .checks
            .iter()
            .find(|c| c.id == id)
            .unwrap()
            .clone()
    };
    assert!(ev("logs", "recent-writes").evidence.contains("report.txt"));
    assert!(ev("envdb", "ignored-data").evidence.contains(".env"));
    assert!(ev("stash", "stash").evidence.contains("WIP on stash"));
    assert!(ev("base", "dependent-branches").evidence.contains("child"));
    assert!(ev("sched", "scheduled").evidence.contains("nightly-export"));
    assert!(ev("sched", "scheduled").evidence.contains("my scheduler"));
    assert!(ev("session", "agent-session")
        .evidence
        .contains("Claude Code"));
    assert!(ev("seen", "last-seen").evidence.contains("nightly sync"));
    assert!(ev("nest", "nested-repos").evidence.contains("vendor/tool"));
    let sm = ev("submod", "nested-repos");
    assert_eq!(sm.status, Status::Unknown, "{sm:?}");
    assert!(sm.evidence.contains("vendor/lib"));
    assert_eq!(by_path(&r, &w("submod")).verdict, Verdict::Review);

    // Nothing ever suggests a change.
    for x in &r.worktrees {
        for c in &x.checks {
            for bad in [
                "rm ",
                "worktree remove",
                "worktree prune",
                "branch -",
                "stash drop",
                "push",
            ] {
                assert!(!c.verify.contains(bad), "{}: {}", c.id, c.verify);
            }
        }
    }
    let text = render(&r, 40);
    assert!(text.contains("2 ready ("), "{text}");
    assert!(text.contains(", 12 need review."), "{text}");
    assert_eq!(r.readiness.ready, 2);
    assert!(
        !text.contains("could free") && !text.contains("rm -"),
        "{text}"
    );

    // Unknown in-use (--no-procs): even the controls need review.
    let r2 = scan(&opts, None);
    for n in ["plain", "squash"] {
        assert_eq!(blockers(&r2, &w(n)), vec!["in-use"], "{n}");
        assert_eq!(by_path(&r2, &w(n)).verdict, Verdict::Review);
    }

    // Unchecked or partial inputs are blockers, never passes.
    let partial = Options {
        schedules: Schedules::Off,
        keep: vec![KeepSource {
            name: "down".into(),
            jobs: Vec::new(),
            complete: false,
        }],
        history: Input::Failed("no process history yet".into()),
        sessions: Input::Unchecked,
        ..opts.clone()
    };
    let r3 = scan(&partial, Some(&[]));
    assert_eq!(
        blockers(&r3, &w("plain")),
        vec!["last-seen", "scheduled", "agent-session"]
    );
    // History too short, too old, or with a gap a job could run in unseen.
    for (oldest, newest, gap) in [
        (now - 3600, now - 60, Some(60)),
        (now - 48 * 3600, now - 5 * 3600, Some(60)),
        (now - 48 * 3600, now - 60, Some(48 * 3600)),
        (now - 48 * 3600, now - 60, None),
    ] {
        let mut o = opts.clone();
        o.history = Input::Read(SeenHistory {
            oldest_sample: Some(oldest),
            newest_sample: Some(newest),
            samples: 10,
            max_gap: gap,
            ..Default::default()
        });
        let x = scan(&o, Some(&[]));
        assert_eq!(blockers(&x, &w("plain")), vec!["last-seen"]);
    }

    // A FETCH_HEAD dated in the future says nothing about freshness.
    set_mtime(&main.join(".git/FETCH_HEAD"), now + 86400);
    let rf = scan(&opts, Some(&[]));
    assert_eq!(blockers(&rf, &w("plain")), vec!["fetch"]);
    // Stale fetch: merge facts may be out of date.
    set_mtime(&main.join(".git/FETCH_HEAD"), now - 10 * 86400);
    let r4 = scan(&opts, Some(&[]));
    assert_eq!(blockers(&r4, &w("plain")), vec!["fetch"]);
    assert!(by_path(&r4, &w("plain"))
        .checks
        .iter()
        .any(|c| c.id == "fetch" && c.evidence.contains("10d")));
    // A longer limit accepts it again.
    let r5 = scan(
        &Options {
            fetch_max_days: 30,
            ..opts.clone()
        },
        Some(&[]),
    );
    assert_eq!(by_path(&r5, &w("plain")).verdict, Verdict::Ready);

    // --no-size still walks for writes and nested repos.
    let r6 = scan(
        &Options {
            size: false,
            ..opts.clone()
        },
        Some(&[]),
    );
    assert_eq!(blockers(&r6, &w("logs")), vec!["fetch", "recent-writes"]);
    assert!(blockers(&r6, &w("nest")).contains(&"nested-repos"));

    // check_paths: a worktree that is not merged still gets its checklist.
    sh_git(&w("plain"), &["checkout", "-q", "-b", "fresh"]);
    commit(&w("plain"), "fresh.txt", "new\n");
    let r7 = scan(
        &Options {
            check_paths: vec![w("plain")],
            fetch_max_days: 30,
            ..opts.clone()
        },
        Some(&[]),
    );
    let x = by_path(&r7, &w("plain"));
    assert_eq!(x.verdict, Verdict::HasWork);
    assert!(!x.ready && x.blockers.contains(&"verdict") && x.blockers.contains(&"merged"));
    assert!(by_path(&r7, &w("squash")).verdict == Verdict::Ready);
    // The main checkout, detached at the default branch's tip, is merged and clean, but it
    // holds the repository's .git: never ready.
    sh_git(&main, &["checkout", "-q", "--detach", "origin/main"]);
    let r8 = scan(
        &Options {
            include_main: true,
            fetch_max_days: 30,
            ..opts.clone()
        },
        Some(&[]),
    );
    let m = by_path(&r8, &main);
    assert_eq!(m.kind, "main");
    assert_eq!(m.verdict, Verdict::Review, "{:?}", m.reasons);
    assert!(m.blockers.contains(&"verdict"), "{:?}", m.blockers);

    // A rebase paused on a clean tree keeps its state in the worktree's gitdir.
    let rb = main.join(".git/worktrees/squash/rebase-merge");
    std::fs::create_dir_all(&rb).unwrap();
    let r9 = scan(
        &Options {
            fetch_max_days: 30,
            ..opts.clone()
        },
        Some(&[]),
    );
    assert_eq!(blockers(&r9, &w("squash")), vec!["clean"]);
    assert!(by_path(&r9, &w("squash"))
        .checks
        .iter()
        .any(|c| c.id == "clean" && c.evidence.contains("rebase")));
    std::fs::remove_dir_all(&rb).unwrap();

    // A tracked file changed under assume-unchanged: status shows nothing.
    sh_git(
        &w("squash"),
        &["update-index", "--assume-unchanged", "squash.txt"],
    );
    std::fs::write(w("squash").join("squash.txt"), "local edit\n").unwrap();
    let r10 = scan(
        &Options {
            fetch_max_days: 30,
            ..opts.clone()
        },
        Some(&[]),
    );
    let sq = by_path(&r10, &w("squash"));
    assert_eq!(sq.tracked_changes, Some(0), "status cannot see it");
    assert!(sq.blockers.contains(&"clean"), "{:?}", sq.blockers);

    // Detached, with a stash whose own message names no commit: stash is unknown.
    sh_git(
        &w("squash"),
        &["update-index", "--no-assume-unchanged", "squash.txt"],
    );
    sh_git(&w("squash"), &["checkout", "-q", "--", "squash.txt"]);
    sh_git(&w("squash"), &["checkout", "-q", "--detach"]);
    std::fs::write(w("squash").join("squash.txt"), "set aside\n").unwrap();
    sh_git(&w("squash"), &["stash", "push", "-q", "-m", "keep this"]);
    let r11 = scan(
        &Options {
            fetch_max_days: 30,
            ..opts.clone()
        },
        Some(&[]),
    );
    let sq = by_path(&r11, &w("squash"));
    assert!(sq.detached);
    let st = sq.checks.iter().find(|c| c.id == "stash").unwrap();
    assert_eq!(st.status, Status::Unknown, "{st:?}");
    assert_eq!(sq.verdict, Verdict::Review);
    std::fs::remove_dir_all(&base).unwrap();
}
