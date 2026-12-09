//! The device-global store.
//!
//! Layout (inside `store/v1`):
//!
//! ```text
//!   packages/<name>/<version>/            extracted package
//!   packages/<name>/<version>/node_modules/<dep>   junction to the dep's store dir
//!   meta/<name>@<version>.json            install record
//!   cache/<hash>.tgz                      downloaded tarballs
//! ```
//!
//! A package is extracted exactly once per device. Its dependencies are linked
//! *inside the store*, so Node's normal resolution walks from the package into the
//! shared dependency copies — no duplication for new projects, ever.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context as AnyhowContext, Result};
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::{ApprovalStatus, Context};
use crate::link;
use crate::lock;
use crate::manifest::LockPackage;
use crate::peers;
use crate::platform;
use crate::registry::{self, VersionMeta};
use crate::scripts;
use crate::shim;
use crate::util;

pub const MARKER: &str = ".netc-package.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageMeta {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub integrity: Option<String>,
    #[serde(default)]
    pub resolved: Option<String>,
    #[serde(default)]
    pub dependencies: BTreeMap<String, String>,
    #[serde(default)]
    pub bin: BTreeMap<String, String>,
    #[serde(default)]
    pub license: Option<String>,
    /// The install-time scripts from the package's own package.json.
    #[serde(default)]
    pub scripts: BTreeMap<String, String>,
    /// Whether those scripts are done: every gated event has run or been denied. False
    /// when the entry was built without a decision (or with `--ignore-scripts`); a later
    /// install runs what is approved by then.
    #[serde(default)]
    pub scripts_run: bool,
    /// The events that have actually run, so approving one event later does not rerun the
    /// others. `None` on entries written before events were tracked, where `scripts_run`
    /// then covers the whole set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ran: Option<Vec<String>>,
    /// Peer versions linked into this entry. `None` means the entry predates peer
    /// handling; it is completed the first time it is used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peers: Option<BTreeMap<String, String>>,
    /// The Node major that built this entry. Native code is tied to the runtime that
    /// produced it, so another major marks the build stale. `None` on entries written
    /// before majors were recorded, which are left alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    #[serde(default)]
    pub installed_at: String,
}

impl PackageMeta {
    fn skeleton(name: &str, version: &str) -> Self {
        Self {
            name: name.to_string(),
            version: version.to_string(),
            integrity: None,
            resolved: None,
            dependencies: BTreeMap::new(),
            bin: BTreeMap::new(),
            license: None,
            scripts: BTreeMap::new(),
            scripts_run: true,
            ran: None,
            peers: Some(BTreeMap::new()),
            node: None,
            installed_at: util::now_secs_string(),
        }
    }
}

/// The major of the Node that builds on this device, from `node --version` (`v24.14.1` →
/// `24`). Asked once per run: one process cannot install under two Nodes.
///
/// `NETC_NODE_MAJOR` overrides the answer. A test sets it: proving a rebuild needs two Node
/// versions, which a test machine does not have.
pub fn node_major() -> Option<String> {
    static ASKED: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    ASKED
        .get_or_init(|| {
            if let Some(major) = std::env::var_os("NETC_NODE_MAJOR") {
                let major = major.to_string_lossy().trim().to_string();
                return (!major.is_empty()).then_some(major);
            }
            let output = std::process::Command::new("node")
                .arg("--version")
                .output()
                .ok()?;
            if !output.status.success() {
                return None;
            }
            node_major_of(&String::from_utf8_lossy(&output.stdout))
        })
        .clone()
}

/// `v24.14.1` → `24`; `None` when the text does not name a version.
fn node_major_of(text: &str) -> Option<String> {
    let major: String = text
        .trim()
        .trim_start_matches('v')
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    (!major.is_empty()).then_some(major)
}

/// Store entries whose recorded Node major is not the one running now, with the major that
/// built each one. `doctor` reports these; the next install rebuilds them.
pub fn builds_from_another_node(context: &Context) -> Result<Vec<(String, String)>> {
    let Some(current) = node_major() else {
        return Ok(Vec::new());
    };
    Ok(list_installed(context)?
        .into_iter()
        .filter_map(|meta| {
            let built_with = meta.node?;
            (built_with != current).then(|| (format!("{}@{}", meta.name, meta.version), built_with))
        })
        .collect())
}

/// The major that built this entry, when it is not the one running now. Only an entry that
/// ran its events is judged: one with no gated scripts has nothing to rebuild, and one
/// written before majors were recorded says nothing about the runtime.
fn stale_node_major(meta: &PackageMeta) -> Option<String> {
    let built_with = meta.node.as_deref()?;
    if !meta.scripts_run || scripts::install_events(&meta.scripts).is_empty() {
        return None;
    }
    // No Node to ask leaves the entry alone, rather than rebuilding it on every install.
    let current = node_major()?;
    (current != built_with).then(|| built_with.to_string())
}

#[derive(Debug, Clone)]
pub struct InstalledPackage {
    pub name: String,
    pub version: String,
    pub dir: PathBuf,
    pub meta: PackageMeta,
    pub cached: bool,
}

pub struct EnsureOptions<'a> {
    pub locked: Option<&'a BTreeMap<String, LockPackage>>,
    pub force: bool,
    pub ancestors: HashSet<String>,
    pub manifest_hint: Option<VersionMeta>,
}

