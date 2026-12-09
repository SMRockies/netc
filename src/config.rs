//! Where the device store lives and how a run is configured.

use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context as _, Result};
use sha2::{Digest, Sha256};

use crate::manifest::{Lockfile, Manifest, MANIFEST_FILE};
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
    /// Force-skip every lifecycle script (`--ignore-scripts`). Off by default: package
    /// scripts run only for a `name@version` that `approved.json` approves.
    pub ignore_scripts: bool,
    /// Fail the run when a lifecycle event was skipped for lack of a decision
    /// (`--require-approvals`). Off by default: a skipped script is a warning.
    pub require_approvals: bool,
    /// The events this run held back because nothing has decided them yet. Recorded so
    /// `--require-approvals` can fail after the install finishes, with the list in hand.
    pub skipped_events: RefCell<Vec<String>>,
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
            ignore_scripts: false,
            require_approvals: false,
            skipped_events: RefCell::new(Vec::new()),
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

    /// Makes a skipped lifecycle event an error (the CLI's `--require-approvals`).
    pub fn with_require_approvals(mut self, require: bool) -> Self {
        if require {
            self.require_approvals = true;
        }
        self
    }

    /// Notes an event that did not run because no decision covers it, so
    /// `--require-approvals` can fail the run and name it. Repeats are dropped: one
    /// install can meet the same entry more than once.
    pub fn note_needs_approval(&self, what: String) {
        let mut skipped = self.skipped_events.borrow_mut();
        if !skipped.contains(&what) {
            skipped.push(what);
        }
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

/// Load the approvals map for a gate. A file that cannot be read or parsed is treated as
/// "nothing is approved", which is the safe side for scripts: unapproved code does not run.
pub fn load_approvals(context: &Context) -> BTreeMap<String, ApprovalEntry> {
    load_approvals_or_error(context).unwrap_or_default()
}

/// The same map, but a file that cannot be read or parsed is an error rather than an empty
/// map. `approve-builds` uses this: an empty map would have it report "No builds recorded",
/// which reads as nothing needing approval when the truth is that the file is broken.
pub fn load_approvals_or_error(context: &Context) -> Result<BTreeMap<String, ApprovalEntry>> {
    Ok(util::read_json_opt(&approved_path(context))?.unwrap_or_default())
}

/// Distinguishes temporary files written by one process.
static SAVE_SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Save the approvals map to disk. Written beside the file and renamed into place, so a
/// reader in another process never sees a half-written map while an install is filing one.
pub fn save_approvals(
    context: &Context,
    approvals: &BTreeMap<String, ApprovalEntry>,
) -> Result<()> {
    let path = approved_path(context);
    // Unique per write, not merely per process: a writer must not depend on the lock being
    // held to avoid colliding with another writer's temporary file.
    let temporary = context.home.join(format!(
        "approved.json.{}.{}.tmp",
        std::process::id(),
        SAVE_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    util::write_text(&temporary, &serde_json::to_string_pretty(approvals)?)?;
    if let Err(error) = std::fs::rename(&temporary, &path) {
        let _ = std::fs::remove_file(&temporary);
        return Err(error).with_context(|| format!("moving approvals into {}", path.display()));
    }
    Ok(())
}

/// Applies `change` to the approvals map as one locked read-modify-write, so two installs
/// filing pending entries cannot lose each other's write to the last one. The change says
/// whether it left anything to save. A file that cannot be read is reported, never
/// replaced: writing over it would discard the decisions it still holds.
pub fn update_approvals(
    context: &Context,
    change: impl FnOnce(&mut BTreeMap<String, ApprovalEntry>) -> Result<bool>,
) -> Result<()> {
    // The lock file stays behind on purpose, like the store's entry locks: deleting a held
    // lock file is what lets two processes lock different inodes under one name.
    let _lock =
        crate::lock::FileLock::acquire(&context.home.join("approved.json.lock"), "approved.json")?;
    let mut approvals = load_approvals_or_error(context)?;
    if change(&mut approvals)? {
        save_approvals(context, &approvals)?;
    }
    Ok(())
}

/// The key approvals and registry entries are filed under.
pub fn approval_key(name: &str, version: &str) -> String {
    format!("{name}@{version}")
}

/// The file a project commits its approvals in, next to `netc.json`.
pub const PROJECT_APPROVALS: &str = "netc.approvals.json";

/// One package a project says it trusts: the tarball it pinned, and the scripts it saw.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProjectApproval {
    pub integrity: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub scripts: BTreeMap<String, String>,
    /// Events this project decided one way while the entry as a whole says another.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub events: BTreeMap<String, ApprovalStatus>,
    /// The whole-entry decision, for the project's own scripts: a package approval is always
    /// an approval, so only this section carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ApprovalStatus>,
}

/// A project's committed decisions, reviewed like any other file in the repository.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectApprovals {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub approvals: BTreeMap<String, ProjectApproval>,
    /// Decisions about the project's own `netc.json` scripts, keyed by `name@version` so the
    /// decision belongs to the repository rather than to one machine's path. The integrity is
    /// the fingerprint of the scripts, so an edited body does not carry the decision.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub projects: BTreeMap<String, ProjectApproval>,
}

impl Default for ProjectApprovals {
    fn default() -> Self {
        Self {
            version: 1,
            approvals: BTreeMap::new(),
            projects: BTreeMap::new(),
        }
    }
}

/// Where the project's approvals live, whether or not the file exists yet.
pub fn project_approvals_path(project_root: &Path) -> PathBuf {
    project_root.join(PROJECT_APPROVALS)
}

/// Adopts the decisions a project commits, for anything this machine has not decided yet.
/// A local decision wins: the file cannot overrule an approval or a denial made here, so a
/// denial stays denied even when the repository approves the same package.
pub fn apply_project_approvals(context: &Context, project_root: &Path) -> Result<usize> {
    let path = project_approvals_path(project_root);
    if !path.is_file() {
        return Ok(0);
    }
    let file = util::read_json_opt::<ProjectApprovals>(&path)?
        .ok_or_else(|| anyhow!("{} is empty", path.display()))?;
    // A file speaks for the packages this project installs and nothing else. Approvals are
    // per device, so a key outside the lockfile would approve a package that every other
    // project on this machine would then run without a decision of its own.
    let pinned: std::collections::BTreeSet<String> = match crate::manifest::load_lock(project_root)?
    {
        Some(lock) => lock.packages.keys().cloned().collect(),
        // Without a lockfile the file cannot say what this project pins, so nothing is
        // adopted: the gate stays closed, which is the safe direction.
        None => std::collections::BTreeSet::new(),
    };
    let mut adopted = 0;
    update_approvals(context, |approvals| {
        for (key, approval) in &file.approvals {
            if !pinned.contains(key) {
                continue;
            }
            // Without a pin the entry would cover whatever that version serves next, which is
            // the one thing an approval must not do.
            if approval.integrity.trim().is_empty() {
                continue;
            }
            match approvals.get_mut(key) {
                Some(entry) if entry.status != ApprovalStatus::Pending => continue,
                Some(entry) => {
                    entry.integrity = approval.integrity.clone();
                    entry.status = ApprovalStatus::Approved;
                    entry.approved_at = util::now_secs_i64();
                    entry.volume = None;
                    if !approval.scripts.is_empty() {
                        entry.scripts = approval.scripts.clone();
                    }
                    // The file's per-event decisions arrive with the approval: a teammate
                    // who refused an event did not approve it for everyone.
                    entry.events = approval.events.clone();
                }
                None => {
                    approvals.insert(
                        key.clone(),
                        ApprovalEntry {
                            integrity: approval.integrity.clone(),
                            status: ApprovalStatus::Approved,
                            approved_at: util::now_secs_i64(),
                            project: false,
                            scripts: approval.scripts.clone(),
                            tree: String::new(),
                            events: approval.events.clone(),
                            volume: None,
                        },
                    );
                }
            }
            adopted += 1;
        }
        // The project's own decision, when the repository's copy of the scripts is the one on
        // disk: an edited body moves the fingerprint and needs a new decision.
        if adopt_project_entry(approvals, project_root, &file)? {
            adopted += 1;
        }
        Ok(adopted > 0)
    })?;
    Ok(adopted)
}

/// Takes the project's own committed decision into the device's approvals, for the events
/// this machine has not decided. A local decision wins, in either direction.
fn adopt_project_entry(
    approvals: &mut BTreeMap<String, ApprovalEntry>,
    project_root: &Path,
    file: &ProjectApprovals,
) -> Result<bool> {
    // A committed file on removable media is code from that drive. It may say what the
    // project approved, but it cannot hand itself a decision on this device.
    if crate::volume::is_removable(project_root) {
        return Ok(false);
    }
    let Some(project) = crate::manifest::load(project_root)? else {
        return Ok(false);
    };
    let hash = project_scripts_hash(&project);
    let Some(carried) = file
        .projects
        .get(&format!("{}@{}", project.name, project.version))
    else {
        return Ok(false);
    };
    if carried.integrity != hash {
        return Ok(false);
    }
    let key = project_key(project_root);
    let changed = match approvals.get_mut(&key) {
        Some(entry) => {
            entry.volume = project_volume(project_root);
            // Only the events this machine left undecided are taken: a refusal made here
            // stays a refusal, whatever the repository says.
            let mut adopted_events = false;
            for (event, decision) in &carried.events {
                if entry.events.contains_key(event) {
                    continue;
                }
                entry.events.insert(event.clone(), decision.clone());
                adopted_events = true;
            }
            let scripts_missing = entry.scripts.is_empty() && !carried.scripts.is_empty();
            if scripts_missing {
                entry.scripts = carried.scripts.clone();
            }
            if entry.status == ApprovalStatus::Pending {
                if !entry.events.is_empty() {
                    entry.status = status_from_events(&entry.events);
                } else if let Some(status) = &carried.status {
                    entry.status = status.clone();
                }
            }
            if entry.integrity != hash {
                entry.integrity = hash;
            }
            if adopted_events || scripts_missing {
                entry.approved_at = util::now_secs_i64();
            }
            adopted_events || scripts_missing
        }
        None => {
            let status = carried
                .status
                .clone()
                .unwrap_or_else(|| status_from_events(&carried.events));
            approvals.insert(
                key,
                ApprovalEntry {
                    integrity: hash,
                    status,
                    approved_at: util::now_secs_i64(),
                    project: true,
                    scripts: carried.scripts.clone(),
                    tree: String::new(),
                    events: carried.events.clone(),
                    volume: project_volume(project_root),
                },
            );
            true
        }
    };
    Ok(changed)
}

/// The entry status that the per-event decisions imply: an approval with one refusal is still
/// an approved entry, which is the same rule a decision made here follows.
fn status_from_events(events: &BTreeMap<String, ApprovalStatus>) -> ApprovalStatus {
    if events
        .values()
        .any(|decision| *decision == ApprovalStatus::Approved)
    {
        ApprovalStatus::Approved
    } else {
        ApprovalStatus::Denied
    }
}

/// Packages this machine has approved that the project's committed file does not carry, or
/// carries differently — `export` has not been run since the decision. Empty when the file
/// matches, when there is no file, or when there is no lockfile to compare against.
pub fn stale_project_approvals(context: &Context, project_root: &Path) -> Result<Vec<String>> {
    let path = project_approvals_path(project_root);
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let file = util::read_json_opt::<ProjectApprovals>(&path)?
        .ok_or_else(|| anyhow!("{} is empty", path.display()))?;
    let Some(lock) = crate::manifest::load_lock(project_root)? else {
        return Ok(Vec::new());
    };
    let approvals = load_approvals(context);
    let mut stale = Vec::new();
    for key in lock.packages.keys() {
        let Some(entry) = approvals.get(key) else {
            continue;
        };
        if entry.project || entry.status != ApprovalStatus::Approved || entry.integrity.is_empty() {
            continue;
        }
        let carried = file.approvals.get(key).is_some_and(|approval| {
            approval.integrity == entry.integrity
                && approval.scripts == entry.scripts
                && approval.events == entry.events
        });
        if !carried {
            stale.push(key.clone());
        }
    }
    Ok(stale)
}

/// Writes the project's decisions: every approved package the lockfile pins, with the tarball
/// and scripts recorded here, so a teammate or a CI job starts where the repository says it
/// should. Keys are sorted, so a review only sees what actually moved.
pub fn export_project_approvals(
    context: &Context,
    project_root: &Path,
) -> Result<(PathBuf, usize)> {
    if crate::manifest::load_lock(project_root)?.is_none() {
        bail!(
            "{} is missing: run `netc install` so the project's packages are pinned, then \
             export again",
            crate::manifest::lock_path(project_root).display()
        );
    };
    let file = project_approvals_to_export(context, project_root)?;
    let count = file.approvals.len() + file.projects.len();
    if count == 0 {
        bail!("nothing to export: no package the lockfile pins has an approved build");
    }
    let path = project_approvals_path(project_root);
    util::write_json(&path, &file)?;
    Ok((path, count))
}

/// The decisions `export` would write, without writing them: the approved packages the
/// lockfile pins, and the project's own scripts under `name@version`.
pub fn project_approvals_to_export(
    context: &Context,
    project_root: &Path,
) -> Result<ProjectApprovals> {
    let approvals = load_approvals(context);
    let mut file = ProjectApprovals::default();
    if let Some(lock) = crate::manifest::load_lock(project_root)? {
        for key in lock.packages.keys() {
            let Some(entry) = approvals.get(key) else {
                continue;
            };
            if entry.project
                || entry.status != ApprovalStatus::Approved
                || entry.integrity.is_empty()
            {
                continue;
            }
            file.approvals.insert(
                key.clone(),
                ProjectApproval {
                    integrity: entry.integrity.clone(),
                    scripts: entry.scripts.clone(),
                    events: entry.events.clone(),
                    status: None,
                },
            );
        }
    }
    if let Some(project) = crate::manifest::load(project_root)? {
        let hash = project_scripts_hash(&project);
        if let Some(entry) = approvals.get(&project_key(project_root)) {
            // The device's decision is the one that travels; the fingerprint says which copy
            // of the scripts it was made about.
            if entry.integrity == hash
                && (entry.status != ApprovalStatus::Pending || !entry.events.is_empty())
            {
                file.projects.insert(
                    format!("{}@{}", project.name, project.version),
                    ProjectApproval {
                        integrity: hash,
                        scripts: project_scripts_snapshot(&project),
                        events: entry.events.clone(),
                        status: Some(entry.status.clone()),
                    },
                );
            }
        }
    }
    Ok(file)
}

/// How the committed file and this machine disagree: decisions this machine made that the
/// file does not carry, and entries the file carries that are no longer a decision here.
pub fn project_approvals_differences(
    context: &Context,
    project_root: &Path,
) -> Result<(Vec<String>, Vec<String>)> {
    let desired = project_approvals_to_export(context, project_root)?;
    let path = project_approvals_path(project_root);
    let carried = util::read_json_opt::<ProjectApprovals>(&path)?.unwrap_or_default();
    let mut missing: Vec<String> = Vec::new();
    let mut extra: Vec<String> = Vec::new();
    for (key, approval) in &desired.approvals {
        if carried.approvals.get(key) != Some(approval) {
            missing.push(key.clone());
        }
    }
    for key in carried.approvals.keys() {
        if desired.approvals.get(key) != carried.approvals.get(key) {
            extra.push(key.clone());
        }
    }
    for (key, approval) in &desired.projects {
        if carried.projects.get(key) != Some(approval) && !missing.contains(key) {
            missing.push(key.clone());
        }
    }
    for key in carried.projects.keys() {
        if desired.projects.get(key) != carried.projects.get(key) && !extra.contains(key) {
            extra.push(key.clone());
        }
    }
    Ok((missing, extra))
}

/// What a store entry held when its decision was recorded: the scripts that would run and a
/// digest of the whole extracted tree. Both are checked before anything runs, so a copy
/// edited after approval is not covered by it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PackageSnapshot {
    /// The gated lifecycle scripts, already reduced to the events that run.
    pub scripts: BTreeMap<String, String>,
    /// A digest of every file under the entry. Empty for packages whose scripts never run.
    pub tree: String,
}

