//! Command line interface.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{anyhow, bail, Context as _, Result};

use crate::config::{self, Context};
use crate::installer;
use crate::link;
use crate::manifest;
use crate::scripts;
use crate::store;
use crate::util;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Default, Clone)]
struct Flags {
    global: bool,
    dev: bool,
    copy: bool,
    force: bool,
    offline: bool,
    purge: bool,
    prune: bool,
    all: bool,
    ignore_scripts: bool,
    require_approvals: bool,
    pending: bool,
    check: bool,
    stale: bool,
    json: bool,
    expire: Option<i64>,
    /// Events named by `--event`, in the order given, so one event can be decided alone.
    events: Vec<String>,
    home: Option<PathBuf>,
    registry: Option<String>,
}

fn parse_flags(args: &[String]) -> Result<(Flags, Vec<String>)> {
    let mut flags = Flags::default();
    let mut positional = Vec::new();
    let mut index = 0;

    while index < args.len() {
        let argument = args[index].as_str();
        if argument == "--" {
            positional.extend_from_slice(&args[index + 1..]);
            break;
        }
        match argument {
            "-g" | "--global" => flags.global = true,
            "-D" | "--save-dev" | "--dev" => flags.dev = true,
            "--copy" => flags.copy = true,
            "-f" | "--force" => flags.force = true,
            "--offline" => flags.offline = true,
            "--purge" => flags.purge = true,
            "--prune" => flags.prune = true,
            "--all" => flags.all = true,
            "--ignore-scripts" => flags.ignore_scripts = true,
            "--require-approvals" => flags.require_approvals = true,
            "--pending" => flags.pending = true,
            "--check" => flags.check = true,
            "--json" => flags.json = true,
            "--expire" => {
                index += 1;
                let value = args
                    .get(index)
                    .with_context(|| "--expire needs a value in days")?
                    .parse::<i64>()
                    .with_context(|| "--expire value must be a number")?;
                flags.expire = Some(value);
            }
            "--stale" => flags.stale = true,
            "--event" => {
                index += 1;
                let value = args
                    .get(index)
                    .with_context(|| "--event needs an event name")?;
                flags.events.push(value.clone());
            }
            "-h" | "--help" => return Ok((flags, vec!["help".to_string()])),
            "-v" | "--version" => return Ok((flags, vec!["version".to_string()])),
            "--home" | "--registry" | "--store" => {
                index += 1;
                let value = args
                    .get(index)
                    .with_context(|| format!("{argument} needs a value"))?
                    .clone();
                if argument == "--registry" {
                    flags.registry = Some(value);
                } else {
                    flags.home = Some(PathBuf::from(value));
                }
            }
            _ => {
                if let Some(value) = argument.strip_prefix("--home=") {
                    flags.home = Some(PathBuf::from(value));
                } else if let Some(value) = argument.strip_prefix("--registry=") {
                    flags.registry = Some(value.to_string());
                } else if argument.starts_with('-') && argument != "-" {
                    bail!("unknown option {argument}");
                } else {
                    positional.push(argument.to_string());
                }
            }
        }
        index += 1;
    }

    Ok((flags, positional))
}

pub fn run(args: Vec<String>) -> Result<u8> {
    let Some(first) = args.first().cloned() else {
        print_help();
        return Ok(0);
    };

    match first.as_str() {
        "help" | "--help" | "-h" => {
            print_help();
            return Ok(0);
        }
        "version" | "--version" | "-v" => {
            println!("netc {VERSION}");
            return Ok(0);
        }
        "run" => return command_run(&args[1..]),
        "exec" | "x" => return command_exec(&args[1..]),
        _ => {}
    }

    let (flags, positional) = parse_flags(&args)?;
    let Some(command) = positional.first().cloned() else {
        print_help();
        return Ok(0);
    };
    let params: Vec<String> = positional[1..].to_vec();
    let context = Context::load(
        flags.home.clone(),
        flags.registry.clone(),
        flags.offline,
        flags.force,
    )?
    .with_ignore_scripts(flags.ignore_scripts)
    .with_require_approvals(flags.require_approvals);

    match command.as_str() {
        "init" => command_init(),
        "install" | "add" | "i" => command_install(&context, &flags, &params),
        "remove" | "rm" | "uninstall" => command_remove(&context, &flags, &params),
        "list" | "ls" => command_list(&context, &flags),
        "which" => command_which(&context, &params),
        "bin" => {
            println!("{}", context.bin_dir.display());
            Ok(0)
        }
        "store" => command_store(&context, &params),
        "doctor" => command_doctor(&context),
        "approve-builds" => command_approve_builds(&context, &flags, &params),
        other => bail!("unknown command \"{other}\" (run `netc help`)"),
    }
}

fn command_init() -> Result<u8> {
    let dir = std::env::current_dir()?;
    if manifest::manifest_path(&dir).exists() {
        println!("{} netc.json already exists", util::yellow("netc:"));
        return Ok(0);
    }
    let project = manifest::ensure(&dir)?;
    println!("created {}", manifest::manifest_path(&dir).display());
    println!("  name: {}", project.name);
    Ok(0)
}

fn command_install(context: &Context, flags: &Flags, params: &[String]) -> Result<u8> {
    // One flag skips every lifecycle script, the other fails when a script is skipped.
    // Together they would pass while nothing ran, which is the case the strict flag exists
    // to stop, so the pair is refused instead of quietly doing nothing.
    if flags.require_approvals && flags.ignore_scripts {
        bail!(
            "--require-approvals and --ignore-scripts cannot be used together: one skips every \
             lifecycle script, the other fails when a script is skipped; drop one of them"
        );
    }
    adopt_project_approvals(context);
    if flags.global {
        if params.is_empty() {
            let state = manifest::load_global(context)?;
            if state.tools.is_empty() {
                println!("{}", util::dim("no global tools installed"));
            } else {
                for (name, tool) in &state.tools {
                    println!("{:<30} {}", util::bold(name), tool.version);
                }
            }
            return Ok(0);
        }

        let added = installer::add_global(context, params)?;
        println!("{}", util::bold("netc add --global"));
        for tool in added {
            let origin = if tool.cached {
                util::dim("reused from store")
            } else {
                util::dim("downloaded")
            };
            println!(
                "  {} {} {} {}",
                util::green("+"),
                tool.name,
                tool.version,
                origin
            );
            if !tool.bins.is_empty() {
                println!("    bins: {}", tool.bins.join(", "));
            }
        }
        println!("{} {}", util::dim("bin:"), context.bin_dir.display());
        fail_on_skipped_events(context)?;
        return Ok(0);
    }

    let dir = project_dir();
    if params.is_empty() {
        let installed = installer::install_project(context, &dir, flags.copy)?;
        if installed.is_empty() {
            println!("{}", util::dim("nothing to install"));
        } else {
            println!("{}", util::bold("netc install"));
            for root in installed {
                let origin = if root.cached { "store" } else { "downloaded" };
                println!(
                    "  {} {} {} [{}]",
                    util::green("+"),
                    root.name,
                    root.version,
                    origin
                );
            }
        }
    } else {
        let added = installer::add_packages(context, &dir, params, flags.dev, flags.copy)?;
        println!("{}", util::bold("netc add"));
        for root in added {
            let origin = if root.cached {
                util::dim("reused from store")
            } else {
                util::dim("downloaded")
            };
            println!(
                "  {} {} {} {} [{}]",
                util::green("+"),
                root.name,
                root.version,
                origin,
                root.mode.as_str()
            );
            if !root.bins.is_empty() {
                println!("    bins: {}", root.bins.join(", "));
            }
        }
    }

    print_stats(context);
    fail_on_skipped_events(context)?;
    Ok(0)
}

/// With `--require-approvals`, an install that held back a lifecycle event for lack of a
/// decision fails instead of reporting success: a fresh CI runner must not look built when
/// nothing ran. A denied event is a decision, so it never fails the run.
fn fail_on_skipped_events(context: &Context) -> Result<()> {
    let skipped = context.skipped_events.borrow();
    if !context.require_approvals || skipped.is_empty() {
        return Ok(());
    }
    let mut listed = skipped
        .iter()
        .take(5)
        .cloned()
        .collect::<Vec<_>>()
        .join("\n  ");
    if skipped.len() > 5 {
        listed.push_str(&format!("\n  and {} more", skipped.len() - 5));
    }
    bail!(
        "{} lifecycle event(s) did not run because they need approval:\n  {}\ndecide them with \
         `netc approve-builds`, then install again (or drop --require-approvals to skip \
         scripts with a warning)",
        skipped.len(),
        listed
    )
}

fn command_remove(context: &Context, flags: &Flags, params: &[String]) -> Result<u8> {
    if params.is_empty() {
        bail!("usage: netc remove <package...>");
    }
    if flags.global {
        for name in installer::remove_global(context, params)? {
            println!("{} {}", util::red("-"), name);
        }
        return Ok(0);
    }
    let dir = project_dir();
    for name in installer::remove_packages(context, &dir, params, flags.purge)? {
        println!("{} {}", util::red("-"), name);
    }
    Ok(0)
}

