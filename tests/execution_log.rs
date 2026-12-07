//! `netc approve-builds log` answers what has actually executed on this machine — the
//! question the approvals file and the store cannot answer, since they only say what may run.

mod support;

use std::path::{Path, PathBuf};
use support::{netc, temp_root, FakeRegistry};

fn scratch(root: &Path) -> (PathBuf, PathBuf) {
    let home = root.join("home");
    let project = root.join("project");
    std::fs::create_dir_all(&home).expect("creating the fake home");
    std::fs::create_dir_all(&project).expect("creating the project");
    std::fs::write(
        project.join("netc.json"),
        r#"{"name":"app","version":"0.0.0","private":true,"dependencies":{}}"#,
    )
    .expect("writing the project manifest");
    (home, project)
}

#[test]
fn the_log_records_a_run_and_how_it_ended() {
    let registry = FakeRegistry::start_with_runnable_script();
    let root = temp_root("execution-log");
    let (home, project) = scratch(&root);
    let run = |args: &[&str]| netc(&home, &registry.base, &project, args);

    let empty = run(&["approve-builds", "log"]);
    assert!(
        String::from_utf8_lossy(&empty.stdout).contains("no lifecycle scripts have run"),
        "an empty log should say so: {}",
        String::from_utf8_lossy(&empty.stdout)
    );

    assert!(run(&["add", "demo@1.0.0"]).status.success());
    // Nothing ran yet: the scripts were skipped, so the log stays empty.
    let skipped = run(&["approve-builds", "log"]);
    assert!(
        String::from_utf8_lossy(&skipped.stdout).contains("no lifecycle scripts have run"),
        "a skipped build is not an execution"
    );

    assert!(run(&["approve-builds", "approve", "1"]).status.success());
    assert!(run(&["add", "demo@1.0.0"]).status.success());

    let log = run(&["approve-builds", "log"]);
    let out = String::from_utf8_lossy(&log.stdout);
    assert!(
        log.status.success(),
        "listing failed: {}",
        String::from_utf8_lossy(&log.stderr)
    );
    assert!(
        out.contains("demo@1.0.0") && out.contains("install") && out.contains("ok"),
        "the run should be listed: {out}"
    );
    assert!(
        out.contains("scripts "),
        "the listing should carry the scripts digest: {out}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_failed_run_is_recorded_with_its_exit_code() {
    let registry = FakeRegistry::start_with_failing_script();
    let root = temp_root("execution-log-failed");
    let (home, project) = scratch(&root);
    let run = |args: &[&str]| netc(&home, &registry.base, &project, args);

    assert!(run(&["add", "demo@1.0.0"]).status.success());
    assert!(run(&["approve-builds", "approve", "1"]).status.success());
    let failed = run(&["add", "demo@1.0.0"]);
    assert!(!failed.status.success(), "the install should fail");

    let log = run(&["approve-builds", "log"]);
    let out = String::from_utf8_lossy(&log.stdout);
    assert!(
        out.contains("failed (1)"),
        "a failed run should be recorded with its code: {out}"
    );

    let _ = std::fs::remove_dir_all(&root);
}