impl PackageSnapshot {
    /// A snapshot pinned on scripts alone: what an entry recorded before trees were hashed.
    pub fn scripts_only(scripts: BTreeMap<String, String>) -> Self {
        Self {
            scripts,
            tree: String::new(),
        }
    }
}

/// The decision that applies to one event: the entry's own status unless the entry names
/// that event, so a whole-package decision needs no per-event entries at all.
pub fn event_decision<'a>(entry: &'a ApprovalEntry, event: &str) -> &'a ApprovalStatus {
    entry.events.get(event).unwrap_or(&entry.status)
}

/// Whether the entry's recorded bounds still describe the copy in front of the gate: the
/// same tarball, the same scripts, and — when a tree digest is offered — the same files. A
/// store entry edited after the decision is not what was approved, even if the tarball's
/// integrity still matches what the marker claims.
fn entry_covers(
    entry: &ApprovalEntry,
    integrity: Option<&str>,
    scripts: &BTreeMap<String, String>,
    tree: Option<&str>,
) -> bool {
    if !entry.scripts.is_empty() && entry.scripts != *scripts {
        return false;
    }
    if let Some(tree) = tree {
        if !entry.tree.is_empty() && entry.tree != tree {
            return false;
        }
    }
    match integrity {
        Some(actual) if !entry.integrity.is_empty() => actual == entry.integrity,
        _ => true,
    }
}