fn command_list(context: &Context, flags: &Flags) -> Result<u8> {
    if flags.global {
        let state = manifest::load_global(context)?;
        if state.tools.is_empty() {
            println!("{}", util::dim("no global tools installed"));
        }
        for (name, tool) in state.tools {
            println!("{:<30} {:<14} {}", name, tool.version, tool.bins.join(", "));
        }
        return Ok(0);
    }

    let dir = project_dir();
    let Some(project) = manifest::load(&dir)? else {
        println!(
            "{}",
            util::dim(&format!("no netc.json in {}", dir.display()))
        );
        return Ok(0);
    };

    if project.dependencies.is_empty() && project.dev_dependencies.is_empty() {
        println!(
            "{}",
            util::dim("no dependencies — try `netc add <package>`")
        );
        return Ok(0);
    }

    let state = manifest::load_state(&dir)?;
    println!("{} {}", util::dim("project:"), dir.display());
    for (name, range) in project
        .dependencies
        .iter()
        .chain(project.dev_dependencies.iter())
    {
        let dev = project.dev_dependencies.contains_key(name);
        let version = state
            .links
            .get(name)
            .map(|record| record.version.clone())
            .unwrap_or_else(|| range.clone());
        let mode = state
            .links
            .get(name)
            .map(|record| record.mode.clone())
            .unwrap_or_else(|| "-".to_string());
        println!(
            "  {:<28} {:<14} {:<10} {}",
            name,
            version,
            mode,
            if dev { util::dim("dev") } else { String::new() }
        );
    }
    Ok(0)
}

fn command_which(context: &Context, params: &[String]) -> Result<u8> {
    let Some(name) = params.first() else {
        bail!("usage: netc which <bin>");
    };
    let dir = project_dir();
    match find_bin(context, &dir, name) {
        Some(path) => {
            println!("{}", path.display());
            Ok(0)
        }
        None => bail!("bin \"{name}\" is not linked in this project and not installed globally"),
    }
}

fn command_store(context: &Context, params: &[String]) -> Result<u8> {
    match params.first().map(String::as_str).unwrap_or("path") {
        "path" => {
            println!("{}", context.store_root.display());
            Ok(0)
        }
        "list" => {
            let installed = store::list_installed(context)?;
            if installed.is_empty() {
                println!("{}", util::dim("device store is empty"));
                return Ok(0);
            }
            let mut total = 0u64;
            for meta in installed {
                let size = util::dir_size(&store::package_dir(context, &meta.name, &meta.version));
                total += size;
                println!(
                    "{:<32} {:<14} {}",
                    meta.name,
                    meta.version,
                    util::human_bytes(size)
                );
            }
            println!("{} {}", util::dim("total:"), util::human_bytes(total));
            Ok(0)
        }
        "prune" => {
            let (files, bytes) = store::prune_cache(context)?;
            println!(
                "removed {files} cached tarballs ({})",
                util::human_bytes(bytes)
            );

            let trusted = config::registry_is_readable(context);
            let (projects, entries, referenced) = config::prune_registry(context)?;
            let global = manifest::load_global(context)?;
            let mut roots = referenced;
            roots.extend(
                global
                    .tools
                    .iter()
                    .map(|(name, tool)| format!("{name}@{}", tool.version)),
            );
            let (orphans, bytes) = if trusted {
                // `global.json` records only tool roots, so expand them through the store
                // before calling anything unreferenced.
                let in_use = store::with_dependencies(context, &roots)?;
                store::unreferenced(context, &in_use)?
            } else {
                println!(
                    "{}",
                    util::yellow(
                        "registry.json is missing or unreadable: run `netc install` in each \
                         project, then prune again — unreferenced entries cannot be reported"
                    )
                );
                (Vec::new(), 0)
            };
            for (name, version) in &orphans {
                println!("{} {name}@{version} (unreferenced)", util::yellow("?"));
            }
            println!("registry: {projects} stale project records, {entries} empty entries dropped");
            println!(
                "{} unreferenced packages ({}); store entries are left in place, because a \
                 global tool's dependencies are not listed in global.json",
                orphans.len(),
                util::human_bytes(bytes)
            );
            Ok(0)
        }
        "verify" => {
            let installed = store::list_installed(context)?;
            let mut broken = 0;
            for meta in &installed {
                let dir = store::package_dir(context, &meta.name, &meta.version);
                if !dir.join(store::MARKER).is_file() {
                    broken += 1;
                    println!(
                        "{} {}@{} is missing from the store",
                        util::yellow("!"),
                        meta.name,
                        meta.version
                    );
                }
            }
            // The gate stops checking once a package's scripts have run, so entries edited
            // afterwards are only ever found here. Verified against what the decision
            // recorded; nothing is repaired, moved or deleted.
            let drift = store::drifted(context)?;
            for entry in &drift {
                let what = match (entry.scripts, entry.tree) {
                    (true, true) => "its scripts and other files changed",
                    (true, false) => "its scripts changed",
                    _ => "other files changed",
                };
                println!(
                    "{} {}@{} changed since its decision was recorded ({what})",
                    util::yellow("?"),
                    entry.name,
                    entry.version
                );
            }
            if !drift.is_empty() {
                println!(
                    "{}",
                    util::dim(
                        "entries are left in place: `netc add --force <name>@<version>` restores \
                         the published tarball, or approve the copy that is on disk now"
                    )
                );
            }
            println!(
                "{} packages checked, {broken} broken, {} changed since their decision",
                installed.len(),
                drift.len()
            );
            // Non-zero so a CI step can gate on it: a missing entry and an edited one are
            // both findings, and an empty report is the only clean outcome.
            if broken > 0 || !drift.is_empty() {
                return Ok(1);
            }
            Ok(0)
        }
        other => bail!("unknown store command \"{other}\" (try path, list, prune, verify)"),
    }
}

/// One listed approval entry: its key and the recorded decision.
type ListedEntry<'a> = (&'a String, &'a crate::config::ApprovalEntry);

/// Every recorded decision, in keyed order. A key never moves between runs, so a number
/// keeps naming the same entry as decisions change — only its status word does. That is
/// what lets an approved build be revoked by number instead of by pasting its key.
fn listed_entries(
    approvals: &std::collections::BTreeMap<String, crate::config::ApprovalEntry>,
) -> Vec<ListedEntry<'_>> {
    approvals.iter().collect()
}

/// Why a project entry does not cover the project in front of it, when it does not: another
/// drive at this path, an entry recorded before drives were kept, or a drive that cannot be
/// read. `None` for package entries and for an entry that applies here.
fn drive_mismatch(key: &str, entry: &crate::config::ApprovalEntry) -> Option<&'static str> {
    if !entry.project {
        return None;
    }
    match (entry.volume.as_deref(), crate::volume::of(Path::new(key))) {
        (Some(recorded), Some(current)) if recorded == current.id => None,
        (Some(_), Some(_)) => Some("another drive"),
        (Some(_), None) => Some("this drive cannot be read"),
        (None, _) => Some("no drive recorded"),
    }
}

/// The rows the listing prints, as `(number, key, entry)`. The number is the entry's
/// position in the full list even when `--pending` hides the decided ones, so a number
/// seen in either view names the same entry. A project entry that is approved for another
/// drive still belongs in the pending view: its scripts will not run here.
fn listing_rows<'a>(
    entries: &[ListedEntry<'a>],
    pending_only: bool,
) -> Vec<(usize, &'a String, &'a crate::config::ApprovalEntry)> {
    let mut rows = Vec::new();
    for (index, (key, entry)) in entries.iter().enumerate() {
        if pending_only
            && entry.status != crate::config::ApprovalStatus::Pending
            && drive_mismatch(key, entry).is_none()
        {
            continue;
        }
        rows.push((index + 1, *key, *entry));
    }
    rows
}

/// The decision column: the status word, and for an approval the UTC day it was recorded,
/// so the listing doubles as a record of what was trusted and when. A decision that is
/// not an approval has no date worth showing (`deny` leaves `approved_at` stale), and an
/// approval with no recorded time gets none rather than a misleading 1970-01-01.
fn decision_column(entry: &crate::config::ApprovalEntry) -> String {
    let mut text = match entry.status {
        crate::config::ApprovalStatus::Pending => "pending".to_string(),
        crate::config::ApprovalStatus::Denied => "denied".to_string(),
        crate::config::ApprovalStatus::Approved if entry.approved_at > 0 => {
            format!("approved {}", util::date_from_unix(entry.approved_at))
        }
        crate::config::ApprovalStatus::Approved => "approved".to_string(),
    };
    // A whole-entry decision does not repeat what every event follows; the events that
    // differ from it are the ones worth reading.
    if !entry.events.is_empty() {
        let overrides = entry
            .events
            .iter()
            .map(|(event, decision)| format!("{event} {}", decision_word(decision)))
            .collect::<Vec<_>>()
            .join(", ");
        text.push_str(&format!(" ({overrides})"));
    }
    text
}