impl<'a> EnsureOptions<'a> {
    pub fn new() -> Self {
        Self {
            locked: None,
            force: false,
            ancestors: HashSet::new(),
            manifest_hint: None,
        }
    }
}

impl<'a> Default for EnsureOptions<'a> {
    fn default() -> Self {
        Self::new()
    }
}

/// The verifiable state of a store entry: the scripts that would run and a digest of the
/// whole extracted tree, so an edit to any file in it is caught before anything runs.
pub fn snapshot(
    dir: &Path,
    declared: &BTreeMap<String, String>,
) -> Result<crate::config::PackageSnapshot> {
    Ok(crate::config::PackageSnapshot {
        scripts: scripts::gated_map(declared),
        tree: tree_digest(dir)?,
    })
}

/// The digest of the store entry `key` names, or `None` when it cannot be read.
pub fn tree_for(context: &Context, key: &str) -> Option<String> {
    let (name, version) = key.split_once('@')?;
    tree_digest(&package_dir(context, name, version)).ok()
}

/// A digest of the whole extracted entry: every file's path and bytes in sorted order, so an
/// edit anywhere under it changes the digest. A link is its target, not what it points at,
/// and two kinds of entry are left out: the install record (netc's own bookkeeping) and the
/// `node_modules` links into other entries (their code is theirs to verify).
pub fn tree_digest(dir: &Path) -> Result<String> {
    let mut files = Vec::new();
    collect_files(dir, Path::new(""), &mut files)?;
    files.sort();
    let mut hasher = Sha256::new();
    for relative in &files {
        let path = dir.join(relative);
        hasher.update(relative.to_string_lossy().as_bytes());
        hasher.update(b"\0");
        let metadata =
            fs::symlink_metadata(&path).with_context(|| format!("reading {}", path.display()))?;
        if metadata.is_symlink() {
            let target = fs::read_link(&path)
                .with_context(|| format!("reading the link {}", path.display()))?;
            hasher.update(b"link\0");
            hasher.update(target.to_string_lossy().as_bytes());
            continue;
        }
        let bytes = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
    }
    Ok(util::to_hex(&hasher.finalize()))
}

/// Relative paths of every file under `relative` that belongs to this entry.
fn collect_files(root: &Path, relative: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    let dir = root.join(relative);
    let entries = fs::read_dir(&dir).with_context(|| format!("listing {}", dir.display()))?;
    for entry in entries {
        let entry = entry.with_context(|| format!("listing {}", dir.display()))?;
        let name = entry.file_name();
        let child = relative.join(&name);
        let kind = entry
            .file_type()
            .with_context(|| format!("reading the kind of {}", child.display()))?;
        if kind.is_dir() {
            if name == "node_modules" {
                continue;
            }
            collect_files(root, &child, files)?;
        } else if name != MARKER {
            files.push(child);
        }
    }
    Ok(())
}

pub fn package_dir(context: &Context, name: &str, version: &str) -> PathBuf {
    let mut path = context.packages_dir.clone();
    for part in name.split('/') {
        path.push(part);
    }
    path.push(version);
    path
}

pub fn meta_path(context: &Context, name: &str, version: &str) -> PathBuf {
    context
        .meta_dir
        .join(format!("{}@{version}.json", name.replace('/', "+")))
}

pub fn read_meta(context: &Context, name: &str, version: &str) -> Result<Option<PackageMeta>> {
    util::read_json_opt(&meta_path(context, name, version))
}

/// A store entry whose copy no longer matches the decision recorded for it.
pub struct Drift {
    pub name: String,
    pub version: String,
    /// The scripts on disk are not the ones the decision recorded.
    pub scripts: bool,
    /// Something else in the entry changed.
    pub tree: bool,
}

/// Entries that differ from their recorded decision. The gate only looks before a package's
/// scripts run, so an entry edited after that is found here instead. Nothing is changed or
/// removed: the report is the whole answer.
pub fn drifted(context: &Context) -> Result<Vec<Drift>> {
    let approvals = crate::config::load_approvals(context);
    let mut found = Vec::new();
    for meta in list_installed(context)? {
        let key = crate::config::approval_key(&meta.name, &meta.version);
        let Some(entry) = approvals.get(&key) else {
            continue;
        };
        // Entries recorded before scripts and trees were hashed have nothing to compare
        // against, and an entry that recorded neither says nothing about its copy.
        if entry.scripts.is_empty() && entry.tree.is_empty() {
            continue;
        }
        let dir = package_dir(context, &meta.name, &meta.version);
        let Ok(declared) = scripts::package_scripts(&dir) else {
            // An unreadable entry is reported as missing rather than as changed.
            continue;
        };
        let scripts_changed =
            !entry.scripts.is_empty() && entry.scripts != scripts::gated_map(&declared);
        let tree_changed = !entry.tree.is_empty() && entry.tree != tree_digest(&dir)?;
        if scripts_changed || tree_changed {
            found.push(Drift {
                name: meta.name,
                version: meta.version,
                scripts: scripts_changed,
                tree: tree_changed,
            });
        }
    }
    Ok(found)
}

