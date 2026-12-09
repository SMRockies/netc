//! High level operations: add/remove packages in a project, install from the
//! manifest, and manage globally installed tools.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};

use crate::config::{self, Context, STORE_VERSION};
use crate::link::{self, LinkMode};
use crate::manifest::{self, GlobalTool, Importer, LockPackage, Lockfile, Manifest, ProjectState};
use crate::registry;
use crate::scripts;
use crate::shim;
use crate::store::{self, EnsureOptions, InstalledPackage};
use crate::util;

#[derive(Debug, Clone)]
pub struct ParsedSpec {
    pub name: String,
    pub range: String,
}

impl PartialEq for ParsedSpec {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name && self.range == other.range
    }
}
impl Eq for ParsedSpec {}

pub fn parse_spec(spec: &str) -> Result<ParsedSpec> {
    let spec = spec.trim();
    if spec.is_empty() {
        bail!("empty package name");
    }
    if spec == "@" {
        bail!("invalid package spec \"{spec}\"");
    }
    if let Some(rest) = spec.strip_prefix('@') {
        return match rest.find('@') {
            Some(index) => {
                let (name, range) = rest.split_at(index);
                if name.is_empty() || !name.contains('/') {
                    bail!("invalid package spec \"{spec}\"");
                }
                let range = range.strip_prefix('@').unwrap_or(range);
                let range = if range.trim().is_empty() {
                    "latest".to_string()
                } else {
                    range.to_string()
                };
                Ok(ParsedSpec {
                    name: format!("@{name}"),
                    range,
                })
            }
            None => {
                if !rest.contains('/') {
                    bail!("invalid package spec \"{spec}\"");
                }
                Ok(ParsedSpec {
                    name: spec.to_string(),
                    range: "latest".to_string(),
                })
            }
        };
    }
    match spec.find('@') {
        Some(index) => {
            let (name, range) = spec.split_at(index);
            if name.is_empty() {
                bail!("invalid package spec \"{spec}\"");
            }
            let range = range.strip_prefix('@').unwrap_or(range);
            let range = if range.trim().is_empty() {
                "latest".to_string()
            } else {
                range.to_string()
            };
            Ok(ParsedSpec {
                name: name.to_string(),
                range,
            })
        }
        None => Ok(ParsedSpec {
            name: spec.to_string(),
            range: "latest".to_string(),
        }),
    }
}

pub struct AddedRoot {
    pub name: String,
    pub version: String,
    #[allow(dead_code)]
    pub range: String,
    pub cached: bool,
    pub mode: LinkMode,
    pub bins: Vec<String>,
}

pub struct InstalledRoot {
    pub name: String,
    pub version: String,
    pub cached: bool,
    #[allow(dead_code)]
    pub mode: LinkMode,
}

pub struct AddedGlobal {
    pub name: String,
    pub version: String,
    pub cached: bool,
    pub bins: Vec<String>,
}

fn link_root(
    context: &Context,
    project_dir: &Path,
    installed: &InstalledPackage,
    copy: bool,
    state: &mut ProjectState,
) -> Result<(LinkMode, Vec<String>)> {
    let link_path = project_dir
        .join("node_modules")
        .join(installed.name.split('/').collect::<PathBuf>());
    let mode = link::create_dir_link(&link_path, &installed.dir, copy)?;
    match mode {
        LinkMode::Copy => context.stats.copied.set(context.stats.copied.get() + 1),
        _ => context.stats.linked.set(context.stats.linked.get() + 1),
    }

    let bin_dir = project_dir.join("node_modules").join(".bin");
    let mut bins = Vec::new();
    for (bin_name, relative) in &installed.meta.bin {
        let script = installed.dir.join(relative.trim_start_matches("./"));
        let script_path = util::relative_or_absolute(&bin_dir, &script);
        shim::write_shim(&bin_dir, bin_name, &script_path)?;
        state.bins.insert(bin_name.clone(), installed.name.clone());
        bins.push(bin_name.clone());
    }

    state.links.insert(
        installed.name.clone(),
        manifest::LinkRecord {
            version: installed.version.clone(),
            target: installed.dir.display().to_string(),
            mode: mode.as_str().to_string(),
        },
    );

    Ok((mode, bins))
}