/// The one word a decision gets, for a listing or a script header.
fn decision_word(decision: &crate::config::ApprovalStatus) -> &'static str {
    match decision {
        crate::config::ApprovalStatus::Pending => "pending",
        crate::config::ApprovalStatus::Approved => "approved",
        crate::config::ApprovalStatus::Denied => "denied",
    }
}

fn print_decision_row(
    number: usize,
    key: &str,
    entry: &crate::config::ApprovalEntry,
    transitive: bool,
) {
    // The row shape is the same for every entry; only the trailing detail differs.
    let mut detail = if entry.project {
        // Keyed by the project path: these are the project's own netc.json scripts,
        // not a package tarball.
        format!(" {}", util::dim("(project scripts)"))
    } else if entry.integrity.is_empty() {
        String::new()
    } else {
        format!(" (integrity: {})", entry.integrity)
    };
    // A package nobody asked for came along with one that was asked for, which is worth
    // saying in a list people read as their own choices.
    if transitive {
        detail.push_str(&format!(" {}", util::dim("(transitive)")));
    }
    if let Some(reason) = drive_mismatch(key, entry) {
        detail.push_str(&format!(
            " {}",
            util::yellow(&format!("({reason}: its scripts are skipped here)"))
        ));
    }
    println!("  [{number}] {:<20}{key}{detail}", decision_column(entry));
}

/// What a decision is pinned to, and what to call it: a package approval pins a tarball,
/// a project approval pins the fingerprint of its scripts. An entry with neither approved
/// any bytes, which is worth saying rather than printing a blank.
fn pin_line(entry: &crate::config::ApprovalEntry) -> (&'static str, String) {
    let label = if entry.project {
        "scripts fingerprint"
    } else {
        "integrity"
    };
    if entry.integrity.is_empty() {
        (label, "none recorded".to_string())
    } else {
        (label, entry.integrity.clone())
    }
}

/// The lifecycle scripts an entry would run, so a decision can be made on the code itself
/// rather than on a tarball hash. A package is read from its extracted store copy, which is
/// the code that would run; a project entry re-reads its own `netc.json`.
fn approval_scripts(
    context: &Context,
    key: &str,
    entry: &crate::config::ApprovalEntry,
) -> Result<Vec<(String, String)>> {
    let scripts = if entry.project {
        manifest::load(Path::new(key))?
            .ok_or_else(|| anyhow!("{key} has no netc.json any more"))?
            .scripts
    } else {
        store_scripts(context, key)?
    };
    // The same selection the gate makes, in the order it runs them.
    Ok(scripts::install_events(&scripts)
        .into_iter()
        .map(|(event, body)| (event.to_string(), body.to_string()))
        .collect())
}

/// The lifecycle scripts a package version in the store declares.
fn store_scripts(
    context: &Context,
    key: &str,
) -> Result<std::collections::BTreeMap<String, String>> {
    let (name, version) = key
        .rsplit_once('@')
        .ok_or_else(|| anyhow!("\"{key}\" is not a name@version entry"))?;
    let dir = store::package_dir(context, name, version);
    if !dir.is_dir() {
        bail!(
            "{key} is not in the store, so its scripts are unknown; run `netc install` \
             to fetch it first"
        );
    }
    scripts::package_scripts(&dir)
}

/// The per-event edits between the scripts a decision recorded and the scripts on disk, as
/// `(event, removed lines, added lines)` with the lines both share trimmed off each end. A
/// block diff rather than a minimal one, but it reads the way an edit is read.
fn script_changes(
    recorded: &std::collections::BTreeMap<String, String>,
    current: &[(String, String)],
) -> Vec<(String, Vec<String>, Vec<String>)> {
    let mut changes = Vec::new();
    for (event, body) in current {
        let old = recorded.get(event).map(String::as_str).unwrap_or("");
        if old != body {
            let (removed, added) = changed_lines(old, body);
            changes.push((event.clone(), removed, added));
        }
    }
    // An event that was recorded and is gone now is a change worth seeing too.
    for (event, old) in recorded {
        if !current.iter().any(|(name, _)| name == event) {
            changes.push((
                event.clone(),
                old.lines().map(str::to_string).collect(),
                Vec::new(),
            ));
        }
    }
    changes
}

/// The differing middle of two script bodies, once the lines they share at the start and the
/// end are trimmed off.
fn changed_lines(old: &str, new: &str) -> (Vec<String>, Vec<String>) {
    let old: Vec<&str> = old.lines().collect();
    let new: Vec<&str> = new.lines().collect();
    let mut start = 0;
    while start < old.len() && start < new.len() && old[start] == new[start] {
        start += 1;
    }
    let mut end = 0;
    while end < old.len() - start
        && end < new.len() - start
        && old[old.len() - 1 - end] == new[new.len() - 1 - end]
    {
        end += 1;
    }
    let lines = |from: &[&str]| from.iter().map(|line| line.to_string()).collect();
    (
        lines(&old[start..old.len() - end]),
        lines(&new[start..new.len() - end]),
    )
}

fn print_script_changes(
    recorded: &std::collections::BTreeMap<String, String>,
    current: &[(String, String)],
) {
    for (event, removed, added) in script_changes(recorded, current) {
        println!(
            "  {} {event}",
            util::yellow("changed since the recorded decision:")
        );
        for line in removed {
            println!("    {}", util::red(&format!("- {line}")));
        }
        for line in added {
            println!("    {}", util::green(&format!("+ {line}")));
        }
    }
}

/// The key of the entry a decision argument names. A number printed by the listing picks
/// that entry (so a key need not be pasted), a key is used as typed, and a project path is
/// canonicalised with the same [`crate::config::project_key`] that recorded it, so
/// `C:/work/app` finds an entry filed under `\\?\C:\work\app`.
fn resolve_approval_key(entries: &[ListedEntry<'_>], argument: &str) -> Result<String> {
    if let Ok(number) = argument.parse::<usize>() {
        if let Some((key, _)) = entries.get(number.wrapping_sub(1)) {
            return Ok(key.to_string());
        }
        bail!(
            "there is no approval {number} to decide; run `netc approve-builds` to see the \
             numbered list (or pass an entry key or project path)"
        );
    }
    // Entries are keyed by the canonical path the recording resolved, which is not what a
    // person types. Anything that canonicalises to itself — a package key, a bare name —
    // was meant literally, so a failed lookup keeps it as typed and the error names it.
    let canonical = crate::config::project_key(Path::new(argument));
    if canonical != argument && entries.iter().any(|(key, _)| **key == canonical) {
        return Ok(canonical);
    }
    Ok(argument.to_string())
}

/// How many runs the log listing shows before it summarises the rest.
const EXECUTIONS_SHOWN: usize = 50;

/// Prints what has actually run, oldest last, straight from the append-only log. This is the
/// answer to "what executed on this machine", which neither the approvals file nor the store
/// can give: they only say what may run.
fn print_executions(context: &Context) -> Result<u8> {
    let path = crate::audit::log_path(context);
    let log = crate::audit::read(&path)?;
    if log.unreadable > 0 {
        eprintln!(
            "{} {} has {} line(s) that could not be read",
            util::yellow("netc: warn:"),
            crate::audit::LOG_FILE,
            log.unreadable
        );
    }
    if log.entries.is_empty() {
        println!(
            "{}",
            util::dim("no lifecycle scripts have run on this machine")
        );
        return Ok(0);
    }
    let skipped = log.entries.len().saturating_sub(EXECUTIONS_SHOWN);
    for execution in &log.entries[skipped..] {
        let outcome = if execution.ok {
            "ok".to_string()
        } else {
            match execution.code {
                Some(code) => format!("failed ({code})"),
                None => "terminated".to_string(),
            }
        };
        let fingerprint: String = execution.scripts.chars().take(8).collect();
        let pinned = format!("scripts {fingerprint}");
        println!(
            "{} {}  {:<28} {:<11} {} {}",
            util::date_from_unix(execution.at),
            util::time_from_unix(execution.at),
            execution.key,
            execution.event,
            outcome,
            util::dim(&pinned),
        );
        // The tail a failed run wrote, indented under its own line.
        for line in &execution.output {
            println!("  {}", util::dim(line));
        }
    }
    if skipped > 0 {
        let note = format!(
            "{skipped} earlier run(s) — the whole log is {}",
            path.display()
        );
        println!("{}", util::dim(&note));
    }
    Ok(0)
}

/// The packages this project asks for, and every package its lockfile pins. An entry that is
/// pinned but not asked for came along as a dependency of a dependency.
fn dependency_depth() -> (
    std::collections::BTreeSet<String>,
    std::collections::BTreeSet<String>,
) {
    let Some(root) = current_project_root() else {
        return Default::default();
    };
    let Ok(Some(lock)) = manifest::load_lock(&root) else {
        return Default::default();
    };
    let direct = lock
        .importers
        .get(".")
        .map(|importer| {
            importer
                .dependencies
                .iter()
                .chain(importer.dev_dependencies.iter())
                .map(|(name, version)| format!("{name}@{version}"))
                .collect()
        })
        .unwrap_or_default();
    (direct, lock.packages.keys().cloned().collect())
}

/// The project this command runs in: the nearest directory with a `netc.json`.
fn current_project_root() -> Option<std::path::PathBuf> {
    let dir = std::env::current_dir().ok()?;
    let root = manifest::project_root(&dir);
    root.join("netc.json").is_file().then_some(root)
}

/// Files approvals older than `days` back to pending, under the lock every other decision
/// takes, and says how many it moved. Its per-event decisions go too, so an event approved
/// earlier cannot keep running while the entry reads as pending.
fn expire_approvals(context: &Context, days: i64) -> Result<usize> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64 / 1000)
        .unwrap_or(0);
    let cutoff = now - (days * 86400);
    let mut expired = 0;
    crate::config::update_approvals(context, |approvals| {
        for entry in approvals.values_mut() {
            if entry.status == crate::config::ApprovalStatus::Approved
                && entry.approved_at > 0
                && entry.approved_at < cutoff
            {
                entry.status = crate::config::ApprovalStatus::Pending;
                entry.approved_at = 0;
                entry.events.clear();
                expired += 1;
            }
        }
        Ok(expired > 0)
    })?;
    if expired > 0 {
        eprintln!(
            "{} expired {} approval(s) back to pending",
            util::yellow("netc:"),
            expired
        );
    }
    Ok(expired)
}

