//! `netc approve-builds approve --all` and `deny --all`: a first install files several
//! entries, and one command should decide them all.

mod support;

use support::{netc, temp_root, FakeRegistry};

const PROJECT: &str = r#"{"name":"app","version":"0.0.0","private":true,"scripts":{"postinstall":"echo project > project.txt"},"dependencies":{}}"#;

fn scratch(root: &std::path::Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let home = root.join("home");
    let project = root.join("project");
    std::fs::create_dir_all(&home).expect("creating the fake home");
    std::fs::create_dir_all(&project).expect("creating the project");
    std::fs::write(project.join("netc.json"), PROJECT).expect("writing the project manifest");
    (home, project)
}

#[test]
fn approve_all_decides_every_pending_entry() {
    let registry = FakeRegistry::start_with_runnable_script();
    let root = temp_root("approve-all");
    let (home, project) = scratch(&root);
    let run = |args: &[&str]| netc(&home, &registry.base, &project, args);

    // Two entries are pending: the project's own postinstall and the package install.
    assert!(run(&["install"]).status.success());
    assert!(run(&["add", "demo@1.0.0"]).status.success());
    let all = run(&["approve-builds", "approve", "--all"]);
    let out = String::from_utf8_lossy(&all.stdout);
    assert!(all.status.success(), "{out}");
    assert!(
        out.contains("Approved 2 pending entries"),
        "both entries should be decided: {out}"
    );
    assert!(run(&["approve-builds", "--check"]).status.success());

    // Both scripts now run, and the package's approval was pinned to its copy.
    let installed = run(&["install"]);
    assert!(
        installed.status.success(),
        "install failed: {}",
        String::from_utf8_lossy(&installed.stderr)
    );
    assert!(
        project.join("project.txt").exists(),
        "the project script runs"
    );
    let log = String::from_utf8_lossy(&run(&["approve-builds", "log"]).stdout).to_string();
    assert!(log.contains("postinstall"), "{log}");
    assert!(log.contains("install"), "{log}");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn deny_all_closes_every_pending_entry() {
    let registry = FakeRegistry::start_with_runnable_script();
    let root = temp_root("deny-all");
    let (home, project) = scratch(&root);
    let run = |args: &[&str]| netc(&home, &registry.base, &project, args);

    assert!(run(&["install"]).status.success());
    assert!(run(&["add", "demo@1.0.0"]).status.success());
    let all = run(&["approve-builds", "deny", "--all"]);
    let out = String::from_utf8_lossy(&all.stdout);
    assert!(all.status.success(), "{out}");
    assert!(
        out.contains("Denied 2 pending entries"),
        "both entries should be refused: {out}"
    );
    assert!(run(&["approve-builds", "--check"]).status.success());

    assert!(run(&["install"]).status.success());
    assert!(
        !project.join("project.txt").exists(),
        "a refused project script must not run"
    );
    let log = String::from_utf8_lossy(&run(&["approve-builds", "log"]).stdout).to_string();
    assert!(
        log.contains("no lifecycle scripts have run"),
        "nothing may run: {log}"
    );

    let _ = std::fs::remove_dir_all(&root);
}