/// Adds packages to the project and links them to the shared store.
pub fn add_packages(
    context: &Context,
    dir: &Path,
    specs: &[String],
    dev: bool,
    copy: bool,
) -> Result<Vec<AddedRoot>> {
    let mut project = manifest::ensure(dir)?;
    let lock = manifest::load_lock(dir)?;
    let mut state = manifest::load_state(dir)?;
    let mut added = Vec::new();

    for spec in specs {
        let parsed = parse_spec(spec)?;
        let (version, meta) = registry::resolve(context, &parsed.name, &parsed.range)?;
        if let Some(deprecated) = &meta.deprecated {
            eprintln!(
                "{} {}@{} is deprecated: {deprecated}",
                util::yellow("netc: warn:"),
                parsed.name,
                version
            );
        }

        let options = EnsureOptions {
            locked: lock.as_ref().map(|lock| &lock.packages),
            force: context.force,
            ancestors: Default::default(),
            manifest_hint: Some(meta),
        };
        let installed = store::ensure_package(context, &parsed.name, &version, &options)?;

        let range = if parsed.range == "latest" || parsed.range == "*" {
            format!("^{version}")
        } else {
            parsed.range.clone()
        };
        if dev {
            project.dependencies.remove(&parsed.name);
            project
                .dev_dependencies
                .insert(parsed.name.clone(), range.clone());
        } else {
            project.dev_dependencies.remove(&parsed.name);
            project
                .dependencies
                .insert(parsed.name.clone(), range.clone());
        }

        let (mode, bins) = link_root(context, dir, &installed, copy, &mut state)?;
        added.push(AddedRoot {
            name: parsed.name,
            version,
            range,
            cached: installed.cached,
            mode,
            bins,
        });
    }

    project.save(dir)?;
    let lockfile = write_lock(context, dir, &project, &state)?;
    manifest::save_state(dir, &state)?;
    record_project(context, dir, &lockfile);
    run_project_event(context, dir, &project, "postinstall")?;
    Ok(added)
}

/// Installs everything declared in `netc.json`, reusing the lockfile versions when
/// they are available so installs stay deterministic.
pub fn install_project(context: &Context, dir: &Path, copy: bool) -> Result<Vec<InstalledRoot>> {
    let project = manifest::ensure(dir)?;
    let lock = manifest::load_lock(dir)?;
    let mut state = manifest::load_state(dir)?;
    fs::create_dir_all(dir.join("node_modules"))?;
    // Before any project script runs: a project on removable media can have its `node_modules`
    // edited between installs, and the approved `preinstall` must not run against it.
    verify_project_links(context, dir, lock.as_ref(), &mut state);
    run_project_event(context, dir, &project, "preinstall")?;

    let locked_versions: BTreeMap<String, String> = lock
        .as_ref()
        .map(|lock| {
            let importer = lock.importers.get(".").cloned().unwrap_or_default();
            let mut versions = importer.dependencies;
            versions.extend(importer.dev_dependencies);
            versions
        })
        .unwrap_or_default();

    let mut requested: Vec<(String, String)> = Vec::new();
    for (name, range) in &project.dependencies {
        requested.push((name.clone(), range.clone()));
    }
    for (name, range) in &project.dev_dependencies {
        requested.push((name.clone(), range.clone()));
    }

    let mut roots = Vec::new();
    for (name, range) in requested {
        let version = match locked_versions.get(&name) {
            Some(version) => version.clone(),
            None => registry::resolve(context, &name, &range)?.0,
        };
        let options = EnsureOptions {
            locked: lock.as_ref().map(|lock| &lock.packages),
            force: context.force,
            ancestors: Default::default(),
            manifest_hint: None,
        };
        let installed = store::ensure_package(context, &name, &version, &options)?;
        let (mode, _) = link_root(context, dir, &installed, copy, &mut state)?;
        roots.push(InstalledRoot {
            name,
            version,
            cached: installed.cached,
            mode,
        });
    }

    // Drop links for packages that are no longer declared.
    let declared = project.dependency_names();
    let stale: Vec<String> = state
        .links
        .keys()
        .filter(|name| !declared.contains(name))
        .cloned()
        .collect();
    for name in stale {
        util::remove_path(
            &dir.join("node_modules")
                .join(name.split('/').collect::<PathBuf>()),
        )?;
        state.links.remove(&name);
        let bins: Vec<String> = state
            .bins
            .iter()
            .filter(|(_, package)| package.as_str() == name)
            .map(|(bin, _)| bin.clone())
            .collect();
        for bin in bins {
            shim::remove_shim(&dir.join("node_modules").join(".bin"), &bin);
            state.bins.remove(&bin);
        }
    }

    let lockfile = write_lock(context, dir, &project, &state)?;
    manifest::save_state(dir, &state)?;
    record_project(context, dir, &lockfile);
    run_project_event(context, dir, &project, "postinstall")?;
    Ok(roots)
}