/// Compares the committed file with this machine's decisions without writing: CI hears about
/// an approval that was made here and never committed, and a reviewer hears what the file
/// carries that the machine no longer does.
fn check_project_approvals(context: &Context, root: &Path) -> Result<u8> {
    let (missing, extra) = crate::config::project_approvals_differences(context, root)?;
    if missing.is_empty() && extra.is_empty() {
        println!(
            "{} matches this machine's decisions",
            crate::config::PROJECT_APPROVALS
        );
        return Ok(0);
    }
    for key in &missing {
        println!("missing from {}: {key}", crate::config::PROJECT_APPROVALS);
    }
    for key in &extra {
        println!("not a decision here: {key}");
    }
    println!(
        "{}",
        util::dim("run `netc approve-builds export` to commit the decisions this machine made")
    );
    Ok(1)
}

/// Adopts the project's committed approvals before anything here is decided, so a teammate or
/// a CI job starts from the decisions the repository carries. A file that cannot be read is
/// reported rather than ignored: the gate stays closed, which is the safe direction.
fn adopt_project_approvals(context: &Context) {
    let Some(root) = current_project_root() else {
        return;
    };
    if let Err(error) = crate::config::apply_project_approvals(context, &root) {
        eprintln!("{} {error}", util::yellow("netc: warn:"));
        return;
    }
    // The file is only useful while it matches what this machine decided; saying so is what
    // makes `export` a step people remember after approving something new.
    let stale = match crate::config::stale_project_approvals(context, &root) {
        Ok(stale) => stale,
        Err(error) => {
            eprintln!("{} {error}", util::yellow("netc: warn:"));
            return;
        }
    };
    if stale.is_empty() {
        return;
    }
    let mut listed = stale.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
    if stale.len() > 3 {
        listed.push_str(&format!(" and {} more", stale.len() - 3));
    }
    eprintln!(
        "{} {} is out of date for {listed} (approved here, missing or different there); run \
         `netc approve-builds export` to update it",
        util::yellow("netc: warn:"),
        crate::config::PROJECT_APPROVALS
    );
}

fn command_approve_builds(context: &Context, flags: &Flags, params: &[String]) -> Result<u8> {
    adopt_project_approvals(context);
    // A file that cannot be read or parsed is reported, not shown as "No builds recorded".
    let approvals = crate::config::load_approvals_or_error(context)?;
    let entries = listed_entries(&approvals);

    if params.is_empty() {
        // `--expire` runs before anything is read, so the rows and the count are the ones
        // after it: a check must not pass while an entry it just filed back is pending.
        let refreshed;
        let approvals = if let Some(days) = flags.expire {
            expire_approvals(context, days)?;
            refreshed = crate::config::load_approvals_or_error(context)?;
            &refreshed
        } else {
            &approvals
        };
        let entries = listed_entries(approvals);
        // `--check` is the same view CI needs, with the pending count as an exit status.
        let pending_only = flags.pending || flags.check;
        let rows = listing_rows(&entries, pending_only);
        // `--json` is the whole of stdout: the array and nothing else, so a script can pipe it
        // into `jq` without skipping a table that came first.
        if flags.json {
            let items: Vec<serde_json::Value> = rows
                .iter()
                .map(|(number, key, entry)| {
                    serde_json::json!({
                        "number": number,
                        "key": key,
                        "status": decision_word(&entry.status),
                    })
                })
                .collect();
            println!("{}", serde_json::to_string(&items)?);
            // A pipe must not report success while a decision is pending.
            if flags.check && !rows.is_empty() {
                eprintln!(
                    "{} {} build(s) need approval (run `netc approve-builds`)",
                    util::yellow("netc:"),
                    rows.len()
                );
                return Ok(1);
            }
            return Ok(0);
        }
        if rows.is_empty() {
            println!(
                "{}",
                if pending_only {
                    "No pending approvals."
                } else {
                    "No builds recorded."
                }
            );
            return Ok(0);
        }
        let pending = rows.len();
        let (direct, pinned) = dependency_depth();
        for (number, key, entry) in &rows {
            print_decision_row(
                *number,
                key,
                entry,
                pinned.contains(*key) && !direct.contains(*key),
            );
        }
        if flags.check {
            eprintln!(
                "{} {pending} build(s) need approval (run `netc approve-builds`)",
                util::yellow("netc:")
            );
            return Ok(1);
        }
        return Ok(0);
    }

    let action = params[0].to_lowercase();
    if action == "forget" {
        return forget_approvals(context, flags.stale, &approvals, &entries, params.get(1));
    }
    if action == "log" {
        if flags.prune {
            let path = crate::audit::log_path(context);
            let dropped = crate::audit::prune(&path, crate::audit::RUNS_KEPT)?;
            if dropped == 0 {
                println!("{}", util::dim("nothing to prune"));
            } else {
                println!(
                    "dropped {dropped} older run(s), keeping the newest {}",
                    crate::audit::RUNS_KEPT
                );
            }
        }
        return print_executions(context);
    }
    if action == "export" {
        let Some(root) = current_project_root() else {
            bail!("there is no netc.json here: run `netc approve-builds export` inside a project");
        };
        if flags.check {
            return check_project_approvals(context, &root);
        }
        let (path, count) = crate::config::export_project_approvals(context, &root)?;
        println!("Wrote {count} approval(s) to {}", path.display());
        println!(
            "{}",
            util::dim("commit it: teammates and CI jobs start from these decisions")
        );
        return Ok(0);
    }
    // `--all` names no entry: it decides every one still pending, so it is handled before an
    // argument is resolved.
    if flags.all {
        if action != "approve" && action != "deny" {
            bail!(
                "`--all` decides every pending entry: use `netc approve-builds approve --all` \
                 or `netc approve-builds deny --all`"
            );
        }
        return decide_every_pending(context, &action, &flags.events);
    }
    let argument = if params.len() > 1 {
        params[1].clone()
    } else {
        params[0].clone()
    }; // A number, an entry key, or a hand-typed project path all name an entry, so `approve`,
       // `deny` and `show` agree on what an argument refers to.
    let key = resolve_approval_key(&entries, &argument)?;

    match action.as_str() {
        "show" => {
            if params.len() < 2 {
                bail!("usage: netc approve-builds show <number|key|path>");
            }
            let Some(entry) = approvals.get(&key) else {
                bail!("{key} is not an approval entry");
            };
            // Both halves of the decision: the artifact that was trusted, then the code it
            // would run.
            println!("{} {}", util::bold(&key), decision_column(entry));
            let (label, pinned) = pin_line(entry);
            println!("  {}: {pinned}", util::dim(label));
            let scripts = approval_scripts(context, &key, entry)?;
            if scripts.is_empty() {
                println!(
                    "{}",
                    util::dim("  no preinstall, install or postinstall scripts")
                );
                return Ok(0);
            }
            for (event, body) in &scripts {
                let decision = crate::config::event_decision(entry, event);
                println!("  {event} ({}):", decision_word(decision));
                for line in body.lines() {
                    println!("    {line}");
                }
            }
            // What a re-approval would be about: the edit since the recorded decision.
            if !entry.scripts.is_empty() {
                print_script_changes(&entry.scripts, &scripts);
            }
            return Ok(0);
        }
        "approve" | "deny" => {
            let decision = if action == "approve" {
                crate::config::ApprovalStatus::Approved
            } else {
                crate::config::ApprovalStatus::Denied
            };
            // Checked before writing: a typo would record a decision about an event that
            // never runs, which reads as a decision and does nothing.
            for event in &flags.events {
                if !scripts::INSTALL_EVENTS.contains(&event.as_str()) {
                    bail!(
                        "unknown event {event}: the lifecycle events are {}",
                        scripts::INSTALL_EVENTS.join(", ")
                    );
                }
            }
            // Decided under the lock: a concurrent install filing an entry must not be lost
            // by this write, nor this decision lost by its.
            crate::config::update_approvals(context, |approvals| {
                let Some(entry) = approvals.get_mut(&key) else {
                    bail!("{key} is not an approval entry");
                };
                decide_entry(context, entry, &key, &decision, &flags.events)?;
                Ok(true)
            })?;
            let verb = if decision == crate::config::ApprovalStatus::Approved {
                "Approved"
            } else {
                "Denied"
            };
            if flags.events.is_empty() {
                println!("{verb}: {key}");
            } else {
                println!("{verb}: {key} ({})", flags.events.join(", "));
            }
        }
        _ => bail!("unknown action {action}, use \"show\", \"approve\", \"deny\" or \"forget\""),
    }
    Ok(0)
}

