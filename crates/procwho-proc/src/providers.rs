//! Opt-in, bounded providers: launchd label providers, and keep providers that name paths a
//! scheduler of the user's own uses. Commands run directly in a read-only sandbox.

use crate::config::{read_bounded, safe, LabelProvider};
use crate::model::Config;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

const MAX_BYTES: usize = 256 * 1024;
const TIMEOUT_SECONDS: u64 = 2;
const SANDBOX: &str = "(version 1)(allow default)(deny file-write*)(deny network*)";

/// The provider contract. Unknown row keys are discarded before caching.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ServiceLabel {
    pub label: String,
    pub name: String,
    #[serde(default)]
    pub purpose: String,
    #[serde(default, skip_deserializing)]
    pub provider: String,
}

fn parse(bytes: &[u8], provider: &str) -> Option<Vec<ServiceLabel>> {
    let mut rows: Vec<ServiceLabel> = serde_json::from_slice(bytes).ok()?;
    if rows.len() > 1024 {
        return None;
    }
    for row in &mut rows {
        row.label = safe(&row.label);
        row.name = safe(&row.name);
        row.purpose = safe(&row.purpose);
        row.provider = safe(provider);
    }
    rows.retain(|r| !r.label.is_empty() && !r.name.is_empty());
    Some(rows)
}

/// The keep-provider contract: a job or scheduler (`label`) and the absolute paths it uses.
/// `~/` is expanded. Unknown row keys are discarded.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct KeepPaths {
    pub label: String,
    pub paths: Vec<String>,
}

/// Most paths allowed per keep-provider row. A row with more makes the whole output invalid,
/// so no named path is silently dropped.
const MAX_PATHS: usize = 64;

fn parse_keep(bytes: &[u8], home: &str) -> Option<Vec<KeepPaths>> {
    let mut rows: Vec<KeepPaths> = serde_json::from_slice(bytes).ok()?;
    if rows.len() > 1024 {
        return None;
    }
    if rows.iter().any(|r| r.paths.len() > MAX_PATHS) {
        return None;
    }
    for row in &mut rows {
        row.label = safe(&row.label);
        let paths = std::mem::take(&mut row.paths);
        row.paths = paths
            .iter()
            .filter(|p| !p.contains('\0'))
            .map(|p| crate::config::expand_home(Path::new(p), Path::new(home)))
            .filter(|p| p.is_absolute())
            .map(|p| p.display().to_string())
            .collect();
    }
    rows.retain(|r| !r.label.is_empty() && !r.paths.is_empty());
    Some(rows)
}

#[cfg(test)]
fn cache_name(p: &LabelProvider) -> String {
    cache_file("label-provider", p)
}

// Stable FNV-1a fingerprint of the full configuration. No command arguments are stored in
// the filename or cache, and a changed command cannot reuse an old command's labels.
fn cache_file(prefix: &str, p: &LabelProvider) -> String {
    let encoded = serde_json::to_vec(p).unwrap_or_default();
    let hash = encoded.iter().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ *b as u64).wrapping_mul(0x100000001b3)
    });
    format!("{prefix}-{hash:016x}.json")
}