/// Rebuilds any link that does not resolve into the store copy, and says which one it was, so
/// an edited drive cannot redirect resolution quietly. A project linked with `--copy` holds a
/// copy by design, so its paths are left alone.
fn verify_project_links(
    context: &Context,
    dir: &Path,
    lock: Option<&Lockfile>,
    state: &mut ProjectState,
) {
    let pinned: BTreeMap<String, String> = lock
        .and_then(|lock| lock.importers.get("."))
        .map(|importer| {
            let mut versions = importer.dependencies.clone();
            versions.extend(importer.dev_dependencies.clone());
            versions
        })
        .unwrap_or_default();
    for (name, record) in state.links.iter_mut() {
        // The lockfile is the pin; the drive's own record is only a hint.
        if let Some(version) = pinned.get(name) {
            record.version = version.clone();
        }
        if record.mode == link::LinkMode::Copy.as_str() {
            continue;
        }
        let expected = store::package_dir(context, name, &record.version);
        let path = dir
            .join("node_modules")
            .join(name.split('/').collect::<PathBuf>());
        let resolves = expected.is_dir()
            && fs::canonicalize(&path)
                .ok()
                .zip(fs::canonicalize(&expected).ok())
                .is_some_and(|(actual, wanted)| actual == wanted);
        if !resolves {
            eprintln!(
                "{} {name} did not point at the store copy; the link is rebuilt before any \
                 script runs",
                util::yellow("netc: warn:")
            );
            let _ = util::remove_path(&path);
        }
    }
}

/// Runs a project-level lifecycle event (`preinstall`/`postinstall`) from netc.json. The
/// project's own scripts are gated like a package's, but keyed by the project path and
/// pinned to their content: they run only once this checkout's scripts are approved, and
/// editing them files the approval back to pending.
fn run_project_event(context: &Context, dir: &Path, project: &Manifest, event: &str) -> Result<()> {
    if context.ignore_scripts {
        return Ok(());
    }
    let has_event = project
        .scripts
        .get(event)
        .map(|script| !script.trim().is_empty())
        .unwrap_or(false);
    if !has_event {
        return Ok(());
    }
    let name = if project.name.is_empty() {
        dir.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("netc-project")
            .to_string()
    } else {
        project.name.clone()
    };
    let decisions = config::project_event_decisions(context, dir, project);
    match decisions.get(event) {
        Some(config::ApprovalStatus::Approved) => {}
        Some(config::ApprovalStatus::Denied) => {
            eprintln!(
                "{} this project's {event} was skipped: you denied it (run `netc \
                 approve-builds`)",
                util::yellow("netc: warn:")
            );
            return Ok(());
        }
        _ => {
            // A project whose approval cannot be filed still needs to be pointed at the file
            // that is unreadable, not just told that scripts were skipped.
            if let Err(error) = config::record_pending_project(context, dir, project) {
                eprintln!(
                    "{} could not file this project for approval: {error:#}",
                    util::yellow("netc: warn:")
                );
            }
            // Skipping quietly would look like a finished install, so say which event was
            // held back and how to release it. `--require-approvals` turns this into an
            // error once the install has finished.
            context.note_needs_approval(format!("{name}@{} {event}", project.version));
            eprintln!(
                "{} this project's {event} was skipped: its scripts need approval (run `netc \
                 approve-builds`)",
                util::yellow("netc: warn:")
            );
            return Ok(());
        }
    }
    scripts::run_project_scripts(
        Some(context),
        dir,
        &name,
        &project.version,
        &project.scripts,
        event,
        std::slice::from_ref(&context.bin_dir),
    )?;
    Ok(())
}

