//! Where the device store lives and how a run is configured.

use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};

use crate::manifest::MANIFEST_FILE;
use crate::store::InstalledPackage;
use crate::util;

pub const STORE_VERSION: &str = "v1";
pub const META_TTL_SECS: u64 = 600;

/// Counters reported at the end of an install.
#[derive(Default)]
pub struct Stats {
    pub downloads: Cell<usize>,
    pub bytes: Cell<u64>,
    pub reused: Cell<usize>,
    pub linked: Cell<usize>,
    pub copied: Cell<usize>,
}

impl Stats {
    pub fn downloads(&self) -> usize {
        self.downloads.get()
    }
    pub fn bytes(&self) -> u64 {
        self.bytes.get()
    }
    pub fn reused(&self) -> usize {
        self.reused.get()
    }
    pub fn linked(&self) -> usize {
        self.linked.get()
    }
    pub fn copied(&self) -> usize {
        self.copied.get()
    }
}

/// Everything a netc operation needs: store paths plus runtime switches.
pub struct Context {
    pub home: PathBuf,
    pub store_root: PathBuf,
    pub packages_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub index_dir: PathBuf,
    pub meta_dir: PathBuf,
    pub tmp_dir: PathBuf,
    pub bin_dir: PathBuf,
    pub registry: String,
    pub offline: bool,
    pub force: bool,
    /// Skip `preinstall`/`install`/`postinstall` scripts (`--ignore-scripts`).
    pub ignore_scripts: bool,
    pub stats: Stats,
}

impl Context {
    pub fn load(
        home: Option<PathBuf>,
        registry: Option<String>,
        offline: bool,
        force: bool,
    ) -> Result<Self> {
        let home = match home {
            Some(path) => path,
            None => default_home(),
        };
        let store_root = home.join("store").join(STORE_VERSION);
        let context = Self {
            packages_dir: store_root.join("packages"),
            cache_dir: store_root.join("cache"),
            index_dir: store_root.join("index"),
            meta_dir: store_root.join("meta"),
            tmp_dir: store_root.join("tmp"),
            bin_dir: home.join("bin"),
            registry: registry
                .or_else(|| std::env::var("NETC_REGISTRY").ok())
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| "https://registry.npmjs.org".to_string()),
            offline: offline || std::env::var_os("NETC_OFFLINE").is_some(),
            ignore_scripts: true,
            force,
            stats: Stats::default(),
            store_root,
            home,
        };

        for dir in [
            &context.packages_dir,
            &context.cache_dir,
            &context.index_dir,
            &context.meta_dir,
            &context.tmp_dir,
            &context.bin_dir,
        ] {
            fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }

        let identity = context.home.join("netc-home.json");
        if !identity.exists() {
            let device = std::env::var("COMPUTERNAME")
                .or_else(|_| std::env::var("HOSTNAME"))
                .unwrap_or_else(|_| "unknown".to_string());
            util::write_json(
                &identity,
                &serde_json::json!({
                    "schema": 1,
                    "storeVersion": STORE_VERSION,
                    "device": device,
                    "createdAt": util::now_secs_string(),
                }),
            )?;
        }

        Ok(context)
    }

    pub fn global_file(&self) -> PathBuf {
        self.home.join("global.json")
    }

    /// Turns script execution off for this run (the CLI's `--ignore-scripts`).
    pub fn with_ignore_scripts(mut self, ignore: bool) -> Self {
        if ignore {
            self.ignore_scripts = true;
        }
        self
    }
}

fn default_home() -> PathBuf {
    if let Ok(value) = std::env::var("NETC_HOME") {
        if !value.trim().is_empty() {
            return PathBuf::from(value);
        }
    }

    #[cfg(windows)]
    {
        if let Ok(value) = std::env::var("LOCALAPPDATA") {
            if !value.trim().is_empty() {
                return PathBuf::from(value).join("netc");
            }
        }
        if let Ok(value) = std::env::var("APPDATA") {
            if !value.trim().is_empty() {
                return PathBuf::from(value).join("netc");
            }
        }
    }

    #[cfg(not(windows))]
    {
        if let Ok(value) = std::env::var("XDG_DATA_HOME") {
            if !value.trim().is_empty() {
                return PathBuf::from(value).join("netc");
            }
        }
    }

    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(".netc")
}

