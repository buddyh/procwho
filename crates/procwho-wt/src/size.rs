//! Disk usage of a directory tree, and the small on-disk size cache.
//!
//! The walk uses `lstat` only: symlinks are counted as the link itself and never followed,
//! other devices are not entered, and a hard-linked inode is counted once per walk.
//! Allocated size is `st_blocks * 512`. On APFS, cloned files share blocks, so the sum can be
//! larger than the space that removing the tree would actually free.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Directory names whose contents can be rebuilt (dependencies, build output, caches).
pub const REBUILDABLE: [&str; 19] = [
    "node_modules",
    "target",
    ".next",
    "dist",
    "build",
    ".venv",
    "venv",
    "__pycache__",
    ".turbo",
    ".cache",
    ".build",
    "DerivedData",
    ".parcel-cache",
    "coverage",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".tox",
    ".gradle",
];

/// Whether a directory with this name holds rebuildable content: a [`REBUILDABLE`] name, or a
/// Python `*.egg-info` build directory.
///
/// ```
/// use procwho_wt::size::is_rebuildable_name;
/// assert!(is_rebuildable_name("node_modules"));
/// assert!(is_rebuildable_name("mypkg.egg-info"));
/// assert!(!is_rebuildable_name("data"));
/// ```
pub fn is_rebuildable_name(name: &str) -> bool {
    REBUILDABLE.contains(&name) || name.ends_with(".egg-info")
}

/// Result of one walk.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirSize {
    pub bytes: u64,
    pub rebuildable_bytes: u64,
    /// Entries that could not be read (permission denied, vanished during the walk).
    #[serde(default)]
    pub unreadable: u64,
}

/// What the walk learns besides bytes, for the readiness checks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct TreeFacts {
    /// Newest modification time of a file outside rebuildable directories and the worktree's
    /// own `.git`, and that file relative to the root.
    pub newest_write_unix: Option<i64>,
    pub newest_write_path: Option<String>,
    /// Directories (relative) holding another git repository or worktree: a `.git` directory,
    /// a `.git` file that is not a submodule's, or a known worktree nested inside this one.
    pub nested_repos: Vec<String>,
    /// Submodule checkouts (relative). Their commits and changes are not checked, and in a
    /// linked worktree their git dir is removed with the worktree.
    #[serde(default)]
    pub submodules: Vec<String>,
    /// Entries on another filesystem (a mount inside the worktree), not walked.
    #[serde(default)]
    pub other_devices: u64,
    /// Entries that could not be read; the facts may then be incomplete.
    pub unreadable: u64,
    /// The entry budget ran out before the walk finished.
    pub truncated: bool,
}

/// Files that change when a folder is merely looked at.
const WRITE_NOISE: [&str; 1] = [".DS_Store"];
/// Most entries the pruned facts walk visits.
pub const FACTS_BUDGET: u64 = 500_000;

/// Whether a `.git` file points into another repository's `modules/` (a submodule).
fn is_submodule_pointer(git_file: &Path) -> bool {
    use std::io::Read;
    let mut buf = String::new();
    std::fs::File::open(git_file)
        .and_then(|f| f.take(4096).read_to_string(&mut buf))
        .is_ok()
        && buf
            .lines()
            .any(|l| l.starts_with("gitdir:") && l.contains("/modules/"))
}

/// Walk `root` iteratively. With `prune`, rebuildable directories are not entered (bytes are
/// then partial) and at most `budget` entries are visited.
fn walk(
    root: &Path,
    skip: &HashSet<PathBuf>,
    prune: bool,
    budget: u64,
) -> std::io::Result<(DirSize, TreeFacts)> {
    let meta = std::fs::symlink_metadata(root)?;
    let dev = meta.dev();
    let mut seen: HashSet<(u64, u64)> = HashSet::new();
    let mut out = DirSize {
        bytes: meta.blocks() * 512,
        ..Default::default()
    };
    let mut facts = TreeFacts::default();
    if !meta.is_dir() {
        return Ok((out, facts));
    }
    let rel = |p: &Path| {
        p.strip_prefix(root)
            .unwrap_or(p)
            .to_string_lossy()
            .into_owned()
    };
    let mut visited = 0u64;
    // (directory, inside a rebuildable directory, inside the worktree's own .git)
    let mut stack: Vec<(PathBuf, bool, bool)> = vec![(root.to_path_buf(), false, false)];
    while let Some((dir, rebuild, own_git)) = stack.pop() {
        let rd = match std::fs::read_dir(&dir) {
            Ok(r) => r,
            Err(_) => {
                out.unreadable += 1;
                continue;
            }
        };
        for ent in rd {
            visited += 1;
            if visited > budget {
                facts.truncated = true;
                facts.unreadable = out.unreadable;
                return Ok((out, facts));
            }
            let Ok(ent) = ent else {
                out.unreadable += 1;
                continue;
            };
            let path = ent.path();
            // DirEntry::metadata does not traverse symlinks on Unix (fstatat + NOFOLLOW).
            let Ok(m) = ent.metadata() else {
                out.unreadable += 1;
                continue;
            };
            if m.dev() != dev {
                facts.other_devices += 1;
                continue;
            }
            if m.nlink() > 1 && !m.is_dir() && !seen.insert((m.dev(), m.ino())) {
                continue;
            }
            let bytes = m.blocks() * 512;
            let is_dir = m.file_type().is_dir();
            let name = ent.file_name();
            let name = name.to_str().unwrap_or("");
            if is_dir && skip.contains(&path) {
                if !rebuild && !own_git {
                    facts.nested_repos.push(rel(&path));
                }
                continue;
            }
            let child_rebuild = rebuild || (is_dir && is_rebuildable_name(name));
            let child_git = own_git || (name == ".git" && dir == root);
            if !child_rebuild && !child_git && name == ".git" {
                if is_dir || !is_submodule_pointer(&path) {
                    facts.nested_repos.push(rel(&dir));
                } else {
                    facts.submodules.push(rel(&dir));
                }
            } else if !is_dir && !child_rebuild && !child_git && !WRITE_NOISE.contains(&name) {
                let t = m.mtime();
                if facts.newest_write_unix.is_none_or(|n| t > n) {
                    facts.newest_write_unix = Some(t);
                    facts.newest_write_path = Some(rel(&path));
                }
            }
            out.bytes += bytes;
            if child_rebuild {
                out.rebuildable_bytes += bytes;
            }
            if is_dir && !(prune && child_rebuild) && !(child_git && name == ".git" && prune) {
                stack.push((path, child_rebuild, child_git));
            }
        }
    }
    facts.unreadable = out.unreadable;
    facts.nested_repos.sort();
    facts.nested_repos.dedup();
    Ok((out, facts))
}