/// Records the project's resolved tree in the device registry, so `netc store prune` can
/// tell which store entries a live project still needs. A failure is a warning: the
/// install itself already succeeded.
fn record_project(context: &Context, dir: &Path, lock: &Lockfile) {
    if let Err(error) = config::record_installation(context, dir, lock) {
        eprintln!(
            "{}: warning: failed to record installation: {error}",
            util::yellow("netc:")
        );
    }
}

/// Records the exact resolved tree in `netc.lock.json`.
pub fn write_lock(
    context: &Context,
    dir: &Path,
    project: &Manifest,
    state: &ProjectState,
) -> Result<Lockfile> {
    let mut packages: BTreeMap<String, LockPackage> = BTreeMap::new();
    let mut queue: Vec<(String, String)> = Vec::new();
    let mut importer = Importer::default();

    for name in project.dependency_names() {
        let Some(record) = state.links.get(&name) else {
            continue;
        };
        let version = record.version.clone();
        if project.dev_dependencies.contains_key(&name) {
            importer
                .dev_dependencies
                .insert(name.clone(), version.clone());
        } else {
            importer.dependencies.insert(name.clone(), version.clone());
        }
        queue.push((name, version));
    }

    while let Some((name, version)) = queue.pop() {
        let key = format!("{name}@{version}");
        if packages.contains_key(&key) {
            continue;
        }
        let Some(meta) = store::read_meta(context, &name, &version)? else {
            continue;
        };
        for (dependency, dependency_version) in &meta.dependencies {
            queue.push((dependency.clone(), dependency_version.clone()));
        }
        packages.insert(
            key,
            LockPackage {
                name,
                version,
                integrity: meta.integrity,
                resolved: meta.resolved,
                bin: meta.bin,
                dependencies: meta.dependencies,
            },
        );
    }

    let lock = Lockfile {
        lockfile_version: 1,
        store_version: STORE_VERSION.to_string(),
        importers: BTreeMap::from([(".".to_string(), importer)]),
        packages,
    };
    manifest::save_lock(dir, &lock)?;
    Ok(lock)
}

/// Removes packages from the project (the store keeps them unless `purge` is set).
pub fn remove_packages(
    context: &Context,
    dir: &Path,
    names: &[String],
    purge: bool,
) -> Result<Vec<String>> {
    let mut project = manifest::ensure(dir)?;
    let mut state = manifest::load_state(dir)?;
    let mut removed = Vec::new();

    for name in names {
        project.dependencies.remove(name);
        project.dev_dependencies.remove(name);

        let bins: Vec<String> = state
            .bins
            .iter()
            .filter(|(_, package)| package.as_str() == name.as_str())
            .map(|(bin, _)| bin.clone())
            .collect();
        for bin in bins {
            shim::remove_shim(&dir.join("node_modules").join(".bin"), &bin);
            state.bins.remove(&bin);
        }

        util::remove_path(
            &dir.join("node_modules")
                .join(name.split('/').collect::<PathBuf>()),
        )?;
        state.links.remove(name);

        if purge {
            store::remove_all_versions(context, name)?;
        }
        removed.push(name.clone());
    }

    project.save(dir)?;
    manifest::save_state(dir, &state)?;
    write_lock(context, dir, &project, &state)?;
    Ok(removed)
}