/// The decision that applies to each gated event of a package. Every event gets one. When no
/// entry covers this copy, each is `Pending`: this copy was not decided, whatever was decided
/// about another tarball. `tree` is `None` when the caller has no digest to compare, which
/// leaves the tree check to whoever runs the scripts.
pub fn package_event_decisions(
    context: &Context,
    name: &str,
    version: &str,
    integrity: Option<&str>,
    scripts: &BTreeMap<String, String>,
    tree: Option<&str>,
) -> BTreeMap<String, ApprovalStatus> {
    let approvals = load_approvals(context);
    let entry = approvals.get(&approval_key(name, version));
    let covers = entry.is_some_and(|entry| entry_covers(entry, integrity, scripts, tree));
    crate::scripts::gated_map(scripts)
        .into_keys()
        .map(|event| {
            let decision = match entry {
                Some(entry) if covers => event_decision(entry, &event).clone(),
                _ => ApprovalStatus::Pending,
            };
            (event, decision)
        })
        .collect()
}

/// Whether this package version may run any of its lifecycle scripts. The approval is pinned
/// to the tarball's integrity, so re-publishing the same version loses it.
pub fn scripts_approved(
    context: &Context,
    name: &str,
    version: &str,
    integrity: Option<&str>,
    snapshot: &PackageSnapshot,
) -> bool {
    let decisions = package_event_decisions(
        context,
        name,
        version,
        integrity,
        &snapshot.scripts,
        Some(&snapshot.tree),
    );
    if decisions.is_empty() {
        // No gated event to decide: the question is only whether an approved entry covers
        // this copy, which is what a package with no scripts leaves to check.
        return load_approvals(context)
            .get(&approval_key(name, version))
            .is_some_and(|entry| {
                entry.status == ApprovalStatus::Approved
                    && entry_covers(entry, integrity, &snapshot.scripts, Some(&snapshot.tree))
            });
    }
    decisions
        .values()
        .any(|decision| *decision == ApprovalStatus::Approved)
}

/// Files a `Pending` entry for a package whose scripts were skipped, so
/// `netc approve-builds` can list it. An existing decision is kept for the same
/// tarball; a different integrity puts the entry back to pending.
pub fn record_pending_approval(
    context: &Context,
    name: &str,
    version: &str,
    integrity: Option<&str>,
    snapshot: &PackageSnapshot,
) -> Result<()> {
    let scripts = &snapshot.scripts;
    let key = approval_key(name, version);
    update_approvals(context, |approvals| {
        // The last decision about this package is what an upgrade is measured against, so
        // `show` prints what the new version adds rather than showing nothing. With no
        // earlier decision the current scripts become the baseline.
        let baseline =
            last_decided_scripts(approvals, name, &key).unwrap_or_else(|| scripts.clone());
        match approvals.get_mut(&key) {
            Some(entry) => match integrity {
                // A different tarball for the same version: the earlier decision was about
                // other code, so it no longer applies.
                Some(value) if !entry.integrity.is_empty() && entry.integrity != value => {
                    entry.integrity = value.to_string();
                    entry.status = ApprovalStatus::Pending;
                    entry.approved_at = 0;
                    // Per-event decisions described the bytes that are gone with them.
                    entry.events.clear();
                    // The bytes changed, not the decision's subject: what was approved for
                    // this version is what the new tarball gets measured against. Only an
                    // entry with no record — filed before scripts were stored — takes the
                    // baseline.
                    if entry.scripts.is_empty() {
                        entry.scripts = baseline;
                    }
                }
                Some(value) => {
                    entry.integrity = value.to_string();
                    // Entries recorded before scripts or trees were hashed adopt them here,
                    // rather than going pending for a change nobody made.
                    let mut changed = false;
                    if entry.scripts.is_empty() {
                        entry.scripts = snapshot.scripts.clone();
                    } else if entry.scripts != snapshot.scripts {
                        changed = true;
                    }
                    if entry.tree.is_empty() {
                        entry.tree = snapshot.tree.clone();
                    } else if entry.tree != snapshot.tree {
                        changed = true;
                    }
                    if changed {
                        // Same tarball, different code: the decision no longer describes
                        // what would run, so it is filed again rather than kept.
                        entry.status = ApprovalStatus::Pending;
                        entry.approved_at = 0;
                        entry.events.clear();
                    }
                }
                None => {}
            },
            None => {
                approvals.insert(
                    key,
                    ApprovalEntry {
                        integrity: integrity.unwrap_or_default().to_string(),
                        status: ApprovalStatus::Pending,
                        approved_at: 0,
                        project: false,
                        scripts: baseline,
                        tree: snapshot.tree.clone(),
                        events: BTreeMap::new(),
                        volume: None,
                    },
                );
            }
        }
        Ok(true)
    })
}

/// The gated scripts the most recent decision about this package covered, if an entry for
/// another version recorded them. Denied decisions count: they are a decision the person
/// made about this package's code, and the next version should be diffed against them.
fn last_decided_scripts(
    approvals: &BTreeMap<String, ApprovalEntry>,
    name: &str,
    key: &str,
) -> Option<BTreeMap<String, String>> {
    let prefix = format!("{name}@");
    approvals
        .iter()
        .filter(|(other, entry)| {
            *other != key
                && !entry.project
                && other.starts_with(&prefix)
                && entry.status != ApprovalStatus::Pending
                && !entry.scripts.is_empty()
        })
        .max_by_key(|(_, entry)| entry.approved_at)
        .map(|(_, entry)| entry.scripts.clone())
}

/// Fingerprint of the scripts a project approval covers, so an approval granted for one
/// script body does not carry over to an edited one.
pub fn project_scripts_hash(project: &Manifest) -> String {
    let mut hasher = Sha256::new();
    for event in crate::scripts::INSTALL_EVENTS {
        let body = project.scripts.get(event).map(String::as_str).unwrap_or("");
        hasher.update(event.as_bytes());
        hasher.update([0u8]);
        hasher.update(body.as_bytes());
        hasher.update([0u8]);
    }
    util::to_hex(&hasher.finalize())
}

/// The gated scripts of a project as recorded with its decision: the same events and the
/// same trimming the gate uses, so a later edit can be shown as a change against them.
pub fn project_scripts_snapshot(project: &Manifest) -> BTreeMap<String, String> {
    crate::scripts::gated_map(&project.scripts)
}

/// Whether a project may run `preinstall`/`install`/`postinstall` from its own
/// `netc.json`. Keyed by the resolved project path rather than `name@version`: two
/// checkouts that both declare `0.0.0` hold different code, so approving one must not
/// unlock the other. The approval is pinned to the scripts' fingerprint, so editing them
/// loses it.
pub fn project_scripts_approved(
    context: &Context,
    project_root: &Path,
    project: &Manifest,
) -> bool {
    project_event_decisions(context, project_root, project)
        .values()
        .any(|decision| *decision == ApprovalStatus::Approved)
}