/// Walks up from `start` looking for the closest `netc.json`.
pub fn find_project_root(start: &Path) -> Option<PathBuf> {
    let mut dir = if start.is_absolute() {
        start.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(start)
    };
    loop {
        if dir.join(MANIFEST_FILE).is_file() {
            return Some(dir);
        }
        if !dir.pop() {
            return None;
        }
    }
}

/// Path to the per-device approvals file.
fn approved_path(context: &Context) -> PathBuf {
    context.home.join("approved.json")
}

/// Load the approvals map from disk.
pub fn load_approvals(context: &Context) -> BTreeMap<String, ApprovalEntry> {
    if let Ok(data) = std::fs::read_to_string(&approved_path(context)) {
        match serde_json::from_str::<BTreeMap<String, ApprovalEntry>>(&data) {
            Ok(map) => map,
            Err(_) => BTreeMap::new(),
        }
    } else {
        BTreeMap::new()
    }
}

/// Save the approvals map to disk.
pub fn save_approvals(
    context: &Context,
    approvals: &BTreeMap<String, ApprovalEntry>,
) -> Result<()> {
    let data = serde_json::to_string_pretty(approvals)?;
    std::fs::write(&approved_path(context), data)?;
    Ok(())
}

/// Path to the per-device project registry file.
fn registry_path(context: &Context) -> PathBuf {
    context.home.join("registry.json")
}

/// Load the project registry from disk.
pub fn load_registry(context: &Context) -> Result<BTreeMap<String, RegistryEntry>> {
    if let Ok(data) = std::fs::read_to_string(&registry_path(context)) {
        match serde_json::from_str::<BTreeMap<String, RegistryEntry>>(&data) {
            Ok(map) => Ok(map),
            Err(_) => Ok(BTreeMap::new()),
        }
    } else {
        Ok(BTreeMap::new())
    }
}

/// Save the project registry to disk.
pub fn save_registry(context: &Context, registry: &BTreeMap<String, RegistryEntry>) -> Result<()> {
    let data = serde_json::to_string_pretty(registry)?;
    std::fs::write(&registry_path(context), data)?;
    Ok(())
}

/// Record a newly installed project in the registry.
pub fn record_installation(
    context: &Context,
    installed: &InstalledPackage,
    dependencies: &BTreeMap<String, String>,
) -> Result<()> {
    let mut registry = load_registry(context)?;

    // Use the resolved package directory as the project root
    let project_root = installed.dir.clone().to_string_lossy().to_string();
    let name_version = format!("{}/{}", installed.name, installed.version);

    // Canonicalize the path (resolve symlinks, make absolute)
    let project_root = if std::path::Path::new(&project_root).is_absolute() {
        project_root.to_string()
    } else {
        let resolved = context.store_root.join(project_root);
        resolved.canonicalize()?.to_string_lossy().to_string()
    };

    let entry = RegistryEntry {
        project_root,
        name_version: name_version.clone(),
        dependencies: dependencies.clone(),
        added_at: util::now_secs_i64(),
    };

    // If a previous entry exists for this name@version, replace it
    registry.insert(name_version, entry);

    save_registry(context, &registry)?;
    Ok(())
}

/// An entry in the per-device project registry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegistryEntry {
    /// The project root path (resolved absolute path as string).
    pub project_root: String,
    /// The package name@version that was installed.
    pub name_version: String,
    /// List of dependency name@version that this project depends on.
    pub dependencies: BTreeMap<String, String>,
    /// When the project was added (epoch seconds).
    pub added_at: i64,
}

/// An approval entry for a package name@version.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalEntry {
    /// The package integrity hash (from the tarball).
    pub integrity: String,
    /// Current status: pending, approved, or denied.
    pub status: ApprovalStatus,
    /// When it was approved (epoch seconds), or 0 if pending.
    pub approved_at: i64,
}

/// Package approval status.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ApprovalStatus {
    /// Waiting for user decision.
    Pending,
    /// Approved for installation.
    Approved,
    /// Explicitly denied.
    Denied,
}