pub fn list_installed(context: &Context) -> Result<Vec<PackageMeta>> {
    let mut packages = Vec::new();
    let Ok(entries) = fs::read_dir(&context.meta_dir) else {
        return Ok(packages);
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        if let Ok(Some(meta)) = util::read_json_opt::<PackageMeta>(&path) {
            packages.push(meta);
        }
    }
    packages.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| compare_versions(&left.version, &right.version))
    });
    Ok(packages)
}

fn compare_versions(left: &str, right: &str) -> std::cmp::Ordering {
    match (semver::Version::parse(left), semver::Version::parse(right)) {
        (Ok(left), Ok(right)) => left.cmp(&right),
        _ => left.cmp(right),
    }
}

/// Makes sure `name@version` exists in the store and returns it.
pub fn ensure_package(
    context: &Context,
    name: &str,
    version: &str,
    options: &EnsureOptions,
) -> Result<InstalledPackage> {
    let dir = package_dir(context, name, version);
    let marker = dir.join(MARKER);
    let key = format!("{name}@{version}");

    if !options.force {
        if let Some(mut meta) = read_entry(&marker, name, version)? {
            // Entries installed before peers were handled learn about them here.
            // Skipped inside an ancestor chain so a peer cycle cannot recurse.
            if meta.peers.is_none() && !options.ancestors.contains(&key) {
                meta = complete_peers(context, name, version, &dir, &meta, options)?;
            }
            // A native build belongs to the runtime that made it. An entry built by another
            // Node major is stale: its approved events run again under this one.
            if let Some(built_with) = stale_node_major(&meta) {
                meta.scripts_run = false;
                meta.ran = Some(Vec::new());
                write_meta(context, &dir, &meta)?;
                let current = node_major().unwrap_or_else(|| "another".to_string());
                eprintln!(
                    "{} {key} was built with Node {built_with} but this machine runs Node \
                     {current}, so its build is stale",
                    util::yellow("netc: note:")
                );
            }
            // A finished entry still needs a look when a decision arrived for an event that
            // has not run: the marker alone says which events are done.
            if context.ignore_scripts
                || (meta.scripts_run && !has_outstanding_events(context, &meta))
            {
                return Ok(reused(context, name, version, dir, meta));
            }
            // The entry is complete but its lifecycle scripts have not run. They only
            // run once this exact version is approved, and running them writes to the
            // store, so take the entry's lock and re-check under it.
            // What the entry would run now, read from the extracted package rather than
            // from the marker: a store copy can be edited after the decision was recorded.
            let declared = scripts::package_scripts(&dir)?;
            let has_scripts = !scripts::install_events(&declared).is_empty();
            // Hashing the tree costs time, so only a package that would run code is checked:
            // for the rest there is nothing the decision could release.
            let snapshot = if has_scripts {
                snapshot(&dir, &declared)?
            } else {
                crate::config::PackageSnapshot::default()
            };
            let decisions = crate::config::package_event_decisions(
                context,
                name,
                version,
                meta.integrity.as_deref(),
                &declared,
                Some(&snapshot.tree),
            );
            let done = meta.ran_events(&declared);
            if gated_to_run(&declared, &decisions, &done).is_empty() {
                note_unrun_events(
                    context,
                    name,
                    version,
                    meta.integrity.as_deref(),
                    &snapshot,
                    &decisions,
                    &done,
                );
                return Ok(reused(context, name, version, dir, meta));
            }
            let lock = lock::FileLock::acquire(&entry_lock(context, name, version), &key)?;
            if let Some(entry) = finish_entry(context, name, version, &dir, &lock)? {
                return Ok(entry);
            }
        }
    }

    // A dependency cycle: the directory already exists (we extract in place), so just
    // point at it instead of recursing forever.
    if options.ancestors.contains(&key) {
        fs::create_dir_all(&dir)?;
        let meta = util::read_json_opt::<PackageMeta>(&marker)?
            .unwrap_or_else(|| PackageMeta::skeleton(name, version));
        return Ok(InstalledPackage {
            name: name.to_string(),
            version: version.to_string(),
            dir,
            meta,
            cached: true,
        });
    }

    let result = install_package(context, name, version, options);
    if result.is_err() {
        let _ = util::remove_path(&dir);
    }
    result
}