/// Decides one entry: the whole entry, or the events named. Shared by a single decision and by
/// `--all`, so both write the same fields.
fn decide_entry(
    context: &Context,
    entry: &mut crate::config::ApprovalEntry,
    key: &str,
    decision: &crate::config::ApprovalStatus,
    events: &[String],
) -> Result<()> {
    // Without a pin the approval would cover whatever tarball this version serves next, which
    // is exactly what an approval is meant to prevent.
    if *decision == crate::config::ApprovalStatus::Approved && entry.integrity.is_empty() {
        bail!(
            "{key} has no recorded integrity, so approving it would cover any \
             tarball published under that version; reinstall it so its bytes can \
             be pinned (`netc add --force`), or deny it"
        );
    }
    if events.is_empty() {
        entry.status = decision.clone();
        // A whole-entry decision covers every event, so no per-event decision survives it in
        // either direction.
        entry.events.clear();
    } else {
        for event in events {
            entry.events.insert(event.clone(), decision.clone());
        }
        // The entry's status is the default every event inherits, so it follows the per-event
        // decisions once no event is left undecided: an approval with one refusal is still an
        // approved entry for `--check`.
        let undecided = entry
            .scripts
            .keys()
            .any(|event| !entry.events.contains_key(event));
        if !entry.scripts.is_empty() && !undecided {
            let any_approved = entry
                .events
                .values()
                .any(|decision| *decision == crate::config::ApprovalStatus::Approved);
            entry.status = if any_approved {
                crate::config::ApprovalStatus::Approved
            } else {
                crate::config::ApprovalStatus::Denied
            };
        }
    }
    if *decision == crate::config::ApprovalStatus::Approved {
        // A project decision binds to the drive it was made on: another stick at the same
        // path must ask again. With no readable drive there is nothing to bind it to, and the
        // gate would refuse the entry, so the decision is refused instead of recorded.
        if entry.project {
            let Some(volume) = crate::volume::of(Path::new(key)) else {
                bail!(
                    "the drive that holds {key} cannot be read, so an approval cannot be \
                     bound to it; run this again when the drive can be read"
                );
            };
            entry.volume = Some(volume.id);
        }
        entry.approved_at = util::now_secs_i64();
        pin_decision_to_copy(context, entry, key)?;
    }
    Ok(())
}

/// Decides every entry that is still pending, so a first install of a real tree takes one
/// command. Pending is the whole test: an entry already decided, either way, is left alone.
fn decide_every_pending(context: &Context, action: &str, events: &[String]) -> Result<u8> {
    // Checked before writing, for the same reason a single decision checks it.
    for event in events {
        if !scripts::INSTALL_EVENTS.contains(&event.as_str()) {
            bail!(
                "unknown event {event}: the lifecycle events are {}",
                scripts::INSTALL_EVENTS.join(", ")
            );
        }
    }
    let decision = if action == "approve" {
        crate::config::ApprovalStatus::Approved
    } else {
        crate::config::ApprovalStatus::Denied
    };
    let mut decided = 0;
    crate::config::update_approvals(context, |approvals| {
        let keys: Vec<String> = approvals
            .iter()
            .filter(|(_, entry)| entry.status == crate::config::ApprovalStatus::Pending)
            .map(|(key, _)| key.clone())
            .collect();
        for key in &keys {
            let Some(entry) = approvals.get_mut(key) else {
                continue;
            };
            decide_entry(context, entry, key, &decision, events)?;
            decided += 1;
        }
        Ok(!keys.is_empty())
    })?;
    let verb = if action == "approve" {
        "Approved"
    } else {
        "Denied"
    };
    println!("{verb} {decided} pending entries");
    Ok(0)
}

/// Points a decision at the code on disk: the scripts and tree it would run, so the gate
/// compares against what was actually approved rather than what the entry was filed with.
/// An unreadable copy leaves the old digest in place, and the gate keeps refusing the entry
/// rather than accepting a tree nobody looked at.
fn pin_decision_to_copy(
    context: &Context,
    entry: &mut crate::config::ApprovalEntry,
    key: &str,
) -> Result<()> {
    if entry.project {
        if let Some(project) = manifest::load(Path::new(key))? {
            entry.scripts = crate::config::project_scripts_snapshot(&project);
        }
    } else if let Ok(declared) = store_scripts(context, key) {
        entry.scripts = scripts::gated_map(&declared);
        if let Some(tree) = crate::store::tree_for(context, key) {
            entry.tree = tree;
        }
    }
    Ok(())
}