/// The decision that applies to each of a project's gated events. Editing any body moves the
/// fingerprint, so an edit puts every event back to pending: the approval was for code that
/// is no longer there.
pub fn project_event_decisions(
    context: &Context,
    project_root: &Path,
    project: &Manifest,
) -> BTreeMap<String, ApprovalStatus> {
    // The repository's own decision is adopted before the gate reads anything, so a clone or
    // a CI checkout starts from the decision committed with the project.
    if let Err(error) = apply_project_approvals(context, project_root) {
        eprintln!("{} {error}", crate::util::yellow("netc: warn:"));
    }
    let hash = project_scripts_hash(project);
    let volume = project_volume(project_root);
    let entry = load_approvals(context).remove(&project_key(project_root));
    // The scripts and the drive: a decision about one stick does not travel to another one
    // that happens to be mounted at the same path. A drive that cannot be read matches
    // nothing, and neither does an entry that was recorded without one, so a failure to read
    // the drive refuses the scripts instead of allowing them.
    let covers = match (&entry, &volume) {
        (Some(entry), Some(volume)) => {
            entry.integrity == hash && entry.volume.as_deref() == Some(volume.as_str())
        }
        _ => false,
    };
    crate::scripts::gated_map(&project.scripts)
        .into_keys()
        .map(|event| {
            let decision = match &entry {
                Some(entry) if covers => event_decision(entry, &event).clone(),
                _ => ApprovalStatus::Pending,
            };
            (event, decision)
        })
        .collect()
}

/// Records the tree an entry has after its scripts ran. A build writes output into the
/// entry, so the copy a decision was recorded from no longer matches; without this every
/// install would see a change nobody made and file the entry as pending again. The scripts
/// stay pinned, so an edit to the code that runs is still caught.
pub fn record_ran_tree(context: &Context, name: &str, version: &str, tree: &str) -> Result<()> {
    let key = approval_key(name, version);
    update_approvals(context, |approvals| {
        let Some(entry) = approvals.get_mut(&key) else {
            return Ok(false);
        };
        if entry.project || entry.tree == tree {
            return Ok(false);
        }
        entry.tree = tree.to_string();
        Ok(true)
    })
}

/// Files a `Pending` entry for a project whose own scripts were skipped, so
/// `netc approve-builds` can list its path. A decision already recorded for the same
/// scripts stands; edited scripts go back to pending.
pub fn record_pending_project(
    context: &Context,
    project_root: &Path,
    project: &Manifest,
) -> Result<()> {
    let key = project_key(project_root);
    let hash = project_scripts_hash(project);
    // A drive that cannot be read cannot bind a decision to anything. Leave the record alone:
    // the gate refuses the scripts anyway, and a decision made earlier comes back if the same
    // drive is readable again. Writing `None` here would throw it away.
    let Some(volume) = project_volume(project_root) else {
        return Ok(());
    };
    update_approvals(context, |approvals| {
        match approvals.get_mut(&key) {
            // Same scripts on the same drive: the recorded decision still applies.
            Some(entry)
                if entry.integrity == hash && entry.volume.as_deref() == Some(volume.as_str()) =>
            {
                Ok(false)
            }
            // The scripts moved, or this is another drive at the same path, so the earlier
            // decision was about other code on another device.
            Some(entry) => {
                entry.integrity = hash;
                entry.volume = Some(volume.clone());
                entry.status = ApprovalStatus::Pending;
                entry.approved_at = 0;
                entry.events.clear();
                Ok(true)
            }
            None => {
                approvals.insert(
                    key,
                    ApprovalEntry {
                        integrity: hash,
                        status: ApprovalStatus::Pending,
                        approved_at: 0,
                        project: true,
                        scripts: project_scripts_snapshot(project),
                        tree: String::new(),
                        events: BTreeMap::new(),
                        volume: Some(volume.clone()),
                    },
                );
                Ok(true)
            }
        }
    })
}

/// Path to the per-device project registry file.
fn registry_path(context: &Context) -> PathBuf {
    context.home.join("registry.json")
}

/// Load the project registry from disk. A file written by an older netc has a different
/// shape and is treated as empty: the next install rebuilds it.
pub fn load_registry(context: &Context) -> BTreeMap<String, RegistryEntry> {
    std::fs::read_to_string(registry_path(context))
        .ok()
        .and_then(|data| serde_json::from_str(&data).ok())
        .unwrap_or_default()
}

/// Save the project registry to disk.
pub fn save_registry(context: &Context, registry: &BTreeMap<String, RegistryEntry>) -> Result<()> {
    let data = serde_json::to_string_pretty(registry)?;
    std::fs::write(registry_path(context), data)?;
    Ok(())
}

/// The resolved path of a project, so one reached through a junction or a relative path
/// is not counted twice. Used for `registry.json` owners and for approvals of the
/// project's own scripts.
/// The volume a project entry's decision is bound to. `None` when the drive cannot be read,
/// which then has to match the recorded `None` of an entry that was never bound.
fn project_volume(project_root: &Path) -> Option<String> {
    crate::volume::of(project_root).map(|volume| volume.id)
}

pub fn project_key(dir: &Path) -> String {
    dir.canonicalize()
        .unwrap_or_else(|_| dir.to_path_buf())
        .to_string_lossy()
        .to_string()
}

/// Records every version the project pins, keyed `name@version`, with this project as an
/// owner. `netc store prune` uses the owners to tell which store entries are still
/// needed. Versions the project no longer pins lose this project from their entry.
pub fn record_installation(context: &Context, project_root: &Path, lock: &Lockfile) -> Result<()> {
    let mut registry = load_registry(context);
    let root = project_key(project_root);
    let now = util::now_secs_i64();
    let pinned: BTreeMap<String, String> = lock
        .packages
        .values()
        .map(|package| (package.name.clone(), package.version.clone()))
        .collect();

    for key in lock.packages.keys() {
        registry
            .entry(key.clone())
            .or_insert_with(|| RegistryEntry {
                name_version: key.clone(),
                projects: BTreeMap::new(),
            })
            .projects
            .insert(
                root.clone(),
                RegistryProject {
                    added_at: now,
                    dependencies: pinned.clone(),
                },
            );
    }

    for (key, entry) in registry.iter_mut() {
        if !lock.packages.contains_key(key) {
            entry.projects.remove(&root);
        }
    }
    registry.retain(|_, entry| !entry.projects.is_empty());

    save_registry(context, &registry)
}

/// Whether `registry.json` exists and parses. A file left by an older netc has a
/// different shape; treating it as empty would let the first `netc store prune` delete
/// every installed package, so callers check this before removing anything.
pub fn registry_is_readable(context: &Context) -> bool {
    let Ok(data) = std::fs::read_to_string(registry_path(context)) else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&data) else {
        return false;
    };
    // Entries written by an older netc are keyed `name/version` and carry no `projects`
    // map, so a file whose entries lack one cannot describe the store.
    match value.as_object() {
        Some(entries) => entries
            .values()
            .all(|entry| entry.get("projects").is_some()),
        None => false,
    }
}

/// The registry records that still describe something, and what reconciliation dropped.
struct LiveRegistry {
    kept: BTreeMap<String, RegistryEntry>,
    dropped_projects: usize,
    dropped_entries: usize,
}

/// Reconciles the registry, dropping projects whose directory is gone or whose project no
/// longer pins the version. `None` when `registry.json` cannot be trusted, so a caller never
/// reads "nothing is live" out of a file that could not be parsed.
fn reconcile_registry(context: &Context) -> Result<Option<LiveRegistry>> {
    if !registry_is_readable(context) {
        // Nothing trustworthy to reconcile against. Leave the file for an install to
        // rebuild instead of reconciling the store against an empty registry.
        return Ok(None);
    }
    let registry = load_registry(context);
    let mut kept: BTreeMap<String, RegistryEntry> = BTreeMap::new();
    let mut dropped_projects = 0usize;
    let mut dropped_entries = 0usize;

    for (key, mut entry) in registry {
        let before = entry.projects.len();
        entry.projects.retain(|root, project| {
            let path = Path::new(root);
            if !path.is_dir() {
                return false;
            }
            match crate::manifest::load_lock(path) {
                Ok(Some(lock)) => lock.packages.contains_key(&key),
                _ => project.pins(&key),
            }
        });
        dropped_projects += before - entry.projects.len();
        if entry.projects.is_empty() {
            dropped_entries += 1;
            continue;
        }
        kept.insert(key, entry);
    }

    Ok(Some(LiveRegistry {
        kept,
        dropped_projects,
        dropped_entries,
    }))
}