fn install_package(
    context: &Context,
    name: &str,
    version: &str,
    options: &EnsureOptions,
) -> Result<InstalledPackage> {
    let manifest = match &options.manifest_hint {
        Some(manifest) => manifest.clone(),
        None => registry::manifest(context, name, version)?,
    };

    let locked_dependencies = locked_versions(options, name, version);

    let mut all_dependencies: Vec<(String, String, bool)> = Vec::new();
    for (dependency, range) in &manifest.dependencies {
        all_dependencies.push((dependency.clone(), range.clone(), false));
    }
    for (dependency, range) in &manifest.optional_dependencies {
        all_dependencies.push((dependency.clone(), range.clone(), true));
    }

    // Dependencies go first, each under its own entry lock, so this entry's lock is
    // held only while its own directory is written. Holding a lock across the whole
    // dependency tree would let two processes deadlock on mutually dependent packages.
    let mut resolved_dependencies = BTreeMap::new();
    let mut children = Vec::new();

    for (dependency, range, optional) in all_dependencies {
        let (dependency_version, resolved_meta) = match locked_dependencies
            .as_ref()
            .and_then(|locked| locked.get(&dependency))
        {
            Some(locked_version) => (locked_version.clone(), None),
            None => match registry::resolve(context, &dependency, &range) {
                Ok((version, meta)) => (version, Some(meta)),
                Err(error) => {
                    if optional {
                        eprintln!(
                            "{} skipping optional dependency {dependency}: {error}",
                            util::yellow("netc: warn:")
                        );
                        continue;
                    }
                    return Err(error).with_context(|| {
                        format!("resolving dependency {dependency}@{range} of {name}@{version}")
                    });
                }
            },
        };

        // Skip dependencies that cannot run on this machine (esbuild's other-platform
        // binaries, fsevents on Windows, ...). A version already in the store is kept:
        // it was installed for this machine and other projects may link to it.
        if read_meta(context, &dependency, &dependency_version)?.is_none() {
            let meta = match resolved_meta {
                Some(meta) => Some(meta),
                None => registry::manifest(context, &dependency, &dependency_version).ok(),
            };
            if let Some(meta) = meta {
                let constraints = platform::Constraints::from(&meta);
                if let Some(reason) = constraints.mismatch(&platform::current_target()) {
                    if !optional {
                        eprintln!(
                            "{} skipping {dependency}@{dependency_version}: needs {reason}",
                            util::yellow("netc: warn:")
                        );
                    }
                    continue;
                }
            }
        }

        let mut child_options = EnsureOptions {
            locked: options.locked,
            force: options.force,
            ancestors: options.ancestors.clone(),
            manifest_hint: None,
        };
        child_options.ancestors.insert(key_of(name, version));

        let installed =
            match ensure_package(context, &dependency, &dependency_version, &child_options) {
                Ok(installed) => installed,
                Err(error) => {
                    if optional {
                        eprintln!(
                            "{} skipping optional dependency {dependency}: {error}",
                            util::yellow("netc: warn:")
                        );
                        continue;
                    }
                    return Err(error);
                }
            };

        resolved_dependencies.insert(dependency.clone(), dependency_version);
        children.push((dependency, installed));
    }

    // Peers install like dependencies, but only when this package does not already get
    // that name from a regular dependency of its own.
    let (peer_children, installed_peers) = install_peers(
        context,
        &key_of(name, version),
        &peers::PeerRequirements::from(&manifest),
        &resolved_dependencies,
        locked_dependencies.as_ref(),
        options,
    )?;
    for (peer, installed) in peer_children {
        resolved_dependencies.insert(peer.clone(), installed.version.clone());
        children.push((peer, installed));
    }

    let dir = package_dir(context, name, version);
    let key = key_of(name, version);
    let _lock = lock::FileLock::acquire(&entry_lock(context, name, version), &key)?;

    // Another process may have finished this entry while its dependencies were being
    // installed; use that copy instead of extracting over it.
    if !options.force {
        if let Some(entry) = finish_entry(context, name, version, &dir, &_lock)? {
            return Ok(entry);
        }
    }

    // Build the entry in a staging directory and move it into place only when it is
    // complete, so an interrupted install can never leave a half-written package that
    // another project might link to.
    let staging = context.tmp_dir.join(format!(
        "{}-{}.stage",
        key.replace('/', "+"),
        std::process::id()
    ));
    let mut staged = StagingDir::new(staging.clone());
    util::remove_path(&staging)?;
    fs::create_dir_all(&staging).with_context(|| format!("creating {}", staging.display()))?;

    let tarball = registry::tarball(context, &manifest)?;
    extract(&tarball.path, &staging)
        .with_context(|| format!("extracting {name}@{version} into the store"))?;

    for (dependency, installed) in &children {
        let link_path = staging
            .join("node_modules")
            .join(dependency.split('/').collect::<PathBuf>());
        link::create_dir_link(&link_path, &installed.dir, false)?;
        write_dependency_bins(&staging, installed)?;
    }

    // The extracted package.json has the full scripts map; the abbreviated registry
    // metadata does not. Scripts run here, once per version, so their output is part
    // of the shared store entry.
    let package_scripts = scripts::package_scripts(&staging)?;
    let has_scripts = !scripts::install_events(&package_scripts).is_empty();
    let integrity = manifest
        .dist
        .as_ref()
        .and_then(|dist| dist.integrity.clone());
    let at_filing = if has_scripts {
        snapshot(&staging, &package_scripts)?
    } else {
        crate::config::PackageSnapshot::default()
    };
    let decisions = if has_scripts && !context.ignore_scripts {
        crate::config::package_event_decisions(
            context,
            name,
            version,
            integrity.as_deref(),
            &package_scripts,
            Some(&at_filing.tree),
        )
    } else {
        BTreeMap::new()
    };
    let runnable = gated_to_run(&package_scripts, &decisions, &BTreeSet::new());
    let ran = if runnable.is_empty() {
        Vec::new()
    } else {
        scripts::run_install_scripts(
            Some(context),
            &staging,
            name,
            version,
            &package_scripts,
            &runnable,
            std::slice::from_ref(&context.bin_dir),
        )?
    };
    if !ran.is_empty() {
        // The build wrote output into the entry, so the decision covers the copy as it is
        // now rather than the state before the run.
        if let Err(error) =
            crate::config::record_ran_tree(context, name, version, &tree_digest(&staging)?)
        {
            note_unrecorded_approval(&error);
        }
    }
    let ran: BTreeSet<String> = ran.into_iter().map(|event| event.to_string()).collect();
    if has_scripts && !context.ignore_scripts {
        // Read after the run: filing the entry compares this digest with the one recorded,
        // and the approved events just added their output to the staging copy.
        let after_run = snapshot(&staging, &package_scripts)?;
        // File anything still undecided, and say which events will not run and why.
        note_unrun_events(
            context,
            name,
            version,
            integrity.as_deref(),
            &after_run,
            &decisions,
            &ran,
        );
    }
    // Nothing left to do once every gated event has run or been denied.
    let complete = !has_scripts
        || (!context.ignore_scripts
            && decisions
                .values()
                .all(|decision| *decision != ApprovalStatus::Pending));

    // A fresh store has no `packages/<name>` directory yet, and `fs::rename` needs the
    // destination's parent to exist.
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    util::remove_path(&dir)?;
    fs::rename(&staging, &dir).with_context(|| {
        format!(
            "moving staged {name}@{version} from {} into the store",
            staging.display()
        )
    })?;
    staged.keep();

    // The dependency bins were written relative to the staging path; write them again
    // for the entry's final location.
    for (_, installed) in &children {
        write_dependency_bins(&dir, installed)?;
    }

    let meta = PackageMeta {
        name: name.to_string(),
        version: version.to_string(),
        integrity: integrity.clone(),
        resolved: manifest.dist.as_ref().and_then(|dist| dist.tarball.clone()),
        dependencies: resolved_dependencies,
        bin: registry::normalize_bin(name, &manifest.bin),
        license: manifest
            .license
            .as_ref()
            .and_then(|license| license.as_str().map(|value| value.to_string())),
        scripts: package_scripts,
        scripts_run: complete,
        ran: Some(ran.into_iter().collect()),
        peers: Some(installed_peers),
        node: node_major(),
        installed_at: util::now_secs_string(),
    };

    write_meta(context, &dir, &meta)?;

    Ok(InstalledPackage {
        name: name.to_string(),
        version: version.to_string(),
        dir,
        meta,
        cached: false,
    })
}

