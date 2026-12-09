//! A fresh checkout starts from the repository's `netc.approvals.json`: `netc install` adopts
//! the decision for a package its lockfile pins, so the approved build runs without anyone
//! deciding by hand. A key outside the lockfile is not adopted, because approvals are per
//! device and one repository must not approve what another project installs.

mod support;

use std::path::{Path, PathBuf};

use support::{netc, temp_root, FakeRegistry};

const MANIFEST: &str =
    r#"{"name":"app","version":"0.0.0","private":true,"dependencies":{"demo":"^1.0.0"}}"#;

fn scratch(root: &Path) -> (PathBuf, PathBuf) {
    let home = root.join("home");
    let project = root.join("project");
    std::fs::create_dir_all(&home).expect("creating the fresh home");
    std::fs::create_dir_all(&project).expect("creating the project");
    std::fs::write(project.join("netc.json"), MANIFEST).expect("writing the project manifest");
    (home, project)
}

/// The lockfile a checkout would carry: `demo@1.0.0`, pinned to the bytes the registry serves.
fn write_lock(project: &Path, registry: &FakeRegistry) {
    let lock = serde_json::json!({
        "lockfileVersion": 1,
        "storeVersion": "v1",
        "importers": { ".": { "dependencies": { "demo": "1.0.0" } } },
        "packages": {
            "demo@1.0.0": {
                "name": "demo",
                "version": "1.0.0",
                "integrity": registry.integrity,
                "resolved": format!("{}/demo/-/demo-1.0.0.tgz", registry.base),
                "dependencies": {}
            }
        }
    });
    std::fs::write(
        project.join("netc.lock.json"),
        serde_json::to_string_pretty(&lock).expect("serialising the lockfile"),
    )
    .expect("writing the lockfile");
}

/// The committed decisions: one package the lockfile pins, one it does not.
fn write_committed_approvals(project: &Path, registry: &FakeRegistry) {
    let file = serde_json::json!({
        "version": 1,
        "approvals": {
            "demo@1.0.0": {
                "integrity": registry.integrity,
                "scripts": { "install": "echo built" }
            },
            "outside@1.0.0": {
                "integrity": "sha512-outside",
                "scripts": { "install": "echo outside" }
            }
        }
    });
    std::fs::write(
        project.join("netc.approvals.json"),
        serde_json::to_string_pretty(&file).expect("serialising the committed approvals"),
    )
    .expect("writing the committed approvals");
}

fn device_approvals(home: &Path) -> serde_json::Value {
    let text = std::fs::read_to_string(home.join("approved.json")).expect("the device approvals");
    serde_json::from_str(&text).expect("the device approvals are JSON")
}

#[test]
fn a_fresh_checkout_runs_the_adopted_build_and_ignores_an_unpinned_key() {
    let registry = FakeRegistry::start_with_runnable_script();
    let root = temp_root("adopt-package-approvals");
    let (home, project) = scratch(&root);
    write_lock(&project, &registry);
    write_committed_approvals(&project, &registry);
    let run = |args: &[&str]| netc(&home, &registry.base, &project, args);

    let installed = run(&["install"]);
    assert!(
        installed.status.success(),
        "install failed: {}",
        String::from_utf8_lossy(&installed.stderr)
    );

    // The adopted decision ran the approved event.
    let log = String::from_utf8_lossy(&run(&["approve-builds", "log"]).stdout).to_string();
    assert!(
        log.contains("demo@1.0.0") && log.contains("install") && log.contains("ok"),
        "the adopted build should have run: {log}"
    );

    // The device carries the pinned decision, and nothing for the key the lockfile does not pin.
    let approvals = device_approvals(&home);
    assert_eq!(
        approvals["demo@1.0.0"]["status"], "Approved",
        "the pinned decision is adopted: {approvals}"
    );
    assert!(
        approvals.get("outside@1.0.0").is_none(),
        "a key outside the lockfile is not adopted: {approvals}"
    );

    // Nothing is left to decide, so a CI check after this install passes.
    assert!(
        run(&["approve-builds", "--check"]).status.success(),
        "the adopted decision should leave nothing pending"
    );

    let _ = std::fs::remove_dir_all(&root);
}
