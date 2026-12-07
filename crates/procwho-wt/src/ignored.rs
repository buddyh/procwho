//! Gitignored files that git cannot rebuild: `.env*`, `state/`, `data/`, `*.db`, logs, run
//! output and the like. Removing a worktree deletes them with it, so they are reported as a
//! warning next to the verdict (never as a verdict of their own).
//!
//! Ignored paths come from `git ls-files --others --ignored --exclude-standard --directory`
//! (a fully ignored directory is one entry). An entry counts unless it is, or is inside, a
//! rebuildable directory ([`crate::size::is_rebuildable_name`]); rebuildable directories nested
//! inside a counted entry are subtracted from its bytes.

use crate::size;
use serde::Serialize;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Entries kept per worktree, largest first.
pub const TOP: usize = 5;

/// Files that are ignored everywhere and carry nothing worth keeping.
const NOISE: [&str; 1] = [".DS_Store"];

/// One ignored path (relative to the worktree) and its non-rebuildable bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IgnoredEntry {
    pub path: String,
    pub bytes: u64,
}

/// Ignored, non-rebuildable data in one worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IgnoredData {
    /// Sum over all entries.
    pub bytes: u64,
    /// Number of ignored entries counted (a directory is one).
    pub count: usize,
    /// The largest [`TOP`] entries.
    pub top: Vec<IgnoredEntry>,
}

/// Whether a relative path is, or is inside, a rebuildable directory.
///
/// ```
/// use procwho_wt::ignored::is_rebuildable_path;
/// assert!(is_rebuildable_path("node_modules/"));
/// assert!(is_rebuildable_path("web/.next/cache"));
/// assert!(is_rebuildable_path(".pytest_cache/v/"));
/// assert!(!is_rebuildable_path("data/targets.csv"));
/// ```
pub fn is_rebuildable_path(rel: &str) -> bool {
    rel.split('/').any(size::is_rebuildable_name)
}

/// Paths from `git ls-files -z ...` output.
pub fn parse_ls_files_z(out: &str) -> Vec<&str> {
    out.split('\0').filter(|s| !s.is_empty()).collect()
}

/// Rebuildable folders that are package installs, not build output: they ship their own
/// fixture databases and can hold millions of files, so they are not searched for data.
const PACKAGE_DIRS: [&str; 6] = [
    "node_modules",
    ".venv",
    "venv",
    ".tox",
    "__pycache__",
    ".gradle",
];
/// Most entries searched for data files inside rebuildable folders, per worktree.
pub const DATA_SCAN_BUDGET: u64 = 200_000;

/// Names that hold data or secrets even inside a build-output folder.
///
/// ```
/// use procwho_wt::ignored::is_data_name;
/// assert!(is_data_name(".env") && is_data_name(".env.production"));
/// assert!(is_data_name("operator.sqlite") && is_data_name("app.db"));
/// assert!(!is_data_name(".env.example") && !is_data_name("main.rs"));
/// ```
pub fn is_data_name(name: &str) -> bool {
    let env = name == ".env"
        || (name.starts_with(".env.")
            && ![".example", ".sample", ".template", ".dist"]
                .iter()
                .any(|s| name.ends_with(s)));
    let lower = name.to_ascii_lowercase();
    env || [".db", ".sqlite", ".sqlite3", ".db3"]
        .iter()
        .any(|x| lower.ends_with(x))
}

/// Whether an ignored entry is rebuildable: one of its folders is a rebuildable folder, or it
/// is one itself. A *file* named `build` or `target` is not.
fn rebuildable_entry(root: &Path, rel: &str) -> bool {
    let name = rel.trim_end_matches('/');
    let mut parts: Vec<&str> = name.split('/').collect();
    let last = parts.pop().unwrap_or("");
    parts.into_iter().any(size::is_rebuildable_name)
        || (size::is_rebuildable_name(last) && (rel.ends_with('/') || root.join(name).is_dir()))
}