/// Drops entries from the approvals file. Forgetting is housekeeping, not revocation:
/// nothing unapproved starts running, because the next install files the entry again and
/// its scripts stay skipped until someone approves them.
fn forget_approvals(
    context: &Context,
    stale: bool,
    approvals: &std::collections::BTreeMap<String, crate::config::ApprovalEntry>,
    entries: &[ListedEntry<'_>],
    argument: Option<&String>,
) -> Result<u8> {
    let keys = if stale {
        if argument.is_some() {
            bail!(
                "`forget --stale` takes no entry: it drops every entry nothing refers to; run \
                 `netc approve-builds forget <number|key|path>` to drop one"
            );
        }
        stale_approvals(context, approvals)?
    } else {
        let Some(argument) = argument else {
            bail!(
                "usage: netc approve-builds forget <number|key|path>, or `forget --stale` to \
                 drop every entry nothing refers to"
            );
        };
        let key = resolve_approval_key(entries, argument)?;
        if !approvals.contains_key(&key) {
            bail!("{key} is not an approval entry");
        }
        vec![key]
    };
    if keys.is_empty() {
        println!("Nothing to forget.");
        return Ok(0);
    }

    let mut forgotten: Vec<String> = Vec::new();
    crate::config::update_approvals(context, |approvals| {
        forgotten = keys
            .iter()
            .filter(|key| approvals.remove(*key).is_some())
            .cloned()
            .collect();
        Ok(!forgotten.is_empty())
    })?;
    for key in &forgotten {
        println!("Forgot: {key}");
    }
    Ok(0)
}

/// Entries that decide nothing on this device: a project whose directory is gone (moved or
/// deleted), or a version no live project pins and the store no longer holds. A global
/// tool's dependencies are not in `registry.json`, so the store check keeps those.
fn stale_approvals(
    context: &Context,
    approvals: &std::collections::BTreeMap<String, crate::config::ApprovalEntry>,
) -> Result<Vec<String>> {
    let live = crate::config::live_registry_keys(context)?;
    if live.is_none() {
        eprintln!(
            "{} registry.json is unreadable, so only projects that are gone are forgotten",
            util::yellow("netc: warn:")
        );
    }
    let installed: std::collections::BTreeSet<String> = crate::store::list_installed(context)?
        .into_iter()
        .map(|meta| format!("{}@{}", meta.name, meta.version))
        .collect();
    Ok(approvals
        .iter()
        .filter(|(key, entry)| {
            if entry.project {
                return !Path::new(key.as_str()).exists();
            }
            let unpinned = live.as_ref().is_some_and(|live| !live.contains(*key));
            unpinned && !installed.contains(*key)
        })
        .map(|(key, _)| key.clone())
        .collect())
}

fn command_doctor(context: &Context) -> Result<u8> {
    println!("{} {}", util::bold("netc"), VERSION);
    println!(
        "{:<14} {}",
        "node",
        node_version().unwrap_or_else(|| "not found".to_string())
    );
    println!("{:<14} {}", "platform", std::env::consts::OS);
    println!("{:<14} {}", "store", context.store_root.display());
    println!("{:<14} {}", "bin", context.bin_dir.display());
    println!("{:<14} {}", "registry", context.registry);

    let installed = store::list_installed(context)?;
    let mut total = 0u64;
    for meta in &installed {
        total += util::dir_size(&store::package_dir(context, &meta.name, &meta.version));
    }
    println!(
        "{:<14} {} packages, {}",
        "store size",
        installed.len(),
        util::human_bytes(total)
    );

    // Entries a Node upgrade left behind: native code built for another runtime, which the
    // next install rebuilds because its approved events run again.
    let stale = store::builds_from_another_node(context)?;
    if !stale.is_empty() {
        println!(
            "{:<14} {} build(s) from another Node; the next install rebuilds them",
            "node builds",
            stale.len()
        );
        for (key, built_with) in &stale {
            println!(
                "  {key} {}",
                util::dim(&format!("was built with Node {built_with}"))
            );
        }
    }

    // The approvals that gate builds here, and the file a project commits.
    match crate::config::load_approvals_or_error(context) {
        Err(error) => println!(
            "{:<14} {} {error}",
            "approvals",
            util::yellow("unreadable:")
        ),
        Ok(approvals) => {
            println!("{:<14} {} entries", "approvals", approvals.len());
            let stored: std::collections::BTreeSet<String> = installed
                .iter()
                .map(|meta| format!("{}@{}", meta.name, meta.version))
                .collect();
            for (key, entry) in &approvals {
                if entry.project || stored.contains(key) {
                    continue;
                }
                println!("  {key} {}", util::dim("is not in the store"));
            }
            if let Some(root) = current_project_root() {
                match crate::config::project_approvals_differences(context, &root) {
                    Ok((missing, extra)) if missing.is_empty() && extra.is_empty() => {}
                    Ok((missing, extra)) => {
                        let behind = missing.len() + extra.len();
                        let word = if behind == 1 { "entry" } else { "entries" };
                        println!(
                            "{:<14} {} is out of date for {behind} {word}; run `netc \
                             approve-builds export`",
                            "approvals file",
                            crate::config::PROJECT_APPROVALS
                        );
                    }
                    Err(error) => println!("{:<14} {error}", "approvals file"),
                }
            }
        }
    }

    let probe = context.tmp_dir.join("link-probe");
    let _ = util::remove_path(&probe);
    match link::create_dir_link(&probe, &context.packages_dir, false) {
        Ok(mode) => {
            println!("{:<14} {}", "link support", util::green(mode.as_str()));
            let _ = util::remove_path(&probe);
        }
        Err(error) => println!("{:<14} {}", "link support", util::red(&error.to_string())),
    }

    let project = project_dir();
    println!("{:<14} {}", "project", project.display());
    match crate::volume::of(&project) {
        Some(volume) if volume.removable => {
            println!(
                "  {}",
                util::yellow(
                    "removable media: a script approval is bound to this drive, and a committed \
                     file here is not adopted"
                )
            );
        }
        Some(_) => {}
        None => {
            println!(
                "  {}",
                util::yellow(
                    "the drive cannot be read: project scripts stay skipped, and no new \
                     approval can be bound to it"
                )
            );
        }
    }

    let path_value = std::env::var_os("PATH").unwrap_or_default();
    let on_path = std::env::split_paths(&path_value).any(|entry| entry == context.bin_dir);
    println!(
        "{:<14} {}",
        "bin on PATH",
        if on_path {
            util::green("yes")
        } else {
            util::yellow("no")
        }
    );
    if !on_path {
        println!(
            "  {}",
            util::dim(&format!(
                "add {} to PATH to use globally installed tools everywhere",
                context.bin_dir.display()
            ))
        );
    }
    Ok(0)
}

fn command_run(args: &[String]) -> Result<u8> {
    let Some(script_name) = args.first() else {
        bail!("usage: netc run <script> [args...]");
    };
    let context = Context::load(None, None, false, false)?;
    let dir = project_dir();
    let project = manifest::load(&dir)?.ok_or_else(|| {
        anyhow!(
            "no netc.json found in {} or any parent directory",
            dir.display()
        )
    })?;
    let Some(script) = project.scripts.get(script_name) else {
        bail!("script \"{script_name}\" is not defined in netc.json");
    };
    println!("{} {}", util::dim(">"), script);
    let status = spawn_shell(script, &args[1..], &dir, &context)?;
    Ok(status.code().unwrap_or(1).clamp(0, 255) as u8)
}

fn command_exec(args: &[String]) -> Result<u8> {
    let Some(bin) = args.first() else {
        bail!("usage: netc exec <bin> [args...]");
    };
    let context = Context::load(None, None, false, false)?;
    let dir = project_dir();
    let path = find_bin(&context, &dir, bin)
        .ok_or_else(|| anyhow!("bin \"{bin}\" is not linked here and not installed globally"))?;
    let line = format!("\"{}\"", path.display());
    let status = spawn_shell(&line, &args[1..], &dir, &context)?;
    Ok(status.code().unwrap_or(1).clamp(0, 255) as u8)
}

fn project_dir() -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    crate::config::find_project_root(&cwd).unwrap_or(cwd)
}

fn find_bin(context: &Context, dir: &Path, name: &str) -> Option<PathBuf> {
    let local = dir.join("node_modules").join(".bin");
    // On Windows the `.cmd` launcher is the runnable one; the bare file is the
    // POSIX shell shim.
    let candidates: Vec<PathBuf> = if cfg!(windows) {
        vec![
            local.join(format!("{name}.cmd")),
            local.join(name),
            context.bin_dir.join(format!("{name}.cmd")),
            context.bin_dir.join(name),
        ]
    } else {
        vec![local.join(name), context.bin_dir.join(name)]
    };
    candidates.into_iter().find(|candidate| candidate.is_file())
}

fn spawn_shell(
    line: &str,
    extra: &[String],
    cwd: &Path,
    context: &Context,
) -> Result<std::process::ExitStatus> {
    let mut command_line = line.to_string();
    for argument in extra {
        command_line.push(' ');
        command_line.push_str(&quote(argument));
    }

    let mut command = scripts::shell_command(&command_line);
    command.current_dir(cwd);
    command.env("PATH", path_with_bins(cwd, context));
    command.status().context("running command")
}

fn quote(value: &str) -> String {
    if value.is_empty() {
        return "\"\"".to_string();
    }
    if value.chars().any(|ch| ch.is_whitespace() || ch == '"') {
        format!("\"{}\"", value.replace('"', "\\\""))
    } else {
        value.to_string()
    }
}

fn path_with_bins(project: &Path, context: &Context) -> std::ffi::OsString {
    util::prepend_path(&[
        project.join("node_modules").join(".bin"),
        context.bin_dir.clone(),
    ])
}