/// Walk `root` iteratively and sum allocated bytes. Directories whose path is in `skip`
/// (other worktrees nested inside this one) are not entered, so nothing is counted twice.
pub fn dir_size(root: &Path, skip: &HashSet<PathBuf>) -> std::io::Result<DirSize> {
    walk(root, skip, false, u64::MAX).map(|r| r.0)
}

/// [`dir_size`] plus the [`TreeFacts`] gathered on the same walk.
pub fn dir_size_and_facts(
    root: &Path,
    skip: &HashSet<PathBuf>,
) -> std::io::Result<(DirSize, TreeFacts)> {
    walk(root, skip, false, u64::MAX)
}

/// Only the [`TreeFacts`]: the same walk, but rebuildable directories and the worktree's own
/// `.git` are not entered, and at most [`FACTS_BUDGET`] entries are visited.
pub fn tree_facts(root: &Path, skip: &HashSet<PathBuf>) -> std::io::Result<TreeFacts> {
    walk(root, skip, true, FACTS_BUDGET).map(|r| r.1)
}

/// One cached size.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CacheEntry {
    #[serde(flatten)]
    pub size: DirSize,
    /// Unix seconds when the walk finished.
    pub scanned_at: i64,
}

/// `<state>/worktree-sizes.json`, keyed by worktree path.
#[derive(Debug, Default)]
pub struct SizeCache {
    pub path: PathBuf,
    pub entries: BTreeMap<String, CacheEntry>,
    pub dirty: bool,
}

/// Entries older than this are dropped when the cache is written, to keep the file small.
const CACHE_KEEP_SECS: i64 = 7 * 86400;

impl SizeCache {
    /// Load the cache; a missing or unreadable file gives an empty cache.
    pub fn load(state_dir: &Path) -> SizeCache {
        let path = state_dir.join("worktree-sizes.json");
        let entries = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        SizeCache {
            path,
            entries,
            dirty: false,
        }
    }

    /// A cached entry younger than `ttl_secs`, with its age in seconds.
    pub fn fresh(&self, key: &str, now: i64, ttl_secs: i64) -> Option<(DirSize, i64)> {
        let e = self.entries.get(key)?;
        let age = now - e.scanned_at;
        (0..ttl_secs).contains(&age).then_some((e.size, age))
    }

    pub fn put(&mut self, key: String, size: DirSize, now: i64) {
        self.entries.insert(
            key,
            CacheEntry {
                size,
                scanned_at: now,
            },
        );
        self.dirty = true;
    }