fn key_of(name: &str, version: &str) -> String {
    format!("{name}@{version}")
}

/// Removes a staging directory unless it was successfully moved into the store.
struct StagingDir(Option<PathBuf>);

impl StagingDir {
    fn new(path: PathBuf) -> Self {
        Self(Some(path))
    }

    /// Keeps the directory: it has been renamed into the store.
    fn keep(&mut self) {
        self.0 = None;
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = util::remove_path(&path);
        }
    }
}

/// Runs the pending lifecycle scripts of a cached store entry and records that they
/// are done. Used when the entry was created with `--ignore-scripts`.
fn run_scripts_if_needed(context: &Context, dir: &Path, meta: &mut PackageMeta) -> Result<()> {
    // Run what is on disk — the same scripts the gate compared to the approval — rather
    // than whatever the marker claims, so an edited store copy cannot run as approved.
    // Entries written by older netc versions recover their map here too.
    meta.scripts = scripts::package_scripts(dir)?;
    if scripts::install_events(&meta.scripts).is_empty() {
        meta.scripts_run = true;
        meta.node = node_major();
        return write_meta(context, dir, meta);
    }
    // The tree digest is the last check before running, which is why this happens under the
    // entry's lock: the cheaper look in `ensure_package` only reads the marker.
    let before_run = snapshot(dir, &meta.scripts)?;
    let decisions = crate::config::package_event_decisions(
        context,
        &meta.name,
        &meta.version,
        meta.integrity.as_deref(),
        &meta.scripts,
        Some(&before_run.tree),
    );
    let done = meta.ran_events(&meta.scripts);
    let runnable = gated_to_run(&meta.scripts, &decisions, &done);
    if !runnable.is_empty() {
        let ran = scripts::run_install_scripts(
            Some(context),
            dir,
            &meta.name,
            &meta.version,
            &meta.scripts,
            &runnable,
            std::slice::from_ref(&context.bin_dir),
        )?;
        let mut done = done;
        done.extend(ran.into_iter().map(|event| event.to_string()));
        meta.ran = Some(done.into_iter().collect());
        // The build wrote output into the entry: record what the decision now covers, so the
        // next event is checked against the copy it will run in, not against the state
        // before the first one.
        if let Err(error) =
            crate::config::record_ran_tree(context, &meta.name, &meta.version, &tree_digest(dir)?)
        {
            note_unrecorded_approval(&error);
        }
    }
    // Every event has now run or been denied; until then the entry stays open, so a later
    // approval still gets its event.
    meta.scripts_run = decisions
        .values()
        .all(|decision| *decision != ApprovalStatus::Pending);
    // Read after the run: filing the entry compares this digest with the one recorded, and
    // the build just added its output to the entry.
    let after_run = snapshot(dir, &meta.scripts)?;
    let done = meta.ran_events(&meta.scripts);
    note_unrun_events(
        context,
        &meta.name,
        &meta.version,
        meta.integrity.as_deref(),
        &after_run,
        &decisions,
        &done,
    );
    // The runtime that built this copy, so a later major can mark it stale.
    meta.node = node_major();
    write_meta(context, dir, meta)
}