fn node_version() -> Option<String> {
    let output = Command::new("node").arg("--version").output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn print_stats(context: &Context) {
    let stats = &context.stats;
    let copied = if stats.copied() > 0 {
        format!(", {} copied", stats.copied())
    } else {
        String::new()
    };
    println!(
        "{} {} downloaded ({}), {} reused from store, {} linked{}",
        util::dim("summary:"),
        stats.downloads(),
        util::human_bytes(stats.bytes()),
        stats.reused(),
        stats.linked(),
        copied
    );
}

fn print_help() {
    println!(
        "{}

{}

USAGE
  netc <command> [options]

PROJECT COMMANDS
  netc init                       create netc.json in the current folder
  netc add <pkg[@range]>...       install into the shared store and link here
  netc add -D <pkg>...            same, but save as a dev dependency
  netc install                    link everything in netc.json (uses the lockfile)
  netc remove <pkg>...            unlink from this project (add --purge to drop
                                  the package from the store too)
  netc list                       show this project's packages
  netc run <script> [args...]     run a script from netc.json
  netc exec <bin> [args...]       run a bin linked here or installed globally
  netc which <bin>                print the path of a bin

MACHINE COMMANDS
  netc add -g <pkg>...            install a tool once for the whole device
  netc list -g                    list globally installed tools
  netc remove -g <pkg>...         remove a global tool
  netc bin                        print the directory that holds global bins
  netc store [path|list|prune|verify]
  netc approve-builds [--pending] list and approve/deny lifecycle scripts
  netc approve-builds show <n>    print the scripts an entry would run, and each event's decision
  netc approve-builds approve <n> --event preinstall   decide one event, not the whole entry
  netc approve-builds approve --all   approve every pending entry at once (`deny --all` refuses)
  netc approve-builds export      write netc.approvals.json, so CI and teammates share decisions
  netc approve-builds export --check  exit non-zero when netc.approvals.json is out of date
  netc approve-builds log         show what lifecycle scripts have actually run
  netc approve-builds log --prune  keep only the newest 200 runs in the log
  netc approve-builds forget <n>  drop an entry nothing refers to any more
  netc approve-builds forget --stale  drop every entry nothing refers to
  netc doctor                     diagnose the store, links and PATH

OPTIONS
  -g, --global     operate on device-wide tools instead of this project
  -D, --save-dev   save as devDependency
      --copy       copy packages instead of linking (last-resort fallback)
      --offline    never touch the network; fail if something is not cached
      --ignore-scripts  skip preinstall/install/postinstall scripts
      --require-approvals  fail an install when a lifecycle event was skipped (CI)
      --pending    with approve-builds, list only entries awaiting a decision
      --check      with approve-builds, exit non-zero while anything is pending (CI); with
                   export, when netc.approvals.json differs from this machine
      --all        with approve-builds approve/deny, decide every pending entry
      --prune      with approve-builds log, keep only the newest 200 runs
      --json       with approve-builds, print only the rows as JSON `[{{number,key,status}}]`
      --expire <days>  with approve-builds, file approvals older than N days back to pending
      --stale      with approve-builds forget, drop every entry nothing refers to
      --event <n>  with approve-builds approve/deny, decide one event (repeatable)
  -f, --force      re-download and re-extract
      --home <dir> override the store location (also NETC_HOME)
      --registry <url>  override the registry (also NETC_REGISTRY)

HOW IT STORES THINGS
  Every package version is extracted once into
    {}
  and projects only get a link ({}) to it, so a package
  installed by one project is reused by every other project on this machine —
  including projects on another drive or on a USB stick.

EXAMPLES
  netc add cowsay
  npx cowsay \"hello\"   # or: netc exec cowsay hello
  netc add -g typescript
  netc approve-builds approve 1
  netc doctor",
        util::bold("netc — install once, use everywhere"),
        util::dim(&format!("v{VERSION} · device-global package manager")),
        util::dim("<NETC_HOME>/store/v1/packages"),
        util::dim("node_modules/<name> → store")
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approval(project: bool) -> crate::config::ApprovalEntry {
        crate::config::ApprovalEntry {
            integrity: String::new(),
            status: crate::config::ApprovalStatus::Pending,
            approved_at: 0,
            project,
            scripts: Default::default(),
            tree: String::new(),
            events: Default::default(),
            volume: None,
        }
    }

    fn forget_context(tag: &str) -> (std::path::PathBuf, Context) {
        let home = std::env::temp_dir().join(format!("netc-forget-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let context = Context::load(Some(home.clone()), None, true, false).unwrap();
        (home, context)
    }

    fn forget(context: &Context, flags: &Flags, params: &[&str]) -> Result<u8> {
        let params: Vec<String> = params.iter().map(|part| part.to_string()).collect();
        command_approve_builds(context, flags, &params)
    }

    #[test]
    fn forget_drops_the_entry_the_number_names() {
        let (home, context) = forget_context("number");
        crate::config::record_pending_approval(
            &context,
            "aaa",
            "1.0.0",
            Some("sha512-a"),
            &Default::default(),
        )
        .unwrap();
        crate::config::record_pending_approval(
            &context,
            "bbb",
            "1.0.0",
            Some("sha512-b"),
            &Default::default(),
        )
        .unwrap();

        assert_eq!(
            forget(&context, &Flags::default(), &["forget", "1"]).unwrap(),
            0
        );
        let approvals = crate::config::load_approvals_or_error(&context).unwrap();
        assert!(!approvals.contains_key("aaa@1.0.0"));
        assert!(approvals.contains_key("bbb@1.0.0"));

        // A key nobody recorded is named, not silently ignored.
        let error = forget(&context, &Flags::default(), &["forget", "aaa@1.0.0"])
            .unwrap_err()
            .to_string();
        assert!(error.contains("is not an approval entry"), "{error}");

        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn stale_forget_keeps_what_a_live_project_still_pins() {
        let (home, context) = forget_context("stale");
        let live_project = home.join("live");
        let moved_away = home.join("moved-away");
        std::fs::create_dir_all(&live_project).unwrap();

        let mut approvals = std::collections::BTreeMap::new();
        approvals.insert("kept@1.0.0".to_string(), approval(false));
        approvals.insert("unpinned@1.0.0".to_string(), approval(false));
        approvals.insert(crate::config::project_key(&moved_away), approval(true));
        crate::config::save_approvals(&context, &approvals).unwrap();

        // Only `kept@1.0.0` is pinned by a project that still exists and still lists it.
        let root = crate::config::project_key(&live_project);
        let mut registry = std::collections::BTreeMap::new();
        registry.insert(
            "kept@1.0.0".to_string(),
            crate::config::RegistryEntry {
                name_version: "kept@1.0.0".to_string(),
                projects: std::collections::BTreeMap::from([(
                    root,
                    crate::config::RegistryProject {
                        added_at: 1,
                        dependencies: std::collections::BTreeMap::from([(
                            "kept".to_string(),
                            "1.0.0".to_string(),
                        )]),
                    },
                )]),
            },
        );
        crate::config::save_registry(&context, &registry).unwrap();

        let stale = Flags {
            stale: true,
            ..Flags::default()
        };
        assert_eq!(forget(&context, &stale, &["forget"]).unwrap(), 0);

        let left = crate::config::load_approvals_or_error(&context).unwrap();
        assert!(
            left.contains_key("kept@1.0.0"),
            "a version a live project pins must stay: {left:?}"
        );
        assert!(!left.contains_key("unpinned@1.0.0"));
        assert!(!left.contains_key(&crate::config::project_key(&moved_away)));

        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn forget_stale_rejects_an_entry_argument() {
        let (home, context) = forget_context("stale-argument");
        crate::config::record_pending_approval(
            &context,
            "pkg",
            "1.0.0",
            Some("sha512-a"),
            &Default::default(),
        )
        .unwrap();
        let stale = Flags {
            stale: true,
            ..Flags::default()
        };

        // Asking for one entry and for every stale entry at once is ambiguous, not harmless.
        let error = forget(&context, &stale, &["forget", "1"])
            .unwrap_err()
            .to_string();
        assert!(error.contains("takes no entry"), "{error}");

        let left = crate::config::load_approvals_or_error(&context).unwrap();
        assert!(
            left.contains_key("pkg@1.0.0"),
            "a rejected invocation must forget nothing: {left:?}"
        );

        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn an_unreadable_registry_leaves_package_approvals_alone() {
        let (home, context) = forget_context("unreadable");
        let gone = home.join("gone");
        let mut approvals = std::collections::BTreeMap::new();
        approvals.insert("pkg@1.0.0".to_string(), approval(false));
        approvals.insert(crate::config::project_key(&gone), approval(true));
        crate::config::save_approvals(&context, &approvals).unwrap();
        std::fs::write(home.join("registry.json"), b"{ not json").unwrap();

        let stale = Flags {
            stale: true,
            ..Flags::default()
        };
        assert_eq!(forget(&context, &stale, &["forget"]).unwrap(), 0);

        // A registry that cannot be read says nothing about what is pinned, so only the
        // project that is visibly gone is forgotten.
        let left = crate::config::load_approvals_or_error(&context).unwrap();
        assert!(
            left.contains_key("pkg@1.0.0"),
            "package approvals must survive without a registry: {left:?}"
        );
        assert!(!left.contains_key(&crate::config::project_key(&gone)));

        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn changes_since_a_decision_trim_the_shared_lines() {
        let mut recorded = std::collections::BTreeMap::new();
        recorded.insert(
            "postinstall".to_string(),
            "npm run build\nnode report.js\necho done".to_string(),
        );
        recorded.insert("preinstall".to_string(), "echo setup".to_string());
        // In the order `install_events` yields, which is what `show` passes in.
        let current = vec![
            ("install".to_string(), "node-gyp rebuild".to_string()),
            (
                "postinstall".to_string(),
                "npm run build\nnode upload.js\necho done".to_string(),
            ),
        ];

        let changes = script_changes(&recorded, &current);
        // Only the edited line shows, not the whole body it sits in.
        assert_eq!(
            changes,
            [
                (
                    "install".to_string(),
                    Vec::<String>::new(),
                    vec!["node-gyp rebuild".to_string()]
                ),
                (
                    "postinstall".to_string(),
                    vec!["node report.js".to_string()],
                    vec!["node upload.js".to_string()]
                ),
                // A recorded event that is gone counts as a change too.
                (
                    "preinstall".to_string(),
                    vec!["echo setup".to_string()],
                    Vec::<String>::new()
                ),
            ]
        );

        // An unchanged body produces no diff at all.
        let mut unchanged = std::collections::BTreeMap::new();
        unchanged.insert("preinstall".to_string(), "echo setup".to_string());
        assert!(script_changes(
            &unchanged,
            &[("preinstall".to_string(), "echo setup".to_string())]
        )
        .is_empty());
    }

    #[test]
    fn approving_an_entry_without_an_integrity_is_refused() {
        let home = std::env::temp_dir().join(format!("netc-unpinned-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let context = Context::load(Some(home.clone()), None, true, false).unwrap();
        // A registry that publishes no integrity leaves the entry with nothing to pin.
        crate::config::record_pending_approval(
            &context,
            "loose",
            "1.0.0",
            None,
            &Default::default(),
        )
        .unwrap();

        let error = command_approve_builds(
            &context,
            &Flags::default(),
            &["approve".to_string(), "1".to_string()],
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("no recorded integrity"), "{error}");

        // Refused, and nothing recorded: the entry is still undecided.
        let approvals = crate::config::load_approvals_or_error(&context).unwrap();
        assert_eq!(
            approvals["loose@1.0.0"].status,
            crate::config::ApprovalStatus::Pending
        );

        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn check_fails_while_anything_is_pending() {
        let home = std::env::temp_dir().join(format!("netc-check-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let context = Context::load(Some(home.clone()), None, true, false).unwrap();
        let check = Flags {
            check: true,
            ..Flags::default()
        };

        // Nothing recorded: nothing for CI to complain about.
        assert_eq!(command_approve_builds(&context, &check, &[]).unwrap(), 0);

        crate::config::record_pending_approval(
            &context,
            "core-js",
            "3.51.0",
            Some("sha512-a"),
            &Default::default(),
        )
        .unwrap();
        // A skipped script is invisible to a build's exit status, so the check supplies one.
        assert_eq!(command_approve_builds(&context, &check, &[]).unwrap(), 1);

        // A recorded decision clears the gate.
        let decide = ["approve".to_string(), "1".to_string()];
        assert_eq!(
            command_approve_builds(&context, &check, &decide).unwrap(),
            0
        );
        assert_eq!(command_approve_builds(&context, &check, &[]).unwrap(), 0);

        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_hand_typed_path_names_the_recorded_entry() {
        let dir = std::env::temp_dir().join(format!("netc-show-key-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let recorded = crate::config::project_key(&dir);
        let mut approvals = std::collections::BTreeMap::new();
        approvals.insert(recorded.clone(), approval(true));
        let listed = listed_entries(&approvals);

        // The key the listing prints resolves as typed...
        assert_eq!(resolve_approval_key(&listed, &recorded).unwrap(), recorded);
        // ...and so does the path a person would type, with forward slashes. `approve`,
        // `deny` and `show` all resolve their argument this way.
        let typed = dir.to_string_lossy().replace('\\', "/");
        assert_eq!(resolve_approval_key(&listed, &typed).unwrap(), recorded);
        // Numbers still pick by position.
        assert_eq!(resolve_approval_key(&listed, "1").unwrap(), recorded);
        // Something that matches nothing keeps the key as typed, so the error names it.
        assert_eq!(
            resolve_approval_key(&listed, "nope@1.0.0").unwrap(),
            "nope@1.0.0"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn show_names_what_the_decision_is_pinned_to() {
        let mut package = approval(false);
        // No integrity means the approval was not pinned to any bytes: say so.
        assert_eq!(
            pin_line(&package),
            ("integrity", "none recorded".to_string())
        );
        package.integrity = "sha512-7bDKx".to_string();
        assert_eq!(
            pin_line(&package),
            ("integrity", "sha512-7bDKx".to_string())
        );

        // A project entry pins its scripts' fingerprint, so it is not called an integrity.
        let mut project = approval(true);
        project.integrity = "3f9a".to_string();
        assert_eq!(
            pin_line(&project),
            ("scripts fingerprint", "3f9a".to_string())
        );
    }

    #[test]
    fn show_reads_the_scripts_an_entry_would_run() {
        let home = std::env::temp_dir().join(format!("netc-show-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let context = Context::load(Some(home.clone()), None, true, false).unwrap();

        let dir = std::env::temp_dir().join(format!("netc-show-project-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("netc.json"),
            r#"{"name":"demo","version":"0.0.0","private":true,"scripts":{"preinstall":"echo pre","test":"echo test","postinstall":"echo one\necho two"}}"#,
        )
        .unwrap();
        let project = manifest::load(&dir).unwrap().unwrap();
        let mut entry = approval(true);
        entry.integrity = crate::config::project_scripts_hash(&project);
        let shown = approval_scripts(&context, &crate::config::project_key(&dir), &entry).unwrap();
        // Only the gated events, in npm's order: `test` is a `netc run` helper, not a gate.
        assert_eq!(
            shown,
            [
                ("preinstall".to_string(), "echo pre".to_string()),
                ("postinstall".to_string(), "echo one\necho two".to_string()),
            ]
        );

        // A package entry shows the code in its extracted store copy.
        let stored = store::package_dir(&context, "demo", "1.0.0");
        std::fs::create_dir_all(&stored).unwrap();
        std::fs::write(
            stored.join("package.json"),
            r#"{"name":"demo","scripts":{"install":"node-gyp rebuild"}}"#,
        )
        .unwrap();
        assert_eq!(
            approval_scripts(&context, "demo@1.0.0", &approval(false)).unwrap(),
            [("install".to_string(), "node-gyp rebuild".to_string())]
        );

        // A tarball that is not in the store has no readable scripts: say so, never guess.
        let error = approval_scripts(&context, "missing@2.0.0", &approval(false))
            .unwrap_err()
            .to_string();
        assert!(error.contains("not in the store"), "{error}");

        let _ = std::fs::remove_dir_all(&home);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_approved_rows_carry_a_date() {
        let mut approved = approval(false);
        approved.status = crate::config::ApprovalStatus::Approved;
        approved.approved_at = 1_700_000_000;
        assert_eq!(decision_column(&approved), "approved 2023-11-14");

        // `deny` leaves approved_at stale, so a denial must not claim an approval date.
        let mut denied = approved.clone();
        denied.status = crate::config::ApprovalStatus::Denied;
        assert_eq!(decision_column(&denied), "denied");

        // An approval recorded without a time is not dated to the epoch.
        let mut untimed = approved.clone();
        untimed.approved_at = 0;
        assert_eq!(decision_column(&untimed), "approved");

        assert_eq!(decision_column(&approval(true)), "pending");
    }

    #[test]
    fn approval_arguments_resolve_list_numbers_and_keys() {
        let path = String::from("\\\\?\\C:\\work\\app");
        let package = String::from("core-js@3.51.0");
        let project_entry = approval(true);
        let package_entry = approval(false);
        let listed = vec![(&path, &project_entry), (&package, &package_entry)];

        // List numbers are 1-based, matching what `netc approve-builds` prints.
        assert_eq!(resolve_approval_key(&listed, "1").unwrap(), path.as_str());
        assert_eq!(
            resolve_approval_key(&listed, "2").unwrap(),
            package.as_str()
        );

        // A named entry still resolves, and is not mistaken for a number.
        assert_eq!(
            resolve_approval_key(&listed, "core-js@3.51.0").unwrap(),
            "core-js@3.51.0"
        );

        // Numbers off either end are reported instead of being treated as keys.
        assert!(resolve_approval_key(&listed, "3").is_err());
        assert!(resolve_approval_key(&listed, "0").is_err());
        assert!(resolve_approval_key(&[], "1").is_err());
    }

    #[test]
    fn every_recorded_decision_is_reachable_by_number() {
        let mut approvals = std::collections::BTreeMap::new();
        approvals.insert("core-js@3.51.0".to_string(), approval(false));
        let mut denied_project = approval(true);
        denied_project.status = crate::config::ApprovalStatus::Denied;
        approvals.insert(String::from("\\\\?\\C:\\work\\app"), denied_project);
        let mut already_approved = approval(false);
        already_approved.status = crate::config::ApprovalStatus::Approved;
        approvals.insert("left-pad@1.0.0".to_string(), already_approved);

        // Keyed order: the path sorts before the package names.
        let listed = listed_entries(&approvals);
        assert_eq!(
            resolve_approval_key(&listed, "1").unwrap(),
            "\\\\?\\C:\\work\\app"
        );
        assert_eq!(
            resolve_approval_key(&listed, "2").unwrap(),
            "core-js@3.51.0"
        );
        // An approved build is listed too, so it can be revoked by number.
        assert_eq!(
            resolve_approval_key(&listed, "3").unwrap(),
            "left-pad@1.0.0"
        );
    }

    #[test]
    fn the_pending_filter_keeps_full_list_numbers() {
        let mut approvals = std::collections::BTreeMap::new();
        let mut approved = approval(false);
        approved.status = crate::config::ApprovalStatus::Approved;
        approvals.insert("aaa@1.0.0".to_string(), approved);
        approvals.insert("bbb@1.0.0".to_string(), approval(false));
        let listed = listed_entries(&approvals);

        let rows: Vec<String> = listing_rows(&listed, true)
            .into_iter()
            .map(|(number, key, _)| format!("{number}:{key}"))
            .collect();
        assert_eq!(rows, ["2:bbb@1.0.0"]);
        // The hidden entry keeps its place, so the number from the filtered view resolves.
        assert_eq!(resolve_approval_key(&listed, "2").unwrap(), "bbb@1.0.0");
        assert_eq!(listing_rows(&listed, false).len(), 2);
    }

    #[test]
    fn a_decision_does_not_renumber_the_list() {
        let mut approvals = std::collections::BTreeMap::new();
        for key in ["aaa@1.0.0", "bbb@1.0.0", "ccc@1.0.0"] {
            approvals.insert(key.to_string(), approval(false));
        }
        let numbers =
            |approvals: &std::collections::BTreeMap<String, crate::config::ApprovalEntry>| {
                let listed = listed_entries(approvals);
                (1..=listed.len())
                    .map(|number| resolve_approval_key(&listed, &number.to_string()).unwrap())
                    .collect::<Vec<String>>()
            };
        let before = numbers(&approvals);

        // Deciding an entry changes its status word, not its position.
        approvals.get_mut("bbb@1.0.0").unwrap().status = crate::config::ApprovalStatus::Denied;
        assert_eq!(numbers(&approvals), before);
    }
}