/// Data files and other git repositories inside a rebuildable folder (not a package install),
/// up to `budget` entries. A repository is listed by its `.git` and counted with its size; it
/// is not searched further. False when the budget ran out or an entry could not be read.
fn data_in(dir: &Path, root: &Path, budget: &mut u64, found: &mut Vec<IgnoredEntry>) -> bool {
    use std::os::unix::fs::MetadataExt;
    let rel = |p: &Path| p.strip_prefix(root).unwrap_or(p).display().to_string();
    let mut complete = true;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            return false;
        };
        let entries: Vec<_> = rd.collect();
        if entries
            .iter()
            .any(|e| e.as_ref().is_ok_and(|e| e.file_name() == ".git"))
        {
            let bytes = size::dir_size(&d, &HashSet::new())
                .map(|s| s.bytes)
                .unwrap_or(0);
            found.push(IgnoredEntry {
                path: rel(&d.join(".git")),
                bytes,
            });
            continue;
        }
        for e in entries {
            if *budget == 0 {
                return false;
            }
            *budget -= 1;
            let Ok(e) = e else {
                complete = false;
                continue;
            };
            let name = e.file_name();
            let name = name.to_str().unwrap_or("");
            let Ok(m) = e.metadata() else {
                complete = false;
                continue;
            };
            if m.is_dir() {
                if !PACKAGE_DIRS.contains(&name) {
                    stack.push(e.path());
                }
            } else if is_data_name(name) {
                found.push(IgnoredEntry {
                    path: rel(&e.path()),
                    bytes: m.blocks() * 512,
                });
            }
        }
    }
    complete
}