impl PackageMeta {
    /// The events this entry has already run. An entry from before events were tracked took
    /// its whole set when `scripts_run` says the work is done.
    fn ran_events(&self, scripts: &BTreeMap<String, String>) -> BTreeSet<String> {
        match &self.ran {
            Some(ran) => ran.iter().cloned().collect(),
            None if self.scripts_run => scripts::install_events(scripts)
                .into_iter()
                .map(|(event, _)| event.to_string())
                .collect(),
            None => BTreeSet::new(),
        }
    }
}

/// The gated events to run now: approved, and not already done.
fn gated_to_run<'a>(
    scripts: &'a BTreeMap<String, String>,
    decisions: &BTreeMap<String, ApprovalStatus>,
    done: &BTreeSet<String>,
) -> Vec<(&'static str, &'a str)> {
    scripts::install_events(scripts)
        .into_iter()
        .filter(|(event, _)| {
            decisions.get(*event) == Some(&ApprovalStatus::Approved) && !done.contains(*event)
        })
        .collect()
}

/// Whether an approved event of this entry has not run yet, judged from the marker alone:
/// the tree digest, which is the authoritative check, is compared under the entry's lock
/// right before anything runs.
fn has_outstanding_events(context: &Context, meta: &PackageMeta) -> bool {
    if meta.scripts.is_empty() {
        return !meta.scripts_run;
    }
    let decisions = crate::config::package_event_decisions(
        context,
        &meta.name,
        &meta.version,
        meta.integrity.as_deref(),
        &meta.scripts,
        None,
    );
    let done = meta.ran_events(&meta.scripts);
    !gated_to_run(&meta.scripts, &decisions, &done).is_empty()
}

/// Files anything still undecided for `netc approve-builds`, and says which events will not
/// run and why. A gate that skips silently leaves nothing to act on.
fn note_unrun_events(
    context: &Context,
    name: &str,
    version: &str,
    integrity: Option<&str>,
    snapshot: &crate::config::PackageSnapshot,
    decisions: &BTreeMap<String, ApprovalStatus>,
    ran: &BTreeSet<String>,
) {
    let pending = decisions
        .values()
        .any(|decision| *decision == ApprovalStatus::Pending);
    if pending {
        if let Err(error) =
            crate::config::record_pending_approval(context, name, version, integrity, snapshot)
        {
            note_unrecorded_approval(&error);
        }
        // `--require-approvals` fails the install and names what it held back.
        for (event, _) in scripts::install_events(&snapshot.scripts) {
            if decisions.get(event) == Some(&ApprovalStatus::Pending) {
                context.note_needs_approval(format!("{name}@{version} {event}"));
            }
        }
    }
    for (event, _) in scripts::install_events(&snapshot.scripts) {
        if ran.contains(event) {
            continue;
        }
        if decisions.get(event) == Some(&ApprovalStatus::Denied) {
            println!(
                "{} {name}@{version} {event} skipped: you denied it (run `netc approve-builds`)",
                util::yellow("netc:")
            );
        }
    }
    if pending {
        note_skipped_scripts(name, version);
    }
}

/// Records a store entry both next to the package and in the `meta` index.
fn write_meta(context: &Context, dir: &Path, meta: &PackageMeta) -> Result<()> {
    util::write_json(&dir.join(MARKER), meta)?;
    util::write_json(&meta_path(context, &meta.name, &meta.version), meta)
}

/// The dependency versions the lockfile pins for one package.
fn locked_versions(
    options: &EnsureOptions,
    name: &str,
    version: &str,
) -> Option<BTreeMap<String, String>> {
    options
        .locked
        .and_then(|locked| locked.get(&key_of(name, version)))
        .map(|package| package.dependencies.clone())
}

/// Peers installed for one entry: each one's package, plus the name → version map that
/// is recorded in its meta.
type PeerInstall = (Vec<(String, InstalledPackage)>, BTreeMap<String, String>);

/// Installs a package's missing peers and returns them for linking, together with the
/// map recorded in its meta. A peer that cannot be resolved is a warning, not a failed
/// install: peers are advisory and offline installs must still work.
fn install_peers(
    context: &Context,
    parent: &str,
    requirements: &peers::PeerRequirements,
    provided: &BTreeMap<String, String>,
    locked: Option<&BTreeMap<String, String>>,
    options: &EnsureOptions,
) -> Result<PeerInstall> {
    let mut children = Vec::new();
    let mut installed_versions = BTreeMap::new();

    for (peer, range) in peers::required(requirements, provided) {
        let version = match locked.and_then(|locked| locked.get(&peer)) {
            Some(version) => version.clone(),
            None => match registry::resolve(context, &peer, &range) {
                Ok((version, _)) => version,
                Err(error) => {
                    eprintln!(
                        "{} could not resolve peer {peer}@{range} of {parent}: {error}",
                        util::yellow("netc: warn:")
                    );
                    continue;
                }
            },
        };

        let mut child_options = EnsureOptions {
            locked: options.locked,
            force: options.force,
            ancestors: options.ancestors.clone(),
            manifest_hint: None,
        };
        child_options.ancestors.insert(parent.to_string());

        match ensure_package(context, &peer, &version, &child_options) {
            Ok(installed) => {
                installed_versions.insert(peer.clone(), installed.version.clone());
                children.push((peer, installed));
            }
            Err(error) => {
                eprintln!(
                    "{} could not install peer {peer}@{version} of {parent}: {error}",
                    util::yellow("netc: warn:")
                );
            }
        }
    }

    Ok((children, installed_versions))
}