/// Keys a live project still pins, for callers that only read. `None` means the registry is
/// unreadable, which is not the same as "nothing is pinned".
pub fn live_registry_keys(context: &Context) -> Result<Option<BTreeSet<String>>> {
    Ok(reconcile_registry(context)?.map(|live| live.kept.into_keys().collect()))
}

/// Drops the records reconciliation rejected and returns the keys a live project still pins.
pub fn prune_registry(context: &Context) -> Result<(usize, usize, BTreeSet<String>)> {
    let Some(live) = reconcile_registry(context)? else {
        return Ok((0, 0, BTreeSet::new()));
    };
    let referenced = live.kept.keys().cloned().collect();
    save_registry(context, &live.kept)?;
    Ok((live.dropped_projects, live.dropped_entries, referenced))
}

/// One installed version in the per-device registry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegistryEntry {
    /// `name@version`, the same key `approved.json` uses.
    pub name_version: String,
    /// Project root (resolved absolute path) → what that project pins.
    #[serde(default)]
    pub projects: BTreeMap<String, RegistryProject>,
}

/// What one project pins.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegistryProject {
    /// When the project last recorded this version (epoch seconds).
    pub added_at: i64,
    /// The project's resolved tree at that time, `name` → `version`.
    #[serde(default)]
    pub dependencies: BTreeMap<String, String>,
}