/// Size the ignored, non-rebuildable entries under `root`, and find data files (`.env*`,
/// `*.db`, `*.sqlite`) and other git repositories inside rebuildable build-output folders.
/// `None` when there are none. The flag is false when that search ran out of budget or hit
/// an unreadable folder or entry.
/// Paths in `skip` (other worktrees nested inside this one) are not counted.
pub fn classify(
    root: &Path,
    paths: &[&str],
    skip: &HashSet<PathBuf>,
) -> (Option<IgnoredData>, bool) {
    let mut entries: Vec<IgnoredEntry> = Vec::new();
    let mut budget = DATA_SCAN_BUDGET;
    let mut complete = true;
    for rel in paths {
        let name = rel.trim_end_matches('/');
        if name.is_empty() || NOISE.contains(&name.rsplit('/').next().unwrap_or(name)) {
            continue;
        }
        if rebuildable_entry(root, rel) {
            let full = root.join(name);
            let package = name.split('/').any(|c| PACKAGE_DIRS.contains(&c));
            if package || skip.contains(&full) {
                continue;
            }
            // git lists single files inside a folder that also holds tracked files.
            match std::fs::symlink_metadata(&full) {
                Ok(m) if m.is_dir() => {
                    complete &= data_in(&full, root, &mut budget, &mut entries);
                }
                Ok(m) if m.is_file() && is_data_name(name.rsplit('/').next().unwrap_or(name)) => {
                    use std::os::unix::fs::MetadataExt;
                    entries.push(IgnoredEntry {
                        path: name.to_string(),
                        bytes: m.blocks() * 512,
                    });
                }
                _ => {}
            }
            continue;
        }
        let full = root.join(name);
        if skip.contains(&full) {
            continue;
        }
        let bytes = size::dir_size(&full, skip)
            .map(|s| s.bytes.saturating_sub(s.rebuildable_bytes))
            .unwrap_or(0);
        entries.push(IgnoredEntry {
            path: rel.to_string(),
            bytes,
        });
    }
    if entries.is_empty() {
        return (None, complete);
    }
    entries.sort_by(|a, b| b.bytes.cmp(&a.bytes).then(a.path.cmp(&b.path)));
    (
        Some(IgnoredData {
            bytes: entries.iter().map(|e| e.bytes).sum(),
            count: entries.len(),
            top: entries.into_iter().take(TOP).collect(),
        }),
        complete,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_ignored_data_but_not_rebuildable_dirs() {
        let d = std::env::temp_dir().join(format!("procwho-wt-ign-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for sub in [
            "data",
            "node_modules/pkg",
            "state/node_modules",
            "logs",
            "nested",
        ] {
            std::fs::create_dir_all(d.join(sub)).unwrap();
        }
        std::fs::write(d.join(".env.local"), "TOKEN=x\n").unwrap();
        std::fs::write(d.join("data/big.sqlite"), vec![1u8; 300 * 1024]).unwrap();
        std::fs::write(d.join("node_modules/pkg/i.js"), vec![2u8; 200 * 1024]).unwrap();
        std::fs::write(d.join("state/node_modules/x.js"), vec![3u8; 100 * 1024]).unwrap();
        std::fs::write(d.join("state/s.json"), "{}").unwrap();
        std::fs::write(d.join("logs/run.log"), vec![4u8; 50 * 1024]).unwrap();
        std::fs::write(d.join(".DS_Store"), "x").unwrap();
        let out = ".env.local\0data/\0node_modules/\0state/\0logs/\0.DS_Store\0nested/\0";
        let paths = parse_ls_files_z(out);
        assert_eq!(paths.len(), 7);
        let mut skip = HashSet::new();
        skip.insert(d.join("nested"));
        let got = classify(&d, &paths, &skip).0.unwrap();
        let names: Vec<&str> = got.top.iter().map(|e| e.path.as_str()).collect();
        // Largest first; node_modules, .DS_Store and the nested worktree are not counted.
        assert_eq!(names[0], "data/");
        assert_eq!(got.count, 4, "{got:?}");
        assert!(!names.contains(&"node_modules/") && !names.contains(&".DS_Store"));
        assert!(!names.contains(&"nested/"));
        assert!(got.bytes >= 350 * 1024, "{got:?}");
        // state/ counts, minus its node_modules.
        let state = got.top.iter().find(|e| e.path == "state/").unwrap();
        assert!(state.bytes < 100 * 1024, "{state:?}");
        assert_eq!(got.bytes, got.top.iter().map(|e| e.bytes).sum::<u64>());

        assert!(classify(&d, &["node_modules/", ".DS_Store"], &skip)
            .0
            .is_none());

        // Data inside a build-output folder counts; inside node_modules it is not searched; a
        // file named like a rebuildable folder is not one.
        std::fs::create_dir_all(d.join("target/run")).unwrap();
        std::fs::write(d.join("target/run/operator.sqlite"), "x").unwrap();
        std::fs::write(d.join("target/run/out.o"), "x").unwrap();
        std::fs::write(d.join("node_modules/pkg/fixture.db"), "x").unwrap();
        std::fs::write(d.join("build"), "a file").unwrap();
        let (got, complete) = classify(&d, &["target/", "node_modules/", "build"], &skip);
        let got = got.unwrap();
        let names: Vec<&str> = got.top.iter().map(|e| e.path.as_str()).collect();
        assert!(complete);
        assert!(names.contains(&"target/run/operator.sqlite"), "{names:?}");
        assert!(names.contains(&"build"), "{names:?}");
        assert_eq!(got.count, 2, "{names:?}");

        // Another git repository inside a build folder counts, by its .git.
        std::fs::create_dir_all(d.join("target/tool/.git")).unwrap();
        std::fs::write(d.join("target/tool/main.c"), "x").unwrap();
        let (got, complete) = classify(&d, &["target/"], &skip);
        let names: Vec<String> = got.unwrap().top.into_iter().map(|e| e.path).collect();
        assert!(complete);
        assert!(names.contains(&"target/tool/.git".to_string()), "{names:?}");
        std::fs::remove_dir_all(d.join("target/tool")).unwrap();

        // A build folder that also holds tracked files is listed file by file.
        std::fs::create_dir_all(d.join("dist")).unwrap();
        std::fs::write(d.join("dist/keep.sqlite"), "x").unwrap();
        std::fs::write(d.join("dist/app.js"), "x").unwrap();
        let (got, complete) = classify(&d, &["dist/keep.sqlite", "dist/app.js"], &skip);
        let names: Vec<String> = got.unwrap().top.into_iter().map(|e| e.path).collect();
        assert!(complete);
        assert_eq!(names, vec!["dist/keep.sqlite".to_string()]);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