/// Completes a store entry created before peers were installed: reads its package.json,
/// installs the missing peers, then links them into the entry under its lock. Peers are
/// installed without holding the lock so this cannot deadlock with another install.
fn complete_peers(
    context: &Context,
    name: &str,
    version: &str,
    dir: &Path,
    meta: &PackageMeta,
    options: &EnsureOptions,
) -> Result<PackageMeta> {
    let requirements = peers::PeerRequirements::from_package(dir)?;
    let (children, installed_peers) = install_peers(
        context,
        &key_of(name, version),
        &requirements,
        &meta.dependencies,
        locked_versions(options, name, version).as_ref(),
        options,
    )?;

    let lock =
        lock::FileLock::acquire(&entry_lock(context, name, version), &key_of(name, version))?;
    let mut updated = read_entry(&dir.join(MARKER), name, version)?.unwrap_or_else(|| meta.clone());
    if updated.peers.is_none() {
        for (dependency, installed) in &children {
            let link_path = dir
                .join("node_modules")
                .join(dependency.split('/').collect::<PathBuf>());
            link::create_dir_link(&link_path, &installed.dir, false)?;
            write_dependency_bins(dir, installed)?;
            updated
                .dependencies
                .insert(dependency.clone(), installed.version.clone());
        }
        updated.peers = Some(installed_peers);
        write_meta(context, dir, &updated)?;
    }
    drop(lock);
    Ok(updated)
}

/// The lock file for one package version, so concurrent installs of different packages
/// do not block each other.
fn entry_lock(context: &Context, name: &str, version: &str) -> PathBuf {
    context
        .store_root
        .join("locks")
        .join(format!("{}@{version}.lock", name.replace('/', "+")))
}

/// Reads a store entry's marker, accepting it only when it describes the version asked
/// for (half-written or reused directories must not be mistaken for this package).
fn read_entry(marker: &Path, name: &str, version: &str) -> Result<Option<PackageMeta>> {
    Ok(util::read_json_opt::<PackageMeta>(marker)?
        .filter(|meta| meta.name == name && meta.version == version))
}

/// Returns a cached entry the caller just locked, running its scripts first if a
/// previous install skipped them. `None` means no complete entry exists (any more), so
/// the caller has to install it. `_lock` is proof that this process owns the entry's
/// lock; both callers hold it while this runs.
fn finish_entry(
    context: &Context,
    name: &str,
    version: &str,
    dir: &Path,
    _lock: &lock::FileLock,
) -> Result<Option<InstalledPackage>> {
    let Some(mut meta) = read_entry(&dir.join(MARKER), name, version)? else {
        return Ok(None);
    };
    if !context.ignore_scripts && has_outstanding_events(context, &meta) {
        run_scripts_if_needed(context, dir, &mut meta)?;
    }
    Ok(Some(reused(
        context,
        name,
        version,
        dir.to_path_buf(),
        meta,
    )))
}

fn reused(
    context: &Context,
    name: &str,
    version: &str,
    dir: PathBuf,
    meta: PackageMeta,
) -> InstalledPackage {
    context.stats.reused.set(context.stats.reused.get() + 1);
    InstalledPackage {
        name: name.to_string(),
        version: version.to_string(),
        dir,
        meta,
        cached: true,
    }
}

/// Exposes a dependency's bins in the store package's own `node_modules/.bin`, so
/// lifecycle scripts (and code that spawns bins by name) can find them.
fn write_dependency_bins(package_dir: &Path, dependency: &InstalledPackage) -> Result<()> {
    if dependency.meta.bin.is_empty() {
        return Ok(());
    }
    let bin_dir = package_dir.join("node_modules").join(".bin");
    for (bin_name, relative) in &dependency.meta.bin {
        let script = dependency.dir.join(relative.trim_start_matches("./"));
        let script_path = util::relative_or_absolute(&bin_dir, &script);
        shim::write_shim(&bin_dir, bin_name, &script_path)?;
    }
    Ok(())
}

fn extract(tarball: &Path, destination: &Path) -> Result<()> {
    let file = fs::File::open(tarball)?;
    let decoder = GzDecoder::new(io::BufReader::new(file));
    let mut archive = tar::Archive::new(decoder);
    archive.set_preserve_permissions(false);
    archive.set_preserve_mtime(false);

    for entry in archive.entries().context("reading tarball entries")? {
        let mut entry = entry.context("reading tarball entry")?;
        let path = entry.path().context("reading entry path")?.into_owned();

        // npm tarballs wrap everything in a single "package/" directory. Only
        // strip that leading component; other layouts (or a missing wrapper)
        // are extracted as-is so we never silently drop a top-level entry.
        let components: Vec<_> = path.components().collect();
        let relative: PathBuf = if components
            .first()
            .map(|component| component.as_os_str() == "package")
            .unwrap_or(false)
        {
            components[1..].iter().collect()
        } else {
            components.iter().collect()
        };
        if relative.as_os_str().is_empty() {
            continue;
        }

        let out = destination.join(&relative);
        if !out.starts_with(destination) {
            continue; // never escape the package directory
        }

        let kind = entry.header().entry_type();
        if kind.is_dir() {
            fs::create_dir_all(&out)?;
            continue;
        }
        if kind.is_symlink() || kind.is_hard_link() {
            let _ = entry.unpack(&out);
            continue;
        }

        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent)?;
        }
        entry
            .unpack(&out)
            .with_context(|| format!("extracting {}", relative.display()))?;
    }

    Ok(())
}