fn save<T: Serialize>(path: &Path, rows: &[T]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("missing state directory"))?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let tmp = path.with_extension(format!(
        "{}-{}.tmp",
        std::process::id(),
        crate::sys::now().to_bits()
    ));
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = (|| {
        let bytes = serde_json::to_vec(rows)?;
        if bytes.len() > MAX_BYTES {
            return Err(std::io::Error::other("cache exceeds size limit"));
        }
        f.write_all(&bytes)?;
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// How fresh a provider's rows are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Freshness {
    /// Just ran, or cached within its TTL.
    Current,
    /// The command failed; rows come from an older cache.
    Stale,
    /// The command failed and nothing is cached.
    Unavailable,
}

fn load_rows<T: Serialize + DeserializeOwned + Clone>(
    cfg: &Config,
    p: &LabelProvider,
    kind: &str,
    parse: impl Fn(&[u8]) -> Option<Vec<T>>,
) -> (Vec<T>, String, Freshness) {
    let cache = cfg.state.join(cache_file(&format!("{kind}-provider"), p));
    let age = std::fs::metadata(&cache)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .map(|d| d.as_secs());
    let cached = read_bounded(&cache, MAX_BYTES as u64)
        .ok()
        .and_then(|b| parse(&b));
    let prefix = format!("{kind} provider '{}'", safe(&p.name));
    if let (Some(age), Some(rows)) = (age, cached.as_ref()) {
        if age < p.ttl_seconds {
            return (
                rows.clone(),
                format!("{prefix}: cached {age}s old"),
                Freshness::Current,
            );
        }
    }
    let mut command = vec!["/usr/bin/sandbox-exec", "-p", SANDBOX];
    command.extend(p.command.iter().map(String::as_str));
    let fresh = crate::sys::run_bounded(&command, TIMEOUT_SECONDS, MAX_BYTES)
        .and_then(|s| parse(s.as_bytes()));
    match fresh {
        Some(rows) => {
            let note = if save(&cache, &rows).is_err() {
                "; cache not saved"
            } else {
                ""
            };
            (rows, format!("{prefix}: fresh{note}"), Freshness::Current)
        }
        None => match (cached, age) {
            (Some(rows), Some(age)) => (
                rows,
                format!("{prefix}: unavailable or invalid output; STALE cache {age}s old"),
                Freshness::Stale,
            ),
            _ => (
                vec![],
                format!(
                    "{prefix}: unavailable, timed out, oversized or invalid JSON; {kind}s unknown"
                ),
                Freshness::Unavailable,
            ),
        },
    }
}

fn load_one(cfg: &Config, p: &LabelProvider) -> (Vec<ServiceLabel>, String) {
    let (rows, note, _) = load_rows(cfg, p, "label", |b| parse(b, &p.name));
    (rows, note)
}

/// What one keep provider said.
#[derive(Debug, Clone)]
pub struct KeepResult {
    pub name: String,
    pub rows: Vec<KeepPaths>,
    /// The command ran (or its cache is within TTL). False for a stale cache or a failure:
    /// paths it would name are then unknown.
    pub complete: bool,
    pub note: String,
}

/// Run every configured keep provider (sequentially; each is bounded to 2 s and 256 KB).
pub fn collect_keep(cfg: &Config, providers: &[LabelProvider]) -> Vec<KeepResult> {
    providers
        .iter()
        .map(|p| {
            let (rows, note, f) = load_rows(cfg, p, "keep", |b| parse_keep(b, &cfg.home));
            KeepResult {
                name: safe(&p.name),
                rows,
                complete: f == Freshness::Current,
                note,
            }
        })
        .collect()
}

/// Run only configured providers, in parallel. First configured provider wins duplicate labels.
pub fn collect(
    cfg: &Config,
    providers: &[LabelProvider],
) -> (HashMap<String, ServiceLabel>, String) {
    if providers.is_empty() {
        return (HashMap::new(), "no label providers configured".into());
    }
    // A bounded worker pool prevents a large configuration from creating unbounded threads.
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results = std::sync::Mutex::new(vec![None; providers.len()]);
    std::thread::scope(|scope| {
        let next = &next;
        let results = &results;
        let workers: Vec<_> = (0..providers.len().min(4))
            .map(|_| {
                scope.spawn(move || loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(p) = providers.get(i) else { break };
                    results.lock().unwrap_or_else(|e| e.into_inner())[i] = Some(load_one(cfg, p));
                })
            })
            .collect();
        for w in workers {
            let _ = w.join();
        }
    });
    let results = results.into_inner().unwrap_or_else(|e| e.into_inner());
    let mut labels = HashMap::new();
    let mut notes = Vec::new();
    for result in results.into_iter().flatten() {
        notes.push(result.1);
        for row in result.0 {
            labels.entry(row.label.clone()).or_insert(row);
        }
    }
    (labels, notes.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untrusted_fields_are_redacted_filtered_and_allowlisted() {
        let rows = parse(br#"[{"label":"com.example.job","name":"Demo\u001b\n","purpose":"--api-\u0000key hunter2","unknown":"private"}]"#, "labels\n").unwrap();
        assert_eq!(rows[0].name, "Demo");
        assert!(!rows[0].purpose.contains("hunter2"));
        assert_eq!(rows[0].provider, "labels");
        assert!(!serde_json::to_string(&rows).unwrap().contains("private"));
        assert!(parse(b"{}", "labels").is_none());
    }

    #[test]
    fn caches_with_ttl_and_reports_stale_failure() {
        let dir = std::env::temp_dir().join(format!("procwho-provider-{}", std::process::id()));
        let cfg = Config {
            home: dir.display().to_string(),
            state: dir.clone(),
            registry: dir.join("none"),
        };
        let p = LabelProvider {
            name: "test".into(),
            command: vec![
                "/bin/echo".into(),
                r#"[{"label":"com.example.job","name":"Demo","purpose":"test"}]"#.into(),
            ],
            ttl_seconds: 600,
        };
        let (labels, note) = collect(&cfg, std::slice::from_ref(&p));
        assert_eq!(labels["com.example.job"].name, "Demo");
        assert!(note.contains("fresh"), "{note}");
        let (_, note) = collect(&cfg, std::slice::from_ref(&p));
        assert!(note.contains("cached"), "{note}");
        let bad = LabelProvider {
            command: vec!["/missing/procwho-provider".into()],
            ttl_seconds: 0,
            ..p
        };
        let cache = cfg.state.join(cache_name(&bad));
        save(
            &cache,
            &[ServiceLabel {
                label: "com.example.old".into(),
                name: "Old".into(),
                ..Default::default()
            }],
        )
        .unwrap();
        let (labels, note) = collect(&cfg, &[bad]);
        assert!(note.contains("STALE"), "{note}");
        assert_eq!(labels.len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn keep_providers_expand_home_drop_relative_paths_and_report_failure() {
        let rows = parse_keep(
            br#"[{"label":"nightly\u001b","paths":["~/w/x","rel/y","/abs/z"],"extra":1},{"label":"none","paths":["rel"]}]"#,
            "/Users/u",
        )
        .unwrap();
        assert_eq!(
            rows,
            vec![KeepPaths {
                label: "nightly".into(),
                paths: vec!["/Users/u/w/x".into(), "/abs/z".into()]
            }]
        );
        assert!(parse_keep(b"{}", "/").is_none());
        let paths: Vec<String> = (0..=MAX_PATHS).map(|i| format!("/w/{i}")).collect();
        let oversized = serde_json::json!([{"label": "big", "paths": paths}]).to_string();
        assert!(parse_keep(oversized.as_bytes(), "/").is_none());

        let dir = std::env::temp_dir().join(format!("procwho-keep-{}", std::process::id()));
        let cfg = Config {
            home: "/Users/u".into(),
            state: dir.clone(),
            registry: dir.join("none"),
        };
        let ok = LabelProvider {
            name: "jobs".into(),
            command: vec![
                "/bin/echo".into(),
                r#"[{"label":"backup","paths":["~/w/x"]}]"#.into(),
            ],
            ttl_seconds: 0,
        };
        let bad = LabelProvider {
            name: "broken".into(),
            command: vec!["/missing/procwho-keep".into()],
            ttl_seconds: 0,
        };
        let r = collect_keep(&cfg, &[ok, bad]);
        assert!(r[0].complete, "{}", r[0].note);
        assert_eq!(r[0].rows[0].paths, vec!["/Users/u/w/x".to_string()]);
        assert!(!r[1].complete && r[1].rows.is_empty(), "{}", r[1].note);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn empty_config_has_no_side_effects_and_changed_commands_have_distinct_cache_keys() {
        let cfg = Config {
            home: "/".into(),
            state: Path::new("/nonexistent/procwho-test-state").into(),
            registry: Path::new("/none").into(),
        };
        assert!(collect(&cfg, &[]).0.is_empty());
        assert!(!cfg.state.exists());
        let mut p = LabelProvider {
            name: "a".into(),
            command: vec!["/bin/echo".into()],
            ttl_seconds: 600,
        };
        let name = cache_name(&p);
        p.command.push("[]".into());
        assert_ne!(cache_name(&p), name);
    }
}