    /// Write atomically (temp file + rename) if anything changed. This is the only file
    /// procwho-wt ever writes.
    pub fn save(&mut self, now: i64) -> std::io::Result<()> {
        if !self.dirty {
            return Ok(());
        }
        self.entries
            .retain(|_, e| now - e.scanned_at < CACHE_KEEP_SECS);
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        let body = serde_json::to_vec(&self.entries).map_err(std::io::Error::other)?;
        std::fs::write(&tmp, body)?;
        std::fs::rename(&tmp, &self.path)?;
        self.dirty = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("procwho-wt-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn blocks(p: &Path) -> u64 {
        std::fs::symlink_metadata(p).unwrap().blocks() * 512
    }

    #[test]
    fn walk_counts_hard_link_once_and_does_not_follow_symlinks() {
        let d = tmpdir("size");
        let big = d.join("big.bin");
        std::fs::File::create(&big)
            .unwrap()
            .write_all(&vec![7u8; 256 * 1024])
            .unwrap();
        std::fs::hard_link(&big, d.join("big-link.bin")).unwrap();
        // A symlink to a large directory outside the tree must count only as the link.
        let outside = tmpdir("size-outside");
        std::fs::File::create(outside.join("o.bin"))
            .unwrap()
            .write_all(&vec![1u8; 512 * 1024])
            .unwrap();
        std::os::unix::fs::symlink(&outside, d.join("ext")).unwrap();
        let nm = d.join("node_modules").join("pkg");
        std::fs::create_dir_all(&nm).unwrap();
        std::fs::File::create(nm.join("i.js"))
            .unwrap()
            .write_all(&vec![2u8; 64 * 1024])
            .unwrap();

        let s = dir_size(&d, &HashSet::new()).unwrap();
        let expect = blocks(&d)
            + blocks(&big)
            + blocks(&d.join("ext"))
            + blocks(&d.join("node_modules"))
            + blocks(&nm)
            + blocks(&nm.join("i.js"));
        assert_eq!(s.bytes, expect);
        assert_eq!(
            s.rebuildable_bytes,
            blocks(&d.join("node_modules")) + blocks(&nm) + blocks(&nm.join("i.js"))
        );
        assert!(s.bytes < 512 * 1024, "symlink target must not be counted");

        // A skipped nested directory is not counted.
        let mut skip = HashSet::new();
        skip.insert(d.join("node_modules"));
        let s2 = dir_size(&d, &skip).unwrap();
        assert_eq!(s2.rebuildable_bytes, 0);

        std::fs::remove_dir_all(&d).unwrap();
        std::fs::remove_dir_all(&outside).unwrap();
    }

    #[test]
    fn facts_find_newest_write_and_nested_repos() {
        let d = tmpdir("facts");
        let set = |p: &Path, t: i64| {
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
            assert_eq!(unsafe { libc::utimes(c.as_ptr(), tv.as_ptr()) }, 0);
        };
        std::fs::write(d.join(".git"), "gitdir: /x/.git/worktrees/w\n").unwrap();
        std::fs::write(d.join("a.txt"), "a").unwrap();
        set(&d.join("a.txt"), 1_000);
        std::fs::create_dir_all(d.join("logs")).unwrap();
        std::fs::write(d.join("logs/run.log"), "l").unwrap();
        set(&d.join("logs/run.log"), 2_000);
        // Newer, but not counted: rebuildable output, Finder noise, the worktree's own .git.
        std::fs::create_dir_all(d.join("target/debug")).unwrap();
        std::fs::write(d.join("target/debug/x"), "x").unwrap();
        std::fs::write(d.join(".DS_Store"), "x").unwrap();
        std::fs::write(d.join("a.txt.keep"), "x").unwrap();
        set(&d.join("a.txt.keep"), 1_500);
        // A nested clone, a nested worktree pointer, and a submodule (not counted).
        std::fs::create_dir_all(d.join("vendor/lib/.git")).unwrap();
        std::fs::create_dir_all(d.join("tools/wt")).unwrap();
        std::fs::write(d.join("tools/wt/.git"), "gitdir: /y/.git/worktrees/wt\n").unwrap();
        std::fs::create_dir_all(d.join("sub")).unwrap();
        std::fs::write(d.join("sub/.git"), "gitdir: ../.git/modules/sub\n").unwrap();
        for f in [
            "vendor/lib/.git",
            "tools/wt/.git",
            "sub/.git",
            ".git",
            "target/debug/x",
        ] {
            set(&d.join(f), 500);
        }
        let mut skip = HashSet::new();
        skip.insert(d.join("other"));
        std::fs::create_dir_all(d.join("other")).unwrap();

        for f in [
            tree_facts(&d, &skip).unwrap(),
            dir_size_and_facts(&d, &skip).unwrap().1,
        ] {
            assert_eq!(f.newest_write_path.as_deref(), Some("logs/run.log"));
            assert_eq!(f.newest_write_unix, Some(2_000));
            assert_eq!(f.nested_repos, vec!["other", "tools/wt", "vendor/lib"]);
            assert_eq!(f.submodules, vec!["sub"]);
            assert_eq!(f.other_devices, 0);
            assert!(!f.truncated);
        }
        assert!(walk(&d, &skip, true, 3).unwrap().1.truncated);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn cache_roundtrip_and_ttl() {
        let d = tmpdir("cache");
        let mut c = SizeCache::load(&d);
        c.put(
            "/w/a".into(),
            DirSize {
                bytes: 10,
                rebuildable_bytes: 4,
                unreadable: 0,
            },
            1000,
        );
        c.save(1000).unwrap();
        let c = SizeCache::load(&d);
        assert_eq!(c.fresh("/w/a", 1100, 1800).unwrap().0.bytes, 10);
        assert_eq!(c.fresh("/w/a", 1100, 1800).unwrap().1, 100);
        assert!(c.fresh("/w/a", 5000, 1800).is_none());
        assert!(c.fresh("/w/b", 1100, 1800).is_none());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