pub fn remove_package(context: &Context, name: &str, version: &str) -> Result<()> {
    util::remove_path(&package_dir(context, name, version))?;
    util::remove_path(&meta_path(context, name, version))?;
    Ok(())
}

/// Removes every stored version of a package (used by `netc remove --purge`).
pub fn remove_all_versions(context: &Context, name: &str) -> Result<Vec<String>> {
    let mut removed = Vec::new();
    for meta in list_installed(context)? {
        if meta.name != name {
            continue;
        }
        remove_package(context, &meta.name, &meta.version)?;
        removed.push(meta.version);
    }
    Ok(removed)
}

/// Frees tarballs that are no longer needed; returns (files, bytes).
/// Expands roots to everything they depend on inside the store, so a global tool's
/// dependencies count as used even though `global.json` records only the tool itself.
pub fn with_dependencies(context: &Context, roots: &BTreeSet<String>) -> Result<BTreeSet<String>> {
    let mut seen = BTreeSet::new();
    let mut queue: Vec<String> = roots.iter().cloned().collect();
    while let Some(key) = queue.pop() {
        if !seen.insert(key.clone()) {
            continue;
        }
        let Some((name, version)) = key.rsplit_once('@') else {
            continue;
        };
        let Some(meta) = read_meta(context, name, version)? else {
            continue;
        };
        for (dependency, dependency_version) in &meta.dependencies {
            queue.push(format!("{dependency}@{dependency_version}"));
        }
        for (peer, peer_version) in meta.peers.iter().flatten() {
            queue.push(format!("{peer}@{peer_version}"));
        }
    }
    Ok(seen)
}

/// The pending entry could not be filed, almost always because `approved.json` cannot be
/// read. Say so: the scripts stay skipped either way, and silence would leave nothing to
/// approve while the file that records approvals sits unreadable.
fn note_unrecorded_approval(error: impl std::fmt::Display) {
    eprintln!(
        "{} could not file this install for approval: {error:#}",
        util::yellow("netc: warn:")
    );
}

/// Says out loud that a package's lifecycle scripts were skipped. A gate that skips
/// silently reads as a successful install, so every skip is reported and points at the
/// command that lifts it.
fn note_skipped_scripts(name: &str, version: &str) {
    eprintln!(
        "{} scripts of {name}@{version} were not run: they need approval (run `netc \
         approve-builds`)",
        util::yellow("netc: warn:")
    );
}

/// Store entries that nothing references. `netc store prune` reports these and never
/// deletes them: `global.json` lists only tool roots, so a wrong answer would leave an
/// installed tool without its dependencies.
pub fn unreferenced(
    context: &Context,
    referenced: &BTreeSet<String>,
) -> Result<(Vec<(String, String)>, u64)> {
    let mut found = Vec::new();
    let mut bytes = 0u64;
    for meta in list_installed(context)? {
        let key = format!("{}@{}", meta.name, meta.version);
        if referenced.contains(&key) {
            continue;
        }
        bytes += util::dir_size(&package_dir(context, &meta.name, &meta.version));
        found.push((meta.name, meta.version));
    }
    Ok((found, bytes))
}

pub fn prune_cache(context: &Context) -> Result<(usize, u64)> {
    let mut files = 0usize;
    let mut bytes = 0u64;
    let Ok(entries) = fs::read_dir(&context.cache_dir) else {
        return Ok((0, 0));
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if let Ok(metadata) = entry.metadata() {
            if metadata.is_file() {
                bytes += metadata.len();
                files += 1;
                let _ = fs::remove_file(&path);
            }
        }
    }
    Ok((files, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("netc-staging-{}-{tag}", std::process::id()))
    }

    #[test]
    fn a_node_version_names_its_major() {
        assert_eq!(node_major_of("v24.14.1"), Some("24".to_string()));
        assert_eq!(node_major_of("v8.17.0\n"), Some("8".to_string()));
        assert_eq!(node_major_of("22"), Some("22".to_string()));
        assert_eq!(node_major_of(""), None);
        assert_eq!(node_major_of("command not found"), None);
    }

    #[test]
    fn staging_directory_is_removed_when_not_published() {
        let path = temp_path("drop");
        let _ = util::remove_path(&path);
        fs::create_dir_all(&path).unwrap();
        {
            let _staged = StagingDir::new(path.clone());
        }
        assert!(!path.exists());
    }

    #[test]
    fn published_staging_directory_is_kept() {
        let path = temp_path("keep");
        let _ = util::remove_path(&path);
        fs::create_dir_all(&path).unwrap();
        {
            let mut staged = StagingDir::new(path.clone());
            staged.keep();
        }
        assert!(path.exists());
        let _ = util::remove_path(&path);
    }
}