/// Installs tools into the store and exposes their bins on the machine-wide PATH dir.
pub fn add_global(context: &Context, specs: &[String]) -> Result<Vec<AddedGlobal>> {
    let mut state = manifest::load_global(context)?;
    let mut added = Vec::new();

    for spec in specs {
        let parsed = parse_spec(spec)?;
        let (version, meta) = registry::resolve(context, &parsed.name, &parsed.range)?;
        let options = EnsureOptions {
            locked: None,
            force: context.force,
            ancestors: Default::default(),
            manifest_hint: Some(meta),
        };
        let installed = store::ensure_package(context, &parsed.name, &version, &options)?;

        if let Some(previous) = state.tools.get(&parsed.name) {
            for bin in &previous.bins {
                shim::remove_shim(&context.bin_dir, bin);
            }
        }

        let mut bins = Vec::new();
        for (bin_name, relative) in &installed.meta.bin {
            let script = installed.dir.join(relative.trim_start_matches("./"));
            let script_path = util::relative_or_absolute(&context.bin_dir, &script);
            shim::write_shim(&context.bin_dir, bin_name, &script_path)?;
            bins.push(bin_name.clone());
        }

        state.tools.insert(
            parsed.name.clone(),
            GlobalTool {
                version: version.clone(),
                bins: bins.clone(),
                installed_at: util::now_secs_string(),
            },
        );
        added.push(AddedGlobal {
            name: parsed.name,
            version,
            cached: installed.cached,
            bins,
        });
    }

    manifest::save_global(context, &state)?;
    Ok(added)
}

pub fn remove_global(context: &Context, names: &[String]) -> Result<Vec<String>> {
    let mut state = manifest::load_global(context)?;
    let mut removed = Vec::new();
    for name in names {
        if let Some(tool) = state.tools.remove(name) {
            for bin in tool.bins {
                shim::remove_shim(&context.bin_dir, &bin);
            }
            removed.push(name.clone());
        }
    }
    manifest::save_global(context, &state)?;
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_plain_name() {
        let parsed = parse_spec("lodash").unwrap();
        assert_eq!(
            parsed,
            ParsedSpec {
                name: "lodash".into(),
                range: "latest".into()
            }
        );
    }

    #[test]
    fn parse_plain_with_version() {
        let parsed = parse_spec("lodash@4.17.21").unwrap();
        assert_eq!(
            parsed,
            ParsedSpec {
                name: "lodash".into(),
                range: "4.17.21".into()
            }
        );
    }

    #[test]
    fn parse_plain_with_range() {
        let parsed = parse_spec("lodash@^4.0.0").unwrap();
        assert_eq!(
            parsed,
            ParsedSpec {
                name: "lodash".into(),
                range: "^4.0.0".into()
            }
        );
    }

    #[test]
    fn parse_scoped_latest() {
        let parsed = parse_spec("@types/node").unwrap();
        assert_eq!(
            parsed,
            ParsedSpec {
                name: "@types/node".into(),
                range: "latest".into()
            }
        );
    }

    #[test]
    fn parse_scoped_with_version() {
        let parsed = parse_spec("@types/node@18.0.0").unwrap();
        assert_eq!(
            parsed,
            ParsedSpec {
                name: "@types/node".into(),
                range: "18.0.0".into()
            }
        );
    }

    #[test]
    fn parse_scoped_with_range() {
        let parsed = parse_spec("@scope/pkg@>=1.0.0 <2.0.0").unwrap();
        assert_eq!(
            parsed,
            ParsedSpec {
                name: "@scope/pkg".into(),
                range: ">=1.0.0 <2.0.0".into()
            }
        );
    }

    #[test]
    fn parse_trims_whitespace() {
        let parsed = parse_spec("  foo@1.0  ").unwrap();
        assert_eq!(
            parsed,
            ParsedSpec {
                name: "foo".into(),
                range: "1.0".into()
            }
        );
    }

    #[test]
    fn parse_empty_range_defaults_to_latest() {
        let parsed = parse_spec("foo@").unwrap();
        assert_eq!(
            parsed,
            ParsedSpec {
                name: "foo".into(),
                range: "latest".into()
            }
        );
        let parsed = parse_spec("@scope/pkg@").unwrap();
        assert_eq!(
            parsed,
            ParsedSpec {
                name: "@scope/pkg".into(),
                range: "latest".into()
            }
        );
    }

    #[test]
    fn parse_empty_spec_errors() {
        assert!(parse_spec("").is_err());
        assert!(parse_spec("   ").is_err());
        assert!(parse_spec("@").is_err());
    }

    #[test]
    fn parse_empty_name_before_at_errors() {
        // "@1.0" -> scoped name "" then version "1.0" -> invalid scoped name
        assert!(parse_spec("@1.0").is_err());
    }
}