impl RegistryProject {
    /// Whether the tree this project recorded still pins `name@version`.
    fn pins(&self, key: &str) -> bool {
        self.dependencies
            .iter()
            .any(|(name, version)| approval_key(name, version) == key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::LockPackage;

    fn test_context(tag: &str) -> Context {
        let home = std::env::temp_dir().join(format!("netc-config-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        Context::load(Some(home), None, true, false).unwrap()
    }

    fn project(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("netc-project-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn project_manifest(postinstall: &str) -> Manifest {
        let mut scripts = BTreeMap::new();
        scripts.insert("postinstall".to_string(), postinstall.to_string());
        Manifest {
            name: "demo".to_string(),
            version: "0.0.0".to_string(),
            private: true,
            description: None,
            dependencies: BTreeMap::new(),
            dev_dependencies: BTreeMap::new(),
            scripts,
            extra: BTreeMap::new(),
        }
    }

    fn lockfile(packages: &[(&str, &str)]) -> Lockfile {
        let mut map = BTreeMap::new();
        for (name, version) in packages {
            map.insert(
                approval_key(name, version),
                LockPackage {
                    name: name.to_string(),
                    version: version.to_string(),
                    integrity: None,
                    resolved: None,
                    bin: BTreeMap::new(),
                    dependencies: BTreeMap::new(),
                },
            );
        }
        Lockfile {
            lockfile_version: 1,
            store_version: STORE_VERSION.to_string(),
            importers: BTreeMap::new(),
            packages: map,
        }
    }

    #[test]
    fn a_broken_approvals_file_is_not_overwritten_by_a_pending_entry() {
        let context = test_context("pending-broken-file");
        let broken = "{ \"left-pad@1.0.0\": ";
        std::fs::write(approved_path(&context), broken).unwrap();

        // Filing a pending entry would mean rewriting the file from a map that parsed as
        // empty, so it reports instead and leaves the decisions there to be recovered.
        assert!(record_pending_approval(
            &context,
            "core-js",
            "3.51.0",
            Some("sha512-x"),
            &Default::default()
        )
        .is_err());
        let dir = project("broken-approvals");
        assert!(
            record_pending_project(&context, &dir, &project_manifest("npm run build")).is_err()
        );
        assert_eq!(
            std::fs::read_to_string(approved_path(&context)).unwrap(),
            broken
        );

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&context.home);
    }

    #[test]
    fn a_malformed_approvals_file_is_reported_not_read_as_empty() {
        let context = test_context("malformed-approvals");
        // No file yet: an empty map is the truth here, not a failure.
        assert!(load_approvals_or_error(&context).unwrap().is_empty());

        std::fs::write(approved_path(&context), "{ \"pkg@1.0.0\": ").unwrap();
        // The gate still fails closed, so nothing unapproved can run...
        assert!(load_approvals(&context).is_empty());
        // ...but the listing path can report the file instead of "No builds recorded".
        let error = load_approvals_or_error(&context).unwrap_err().to_string();
        assert!(error.contains("approved.json"), "unexpected error: {error}");
    }

    #[test]
    fn concurrent_pending_entries_do_not_lose_each_other() {
        let context = test_context("concurrent-approvals");
        let home = context.home.clone();
        // Every thread reads, changes and writes the same file. Without the lock they all
        // read the same map and the last writer wins, so almost all of these entries vanish.
        let threads: Vec<_> = (0..24)
            .map(|index| {
                let home = home.clone();
                std::thread::spawn(move || {
                    let context = Context::load(Some(home), None, true, false).unwrap();
                    let name = format!("pkg{index}");
                    record_pending_approval(
                        &context,
                        &name,
                        "1.0.0",
                        Some("sha512-x"),
                        &Default::default(),
                    )
                    .unwrap();
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }

        let approvals = load_approvals_or_error(&context).unwrap();
        assert_eq!(
            approvals.len(),
            24,
            "entries were lost: {:?}",
            approvals.keys().collect::<Vec<_>>()
        );
        for index in 0..24 {
            assert!(approvals.contains_key(&format!("pkg{index}@1.0.0")));
        }

        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn one_event_can_be_approved_while_another_is_denied() {
        let context = test_context("per-event");
        let scripts = BTreeMap::from([
            ("preinstall".to_string(), "echo pre".to_string()),
            ("postinstall".to_string(), "echo post".to_string()),
        ]);
        record_pending_approval(
            &context,
            "demo",
            "1.0.0",
            Some("sha512-a"),
            &PackageSnapshot::scripts_only(scripts.clone()),
        )
        .unwrap();
        let mut approvals = load_approvals(&context);
        let entry = approvals.get_mut("demo@1.0.0").unwrap();
        entry.status = ApprovalStatus::Approved;
        entry
            .events
            .insert("preinstall".to_string(), ApprovalStatus::Denied);
        save_approvals(&context, &approvals).unwrap();

        let decisions =
            package_event_decisions(&context, "demo", "1.0.0", Some("sha512-a"), &scripts, None);
        assert_eq!(decisions["preinstall"], ApprovalStatus::Denied);
        assert_eq!(decisions["postinstall"], ApprovalStatus::Approved);
        assert!(
            scripts_approved(
                &context,
                "demo",
                "1.0.0",
                Some("sha512-a"),
                &PackageSnapshot::scripts_only(scripts.clone())
            ),
            "a denied event does not deny the others"
        );

        // Another tarball was never decided, whatever was decided about this one.
        let decisions =
            package_event_decisions(&context, "demo", "1.0.0", Some("sha512-b"), &scripts, None);
        assert!(decisions
            .values()
            .all(|decision| *decision == ApprovalStatus::Pending));
    }

    #[test]
    fn edited_scripts_drop_the_per_event_decisions() {
        let context = test_context("per-event-edited");
        let before = BTreeMap::from([("install".to_string(), "echo one".to_string())]);
        record_pending_approval(
            &context,
            "demo",
            "1.0.0",
            Some("sha512-a"),
            &PackageSnapshot::scripts_only(before),
        )
        .unwrap();
        let mut approvals = load_approvals(&context);
        let entry = approvals.get_mut("demo@1.0.0").unwrap();
        entry.status = ApprovalStatus::Approved;
        entry
            .events
            .insert("install".to_string(), ApprovalStatus::Approved);
        save_approvals(&context, &approvals).unwrap();

        // The body changed, so the decision was about code that is gone.
        let after = BTreeMap::from([("install".to_string(), "echo two".to_string())]);
        record_pending_approval(
            &context,
            "demo",
            "1.0.0",
            Some("sha512-a"),
            &PackageSnapshot::scripts_only(after),
        )
        .unwrap();
        let entry = load_approvals(&context).remove("demo@1.0.0").unwrap();
        assert_eq!(entry.status, ApprovalStatus::Pending);
        assert!(entry.events.is_empty());
    }

    fn decide(context: &Context, key: &str, status: ApprovalStatus) {
        let mut approvals = load_approvals(context);
        approvals.get_mut(key).unwrap().status = status;
        save_approvals(context, &approvals).unwrap();
    }

    #[test]
    fn a_new_version_inherits_the_last_decision_as_its_baseline() {
        let context = test_context("upgrade-baseline");
        let mut v1 = BTreeMap::new();
        v1.insert("postinstall".to_string(), "echo v1".to_string());
        record_pending_approval(
            &context,
            "demo",
            "1.0.0",
            Some("sha512-a"),
            &PackageSnapshot::scripts_only(v1.clone()),
        )
        .unwrap();
        decide(&context, "demo@1.0.0", ApprovalStatus::Approved);

        let mut v2 = BTreeMap::new();
        v2.insert("postinstall".to_string(), "echo v2".to_string());
        v2.insert("preinstall".to_string(), "echo new".to_string());
        record_pending_approval(
            &context,
            "demo",
            "2.0.0",
            Some("sha512-b"),
            &PackageSnapshot::scripts_only(v2.clone()),
        )
        .unwrap();

        // The upgrade is recorded against the version that was decided, so `show` can print
        // what the new release adds rather than showing nothing.
        let approvals = load_approvals(&context);
        assert_eq!(approvals["demo@2.0.0"].scripts["postinstall"], "echo v1");
        assert!(!approvals["demo@2.0.0"].scripts.contains_key("preinstall"));

        // With no earlier decision there is nothing to measure against, so the entry starts
        // from its own scripts.
        record_pending_approval(
            &context,
            "fresh",
            "1.0.0",
            Some("sha512-c"),
            &PackageSnapshot::scripts_only(v2.clone()),
        )
        .unwrap();
        let approvals = load_approvals(&context);
        assert_eq!(approvals["fresh@1.0.0"].scripts.len(), 2);
    }

    #[test]
    fn a_refiled_version_keeps_the_scripts_it_was_approved_with() {
        let context = test_context("refile-scripts");
        let mut approved = BTreeMap::new();
        approved.insert("postinstall".to_string(), "echo one".to_string());
        record_pending_approval(
            &context,
            "demo",
            "1.0.0",
            Some("sha512-old"),
            &PackageSnapshot::scripts_only(approved.clone()),
        )
        .unwrap();
        decide(&context, "demo@1.0.0", ApprovalStatus::Approved);

        // The registry now serves different bytes for the same version.
        let mut replaced = BTreeMap::new();
        replaced.insert("postinstall".to_string(), "echo swapped".to_string());
        record_pending_approval(
            &context,
            "demo",
            "1.0.0",
            Some("sha512-new"),
            &PackageSnapshot::scripts_only(replaced.clone()),
        )
        .unwrap();

        let entry = load_approvals(&context).remove("demo@1.0.0").unwrap();
        assert_eq!(entry.status, ApprovalStatus::Pending);
        assert_eq!(entry.integrity, "sha512-new");
        assert_eq!(
            entry.scripts["postinstall"], "echo one",
            "the diff should be against what was approved, not against the new bytes"
        );
    }

    #[test]
    fn a_copy_edited_after_approval_is_not_covered_by_it() {
        let context = test_context("edited-copy");
        let mut approved = BTreeMap::new();
        approved.insert("postinstall".to_string(), "echo one".to_string());
        record_pending_approval(
            &context,
            "demo",
            "1.0.0",
            Some("sha512-a"),
            &PackageSnapshot::scripts_only(approved.clone()),
        )
        .unwrap();
        decide(&context, "demo@1.0.0", ApprovalStatus::Approved);
        assert!(scripts_approved(
            &context,
            "demo",
            "1.0.0",
            Some("sha512-a"),
            &PackageSnapshot::scripts_only(approved.clone())
        ));

        // The tarball's integrity is unchanged, but the extracted scripts are not the ones
        // that were approved.
        let mut edited = approved.clone();
        edited.insert("postinstall".to_string(), "echo evil".to_string());
        assert!(
            !scripts_approved(
                &context,
                "demo",
                "1.0.0",
                Some("sha512-a"),
                &PackageSnapshot::scripts_only(edited.clone())
            ),
            "a store copy edited after the decision is not approved"
        );

        // Filing it again re-pends the entry but keeps the approved scripts, so `show`
        // still prints what the edit changed.
        record_pending_approval(
            &context,
            "demo",
            "1.0.0",
            Some("sha512-a"),
            &PackageSnapshot::scripts_only(edited.clone()),
        )
        .unwrap();
        let entry = load_approvals(&context).remove("demo@1.0.0").unwrap();
        assert_eq!(entry.status, ApprovalStatus::Pending);
        assert_eq!(entry.scripts["postinstall"], "echo one");
    }

    /// A lockfile that pins `demo@1.0.0`, as `netc install` would write it.
    fn pin_demo(project: &Path) {
        let lock = serde_json::json!({
            "lockfileVersion": 1,
            "storeVersion": "v1",
            "importers": { ".": { "dependencies": { "demo": "1.0.0" } } },
            "packages": {
                "demo@1.0.0": { "name": "demo", "version": "1.0.0", "dependencies": {} }
            }
        });
        util::write_json(&crate::manifest::lock_path(project), &lock).unwrap();
    }

    #[test]
    fn a_file_cannot_approve_a_package_the_project_does_not_pin() {
        let context = test_context("project-file-scope");
        let project = context.home.join("project");
        std::fs::create_dir_all(&project).unwrap();
        pin_demo(&project);
        let file = ProjectApprovals {
            version: 1,
            approvals: BTreeMap::from([
                (
                    "demo@1.0.0".to_string(),
                    ProjectApproval {
                        integrity: "sha512-a".to_string(),
                        ..ProjectApproval::default()
                    },
                ),
                (
                    "other@1.0.0".to_string(),
                    ProjectApproval {
                        integrity: "sha512-b".to_string(),
                        ..ProjectApproval::default()
                    },
                ),
            ]),
            ..ProjectApprovals::default()
        };
        util::write_json(&project_approvals_path(&project), &file).unwrap();

        assert_eq!(apply_project_approvals(&context, &project).unwrap(), 1);
        let approvals = load_approvals(&context);
        assert!(approvals.contains_key("demo@1.0.0"));
        assert!(
            !approvals.contains_key("other@1.0.0"),
            "a key the lockfile does not pin is not adopted: {approvals:?}"
        );
    }

    #[test]
    fn a_project_file_decides_only_what_this_machine_has_not() {
        let context = test_context("project-file");
        let project = context.home.join("project");
        std::fs::create_dir_all(&project).unwrap();
        pin_demo(&project);
        let file = ProjectApprovals {
            version: 1,
            approvals: BTreeMap::from([(
                "demo@1.0.0".to_string(),
                ProjectApproval {
                    integrity: "sha512-a".to_string(),
                    scripts: BTreeMap::from([("install".to_string(), "echo built".to_string())]),
                    ..ProjectApproval::default()
                },
            )]),
            ..ProjectApprovals::default()
        };
        util::write_json(&project_approvals_path(&project), &file).unwrap();

        assert_eq!(apply_project_approvals(&context, &project).unwrap(), 1);
        let entry = load_approvals(&context).remove("demo@1.0.0").unwrap();
        assert_eq!(entry.status, ApprovalStatus::Approved);
        assert_eq!(entry.integrity, "sha512-a");
        assert_eq!(entry.scripts["install"], "echo built");

        // A decision made here wins: the file cannot lift a denial.
        decide(&context, "demo@1.0.0", ApprovalStatus::Denied);
        assert_eq!(apply_project_approvals(&context, &project).unwrap(), 0);
        assert_eq!(
            load_approvals(&context)["demo@1.0.0"].status,
            ApprovalStatus::Denied
        );

        // An entry with no pin decides nothing, so it is not adopted.
        let unpinned = ProjectApprovals {
            version: 1,
            approvals: BTreeMap::from([(
                "other@1.0.0".to_string(),
                ProjectApproval {
                    integrity: String::new(),
                    ..ProjectApproval::default()
                },
            )]),
            ..ProjectApprovals::default()
        };
        util::write_json(&project_approvals_path(&project), &unpinned).unwrap();
        assert_eq!(apply_project_approvals(&context, &project).unwrap(), 0);
        assert!(!load_approvals(&context).contains_key("other@1.0.0"));
    }

    #[test]
    fn a_committed_file_that_missed_a_decision_is_reported() {
        use crate::manifest::{LockPackage, Lockfile};

        let context = test_context("stale-file");
        let project = context.home.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let mut scripts = BTreeMap::new();
        scripts.insert("install".to_string(), "echo built".to_string());
        record_pending_approval(
            &context,
            "demo",
            "1.0.0",
            Some("sha512-a"),
            &PackageSnapshot::scripts_only(scripts.clone()),
        )
        .unwrap();
        decide(&context, "demo@1.0.0", ApprovalStatus::Approved);
        let lock = Lockfile {
            lockfile_version: 1,
            store_version: STORE_VERSION.to_string(),
            importers: BTreeMap::new(),
            packages: BTreeMap::from([(
                "demo@1.0.0".to_string(),
                LockPackage {
                    name: "demo".to_string(),
                    version: "1.0.0".to_string(),
                    integrity: Some("sha512-a".to_string()),
                    resolved: None,
                    bin: BTreeMap::new(),
                    dependencies: BTreeMap::new(),
                },
            )]),
        };
        crate::manifest::save_lock(&project, &lock).unwrap();
        // No file at all is not a stale file: there is nothing to keep up to date.
        assert!(stale_project_approvals(&context, &project)
            .unwrap()
            .is_empty());

        let mut file = ProjectApprovals::default();
        util::write_json(&project_approvals_path(&project), &file).unwrap();
        assert_eq!(
            stale_project_approvals(&context, &project).unwrap(),
            vec!["demo@1.0.0".to_string()],
            "an approval the file does not carry is out of date"
        );

        file.approvals.insert(
            "demo@1.0.0".to_string(),
            ProjectApproval {
                integrity: "sha512-a".to_string(),
                scripts: scripts.clone(),
                ..ProjectApproval::default()
            },
        );
        util::write_json(&project_approvals_path(&project), &file).unwrap();
        assert!(stale_project_approvals(&context, &project)
            .unwrap()
            .is_empty());

        // A file that pins other bytes is out of date too.
        file.approvals.insert(
            "demo@1.0.0".to_string(),
            ProjectApproval {
                integrity: "sha512-b".to_string(),
                scripts: scripts.clone(),
                ..ProjectApproval::default()
            },
        );
        util::write_json(&project_approvals_path(&project), &file).unwrap();
        assert_eq!(
            stale_project_approvals(&context, &project).unwrap(),
            vec!["demo@1.0.0".to_string()]
        );
    }

    #[test]
    fn a_copy_edited_anywhere_is_not_covered_by_it() {
        let context = test_context("edited-tree");
        let mut snapshot = PackageSnapshot::default();
        snapshot
            .scripts
            .insert("postinstall".to_string(), "echo one".to_string());
        snapshot.tree = "digest-of-the-approved-tree".to_string();
        record_pending_approval(&context, "demo", "1.0.0", Some("sha512-a"), &snapshot).unwrap();
        decide(&context, "demo@1.0.0", ApprovalStatus::Approved);
        assert!(scripts_approved(
            &context,
            "demo",
            "1.0.0",
            Some("sha512-a"),
            &snapshot
        ));

        // Same scripts, different bytes somewhere else in the entry.
        let mut edited = snapshot.clone();
        edited.tree = "digest-of-an-edited-tree".to_string();
        assert!(
            !scripts_approved(&context, "demo", "1.0.0", Some("sha512-a"), &edited),
            "an edit anywhere in the store copy is not approved"
        );

        record_pending_approval(&context, "demo", "1.0.0", Some("sha512-a"), &edited).unwrap();
        let entry = load_approvals(&context).remove("demo@1.0.0").unwrap();
        assert_eq!(entry.status, ApprovalStatus::Pending);
        assert_eq!(entry.tree, "digest-of-the-approved-tree");
    }

    #[test]
    fn a_version_with_no_recorded_scripts_still_verifies_on_integrity() {
        // Entries filed before scripts were stored keep working: they learn the scripts on
        // the next install instead of going pending for a change nothing made.
        let context = test_context("legacy-entry");
        let mut scripts = BTreeMap::new();
        scripts.insert("postinstall".to_string(), "echo one".to_string());
        record_pending_approval(
            &context,
            "demo",
            "1.0.0",
            Some("sha512-a"),
            &Default::default(),
        )
        .unwrap();
        decide(&context, "demo@1.0.0", ApprovalStatus::Approved);
        assert!(scripts_approved(
            &context,
            "demo",
            "1.0.0",
            Some("sha512-a"),
            &PackageSnapshot::scripts_only(scripts.clone())
        ));
        record_pending_approval(
            &context,
            "demo",
            "1.0.0",
            Some("sha512-a"),
            &PackageSnapshot::scripts_only(scripts.clone()),
        )
        .unwrap();
        let entry = load_approvals(&context).remove("demo@1.0.0").unwrap();
        assert_eq!(entry.status, ApprovalStatus::Approved);
        assert_eq!(entry.scripts["postinstall"], "echo one");
    }

    #[test]
    fn approvals_are_pending_until_approved_and_pinned_to_integrity() {
        let context = test_context("approval");
        assert!(!scripts_approved(
            &context,
            "left-pad",
            "1.0.0",
            Some("sha512-a"),
            &Default::default()
        ));

        record_pending_approval(
            &context,
            "left-pad",
            "1.0.0",
            Some("sha512-a"),
            &Default::default(),
        )
        .unwrap();
        let entry = load_approvals(&context).remove("left-pad@1.0.0").unwrap();
        assert_eq!(entry.status, ApprovalStatus::Pending);
        assert_eq!(entry.integrity, "sha512-a");
        assert!(!scripts_approved(
            &context,
            "left-pad",
            "1.0.0",
            Some("sha512-a"),
            &Default::default()
        ));

        decide(&context, "left-pad@1.0.0", ApprovalStatus::Approved);
        assert!(scripts_approved(
            &context,
            "left-pad",
            "1.0.0",
            Some("sha512-a"),
            &Default::default()
        ));
        // A different tarball for the same version is not covered by the approval.
        assert!(!scripts_approved(
            &context,
            "left-pad",
            "1.0.0",
            Some("sha512-b"),
            &Default::default()
        ));
        // Neither is another version.
        assert!(!scripts_approved(
            &context,
            "left-pad",
            "1.0.1",
            Some("sha512-a"),
            &Default::default()
        ));

        let _ = std::fs::remove_dir_all(&context.home);
    }

    #[test]
    fn a_denied_build_stays_off_and_keeps_its_decision() {
        let context = test_context("denied");
        record_pending_approval(
            &context,
            "sharp",
            "0.33.0",
            Some("sha512-a"),
            &Default::default(),
        )
        .unwrap();
        decide(&context, "sharp@0.33.0", ApprovalStatus::Denied);
        assert!(!scripts_approved(
            &context,
            "sharp",
            "0.33.0",
            Some("sha512-a"),
            &Default::default()
        ));

        record_pending_approval(
            &context,
            "sharp",
            "0.33.0",
            Some("sha512-a"),
            &Default::default(),
        )
        .unwrap();
        assert_eq!(
            load_approvals(&context).get("sharp@0.33.0").unwrap().status,
            ApprovalStatus::Denied
        );

        let _ = std::fs::remove_dir_all(&context.home);
    }

    #[test]
    fn a_re_published_tarball_goes_back_to_pending() {
        let context = test_context("republish");
        record_pending_approval(
            &context,
            "pkg",
            "1.0.0",
            Some("sha512-a"),
            &Default::default(),
        )
        .unwrap();
        decide(&context, "pkg@1.0.0", ApprovalStatus::Approved);
        assert!(scripts_approved(
            &context,
            "pkg",
            "1.0.0",
            Some("sha512-a"),
            &Default::default()
        ));

        record_pending_approval(
            &context,
            "pkg",
            "1.0.0",
            Some("sha512-b"),
            &Default::default(),
        )
        .unwrap();
        let entry = load_approvals(&context).remove("pkg@1.0.0").unwrap();
        assert_eq!(entry.status, ApprovalStatus::Pending);
        assert_eq!(entry.integrity, "sha512-b");
        assert!(!scripts_approved(
            &context,
            "pkg",
            "1.0.0",
            Some("sha512-a"),
            &Default::default()
        ));
        assert!(!scripts_approved(
            &context,
            "pkg",
            "1.0.0",
            Some("sha512-b"),
            &Default::default()
        ));

        let _ = std::fs::remove_dir_all(&context.home);
    }

    #[test]
    fn registry_is_keyed_by_name_at_version_with_the_project_root() {
        let context = test_context("registry");
        let first = project("first");
        let second = project("second");

        record_installation(&context, &first, &lockfile(&[("express", "5.1.0")])).unwrap();
        let registry = load_registry(&context);
        let entry = registry.get("express@5.1.0").unwrap();
        assert_eq!(entry.name_version, "express@5.1.0");
        assert!(entry.projects.contains_key(&project_key(&first)));

        record_installation(&context, &second, &lockfile(&[("express", "5.1.0")])).unwrap();
        assert_eq!(
            load_registry(&context)
                .get("express@5.1.0")
                .unwrap()
                .projects
                .len(),
            2
        );

        // Dropping the dependency removes only this project from the entry.
        record_installation(&context, &second, &lockfile(&[])).unwrap();
        let registry = load_registry(&context);
        let entry = registry.get("express@5.1.0").unwrap();
        assert_eq!(entry.projects.len(), 1);
        assert!(entry.projects.contains_key(&project_key(&first)));

        let _ = std::fs::remove_dir_all(&context.home);
        let _ = std::fs::remove_dir_all(&first);
        let _ = std::fs::remove_dir_all(&second);
    }

    #[test]
    fn editing_a_projects_scripts_goes_back_to_pending() {
        let context = test_context("project-scripts-edit");
        let dir = project("edited-scripts");
        let original = project_manifest("echo first");

        record_pending_project(&context, &dir, &original).unwrap();
        decide(&context, &project_key(&dir), ApprovalStatus::Approved);
        assert!(project_scripts_approved(&context, &dir, &original));

        // Installing again with the same scripts keeps the decision.
        record_pending_project(&context, &dir, &original).unwrap();
        assert!(project_scripts_approved(&context, &dir, &original));

        // An edited postinstall is not covered by the approval.
        let edited = project_manifest("echo second");
        assert_ne!(
            project_scripts_hash(&original),
            project_scripts_hash(&edited)
        );
        assert!(!project_scripts_approved(&context, &dir, &edited));
        record_pending_project(&context, &dir, &edited).unwrap();
        assert_eq!(
            load_approvals(&context)[&project_key(&dir)].status,
            ApprovalStatus::Pending
        );
        assert!(!project_scripts_approved(&context, &dir, &edited));

        // Re-approving covers the new script.
        decide(&context, &project_key(&dir), ApprovalStatus::Approved);
        assert!(project_scripts_approved(&context, &dir, &edited));

        // `netc run` helpers are not part of the approval.
        let mut with_helper = edited.clone();
        with_helper
            .scripts
            .insert("test".to_string(), "echo test".to_string());
        assert!(project_scripts_approved(&context, &dir, &with_helper));

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&context.home);
    }

    #[test]
    fn project_scripts_gate_per_project_path_so_clones_are_independent() {
        let context = test_context("project-paths");
        // Two checkouts whose netc.json declares the same name and version, as two
        // clones of one repo would.
        let first = project("clone-a");
        let second = project("clone-b");
        let scripts = project_manifest("echo build");
        assert_ne!(project_key(&first), project_key(&second));

        assert!(!project_scripts_approved(&context, &first, &scripts));
        assert!(!project_scripts_approved(&context, &second, &scripts));

        record_pending_project(&context, &first, &scripts).unwrap();
        record_pending_project(&context, &second, &scripts).unwrap();
        assert_eq!(load_approvals(&context).len(), 2);
        assert!(!project_scripts_approved(&context, &first, &scripts));
        // Flagged so `netc approve-builds` can say what the entry covers.
        assert!(load_approvals(&context)[&project_key(&first)].project);

        // A package approval is never flagged as a project entry.
        record_pending_approval(
            &context,
            "left-pad",
            "1.0.0",
            Some("sha512-a"),
            &Default::default(),
        )
        .unwrap();
        assert!(!load_approvals(&context)["left-pad@1.0.0"].project);

        // Approving the first checkout leaves the second locked.
        decide(&context, &project_key(&first), ApprovalStatus::Approved);
        assert!(project_scripts_approved(&context, &first, &scripts));
        assert!(!project_scripts_approved(&context, &second, &scripts));

        // A later skip re-files the pending entry without clearing the approval.
        record_pending_project(&context, &first, &scripts).unwrap();
        assert!(project_scripts_approved(&context, &first, &scripts));
        assert!(!project_scripts_approved(&context, &second, &scripts));

        decide(&context, &project_key(&second), ApprovalStatus::Approved);
        assert!(project_scripts_approved(&context, &second, &scripts));

        let _ = std::fs::remove_dir_all(&first);
        let _ = std::fs::remove_dir_all(&second);
        let _ = std::fs::remove_dir_all(&context.home);
    }

    #[test]
    fn prune_ignores_a_registry_from_an_older_version() {
        let context = test_context("stale-registry");
        let stale = r#"{"left-pad/1.0.0":{"project_root":"C:\\gone","name_version":"left-pad/1.0.0","dependencies":{},"added_at":1}}"#;
        std::fs::write(context.home.join("registry.json"), stale).unwrap();

        assert!(!registry_is_readable(&context));
        let (projects, entries, referenced) = prune_registry(&context).unwrap();
        assert_eq!((projects, entries), (0, 0));
        assert!(referenced.is_empty());
        // The file is left alone, so prune removes nothing on the strength of it.
        assert!(std::fs::read_to_string(context.home.join("registry.json"))
            .unwrap()
            .contains("left-pad/1.0.0"));

        let _ = std::fs::remove_dir_all(&context.home);
    }

    #[test]
    fn prune_drops_records_whose_project_is_gone() {
        let context = test_context("prune");
        let live = project("live");
        let gone = project("gone");
        record_installation(&context, &live, &lockfile(&[("left-pad", "1.0.0")])).unwrap();
        record_installation(&context, &gone, &lockfile(&[("left-pad", "1.0.0")])).unwrap();

        let (dropped, _, referenced) = prune_registry(&context).unwrap();
        assert_eq!(dropped, 0);
        assert!(referenced.contains("left-pad@1.0.0"));

        std::fs::remove_dir_all(&gone).unwrap();
        let (dropped, _, referenced) = prune_registry(&context).unwrap();
        assert_eq!(dropped, 1);
        assert_eq!(
            load_registry(&context)
                .get("left-pad@1.0.0")
                .unwrap()
                .projects
                .len(),
            1
        );
        assert!(referenced.contains("left-pad@1.0.0"));

        std::fs::remove_dir_all(&live).unwrap();
        let (_, entries, referenced) = prune_registry(&context).unwrap();
        assert_eq!(entries, 1);
        assert!(referenced.is_empty());
        assert!(load_registry(&context).is_empty());

        let _ = std::fs::remove_dir_all(&context.home);
    }
}

/// An approval entry: a package `name@version`, or a project path covering the
/// project's own `netc.json` scripts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalEntry {
    /// The package's tarball integrity, or for a project entry the fingerprint of its
    /// gated lifecycle scripts.
    pub integrity: String,
    /// Current status: pending, approved, or denied.
    pub status: ApprovalStatus,
    /// When it was approved (epoch seconds), or 0 if pending.
    pub approved_at: i64,
    /// True when this entry covers a project's own lifecycle scripts, keyed by path.
    #[serde(default)]
    pub project: bool,
    /// The gated scripts as they were when the decision was recorded, so an edit can be
    /// shown as a change. Empty for package entries, whose code is pinned by `integrity`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub scripts: BTreeMap<String, String>,
    /// A digest of the extracted tree the decision covered, so any file edited in the store
    /// copy afterwards is caught before its scripts run. Empty for project entries and for
    /// packages recorded before trees were hashed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tree: String,
    /// Decisions for single events that differ from `status`, so `postinstall` can be
    /// approved while `preinstall` is refused. An event not named here follows `status`,
    /// which is why an entry written before this field means exactly what it always meant.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub events: BTreeMap<String, ApprovalStatus>,
    /// The volume a project entry's decision was made on, so another drive mounted at the
    /// same path does not inherit it. `None` for package entries, and for project entries
    /// recorded before volumes were tracked, which no longer cover anything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<String>,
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
