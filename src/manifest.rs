//! Files netc owns: `netc.json`, `netc.lock.json`, `.netc/state.json` and the
//! device-wide `global.json`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::config::Context;
use crate::util;

pub const MANIFEST_FILE: &str = "netc.json";
pub const LOCK_FILE: &str = "netc.lock.json";
const STATE_DIR: &str = ".netc";

fn default_version() -> String {
    "0.0.0".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_version")]
    pub version: String,
    #[serde(default)]
    pub private: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub dependencies: BTreeMap<String, String>,
    #[serde(default, rename = "devDependencies")]
    pub dev_dependencies: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub scripts: BTreeMap<String, String>,
    /// Keeps unknown fields the user added instead of dropping them on save.
    #[serde(flatten, default)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl Manifest {
    pub fn save(&self, dir: &Path) -> Result<()> {
        util::write_json(&manifest_path(dir), self)
    }

    pub fn dependency_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .dependencies
            .keys()
            .chain(self.dev_dependencies.keys())
            .cloned()
            .collect();
        names.sort();
        names.dedup();
        names
    }
}

pub fn manifest_path(dir: &Path) -> PathBuf {
    dir.join(MANIFEST_FILE)
}

/// The nearest directory at or above `dir` that holds a `netc.json`, or `dir` itself when
/// there is none, so a caller can report the absence rather than guess at a parent.
pub fn project_root(dir: &Path) -> PathBuf {
    let mut current = dir.to_path_buf();
    loop {
        if current.join(MANIFEST_FILE).is_file() {
            return current;
        }
        if !current.pop() {
            return dir.to_path_buf();
        }
    }
}

pub fn lock_path(dir: &Path) -> PathBuf {
    dir.join(LOCK_FILE)
}

pub fn state_path(dir: &Path) -> PathBuf {
    dir.join(STATE_DIR).join("state.json")
}

pub fn load(dir: &Path) -> Result<Option<Manifest>> {
    util::read_json_opt(&manifest_path(dir))
}

/// Loads the manifest, creating a minimal one when the project has none yet.
pub fn ensure(dir: &Path) -> Result<Manifest> {
    if let Some(manifest) = load(dir)? {
        return Ok(manifest);
    }
    let fallback: String = dir
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("netc-project")
        .to_lowercase()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let manifest = Manifest {
        name: fallback.trim_matches('-').to_string(),
        version: default_version(),
        private: true,
        description: None,
        dependencies: BTreeMap::new(),
        dev_dependencies: BTreeMap::new(),
        scripts: BTreeMap::new(),
        extra: BTreeMap::new(),
    };
    manifest.save(dir)?;
    Ok(manifest)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Lockfile {
    #[serde(rename = "lockfileVersion")]
    pub lockfile_version: u32,
    #[serde(rename = "storeVersion")]
    pub store_version: String,
    #[serde(default)]
    pub importers: BTreeMap<String, Importer>,
    #[serde(default)]
    pub packages: BTreeMap<String, LockPackage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Importer {
    #[serde(default)]
    pub dependencies: BTreeMap<String, String>,
    #[serde(default, rename = "devDependencies")]
    pub dev_dependencies: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockPackage {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub integrity: Option<String>,
    #[serde(default)]
    pub resolved: Option<String>,
    #[serde(default)]
    pub bin: BTreeMap<String, String>,
    #[serde(default)]
    pub dependencies: BTreeMap<String, String>,
}

pub fn load_lock(dir: &Path) -> Result<Option<Lockfile>> {
    util::read_json_opt(&lock_path(dir))
}

pub fn save_lock(dir: &Path, lock: &Lockfile) -> Result<()> {
    util::write_json(&lock_path(dir), lock)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkRecord {
    pub version: String,
    pub target: String,
    pub mode: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProjectState {
    #[serde(default)]
    pub links: BTreeMap<String, LinkRecord>,
    #[serde(default)]
    pub bins: BTreeMap<String, String>,
}

pub fn load_state(dir: &Path) -> Result<ProjectState> {
    Ok(util::read_json_opt(&state_path(dir))?.unwrap_or_default())
}

pub fn save_state(dir: &Path, state: &ProjectState) -> Result<()> {
    util::write_json(&state_path(dir), state)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlobalTool {
    pub version: String,
    #[serde(default)]
    pub bins: Vec<String>,
    #[serde(default)]
    pub installed_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct GlobalState {
    #[serde(default)]
    pub tools: BTreeMap<String, GlobalTool>,
}

pub fn load_global(context: &Context) -> Result<GlobalState> {
    Ok(util::read_json_opt(&context.global_file())?.unwrap_or_default())
}

pub fn save_global(context: &Context, state: &GlobalState) -> Result<()> {
    util::write_json(&context.global_file(), state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn sample_lock() -> Lockfile {
        let mut packages = BTreeMap::new();
        let mut deps = BTreeMap::new();
        deps.insert("is-number".to_string(), "7.0.0".to_string());
        packages.insert(
            "is-odd@3.0.1".to_string(),
            LockPackage {
                name: "is-odd".to_string(),
                version: "3.0.1".to_string(),
                integrity: Some("sha512-abc==".to_string()),
                resolved: Some("https://registry.npmjs.org/is-odd/-/is-odd-3.0.1.tgz".to_string()),
                bin: BTreeMap::new(),
                dependencies: deps,
            },
        );
        let mut importer_deps = BTreeMap::new();
        importer_deps.insert("is-odd".to_string(), "3.0.1".to_string());
        Lockfile {
            lockfile_version: 1,
            store_version: "v1".to_string(),
            importers: BTreeMap::from([(
                ".".to_string(),
                Importer {
                    dependencies: importer_deps,
                    dev_dependencies: BTreeMap::new(),
                },
            )]),
            packages,
        }
    }

    #[test]
    fn lockfile_serde_round_trip() {
        let lock = sample_lock();
        let json = serde_json::to_string_pretty(&lock).unwrap();
        let back: Lockfile = serde_json::from_str(&json).unwrap();
        assert_eq!(lock, back);
    }

    #[test]
    fn lockfile_file_round_trip() {
        let dir = std::env::temp_dir().join("netc-lock-roundtrip");
        let _ = std::fs::create_dir_all(&dir);
        let lock = sample_lock();
        save_lock(&dir, &lock).unwrap();
        let loaded = load_lock(&dir).unwrap().unwrap();
        assert_eq!(lock, loaded);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lockfile_unknown_fields_tolerated() {
        // Ensure forward-compat: extra top-level keys shouldn't break parsing of
        // the fields we care about.
        let json = r#"{
            "lockfileVersion": 1,
            "storeVersion": "v1",
            "importers": {".": {"dependencies": {"foo": "1.0.0"}}},
            "packages": {},
            "futureField": 42
        }"#;
        let lock: Lockfile = serde_json::from_str(json).unwrap();
        assert_eq!(lock.lockfile_version, 1);
        assert_eq!(
            lock.importers.get(".").unwrap().dependencies.get("foo"),
            Some(&"1.0.0".to_string())
        );
    }

    #[test]
    fn manifest_round_trip_preserves_extra() {
        let json = r#"{"name":"x","version":"1.0.0","foo": 7, "scripts": {"test": "echo hi"}}"#;
        let m: Manifest = serde_json::from_str(json).unwrap();
        assert_eq!(m.extra.get("foo"), Some(&serde_json::json!(7)));
        assert_eq!(m.scripts.get("test"), Some(&"echo hi".to_string()));
        let out = serde_json::to_string(&m).unwrap();
        let m2: Manifest = serde_json::from_str(&out).unwrap();
        assert_eq!(m, m2);
    }
}
