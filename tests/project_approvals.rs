//! A committed `netc.approvals.json` lets a second machine — a teammate's laptop, a CI
//! runner — satisfy the gate without anyone approving by hand there.

mod support;

use std::path::{Path, PathBuf};
use support::{netc, temp_root, FakeRegistry};

fn scratch_project(root: &Path) -> PathBuf {
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("creating the project");
    std::fs::write(
        project.join("netc.json"),
        r#"{"name":"app","version":"0.0.0","private":true,"dependencies":{}}"#,
    )
    .expect("writing the project manifest");
    project
}

#[test]
fn a_committed_file_satisfies_the_gate_on_another_machine() {
    let registry = FakeRegistry::start_with_runnable_script();
    let root = temp_root("project-approvals");
    let project = scratch_project(&root);
    let first = root.join("home-a");
    std::fs::create_dir_all(&first).expect("creating the first home");

    assert!(
        netc(&first, &registry.base, &project, &["add", "demo@1.0.0"])
            .status
            .success()
    );
    assert!(netc(
        &first,
        &registry.base,
        &project,
        &["approve-builds", "approve", "1"]
    )
    .status
    .success());
    let exported = netc(
        &first,
        &registry.base,
        &project,
        &["approve-builds", "export"],
    );
    assert!(
        exported.status.success(),
        "export failed: {}",
        String::from_utf8_lossy(&exported.stderr)
    );
    let file = std::fs::read_to_string(project.join("netc.approvals.json"))
        .expect("the approvals file should exist");
    assert!(
        file.contains("\"demo@1.0.0\""),
        "the approved package should be in it: {file}"
    );
    assert!(
        file.contains("\"sha"),
        "the tarball pin should be in it: {file}"
    );

    // A fresh device: the committed decision is enough, so the build runs without asking.
    let second = root.join("home-b");
    std::fs::create_dir_all(&second).expect("creating the second home");
    let installed = netc(&second, &registry.base, &project, &["install"]);
    let out = String::from_utf8_lossy(&installed.stdout);
    assert!(
        installed.status.success(),
        "install failed: {}",
        String::from_utf8_lossy(&installed.stderr)
    );
    assert!(
        out.contains("demo@1.0.0 install"),
        "the approved script should run: {out}"
    );
    let check = netc(
        &second,
        &registry.base,
        &project,
        &["approve-builds", "--check"],
    );
    assert!(
        check.status.success(),
        "nothing should be pending: {}",
        String::from_utf8_lossy(&check.stdout)
    );

    // A file that fell behind this machine's decisions is called out, so `export` is not
    // forgotten after approving something new.
    std::fs::write(
        project.join("netc.approvals.json"),
        "{\"version\":1,\"approvals\":{}}",
    )
    .expect("emptying the approvals file");
    let stale = netc(&second, &registry.base, &project, &["install"]);
    let stale_err = String::from_utf8_lossy(&stale.stderr);
    assert!(
        stale.status.success(),
        "a stale file is a warning, not a failure: {stale_err}"
    );
    assert!(
        stale_err.contains("netc.approvals.json is out of date for demo@1.0.0"),
        "the out-of-date file should be reported: {stale_err}"
    );
    assert!(
        stale_err.contains("netc approve-builds export"),
        "the warning should say how to fix it: {stale_err}"
    );

    // The same project without the file leaves the gate closed on a third device.
    std::fs::remove_file(project.join("netc.approvals.json")).expect("removing the file");
    let third = root.join("home-c");
    std::fs::create_dir_all(&third).expect("creating the third home");
    let blocked = netc(&third, &registry.base, &project, &["install"]);
    let blocked_out = String::from_utf8_lossy(&blocked.stdout);
    assert!(blocked.status.success());
    assert!(
        !blocked_out.contains("demo@1.0.0 install"),
        "without the file nothing may run: {blocked_out}"
    );
    let denied = netc(
        &third,
        &registry.base,
        &project,
        &["approve-builds", "--check"],
    );
    assert!(
        !denied.status.success(),
        "the gate should still ask on a device with no decision"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_committed_refusal_of_one_event_travels_with_the_file() {
    let registry = FakeRegistry::start_with_two_events();
    let root = temp_root("project-approvals-events");
    let project = scratch_project(&root);
    let first = root.join("home-a");
    std::fs::create_dir_all(&first).expect("creating the first home");
    let run = |home: &Path, args: &[&str]| netc(home, &registry.base, &project, args);

    assert!(run(&first, &["add", "demo@1.0.0"]).status.success());
    // One event approved, the other refused, then both are committed together.
    assert!(run(
        &first,
        &["approve-builds", "approve", "1", "--event", "postinstall"]
    )
    .status
    .success());
    assert!(run(
        &first,
        &["approve-builds", "deny", "1", "--event", "preinstall"]
    )
    .status
    .success());
    assert!(run(&first, &["approve-builds", "export"]).status.success());

    let committed =
        std::fs::read_to_string(project.join("netc.approvals.json")).expect("the exported file");
    assert!(
        committed.contains("preinstall") && committed.contains("Denied"),
        "the refusal should be in the file: {committed}"
    );

    // A second machine starts from that file, and only the approved event runs.
    let second = root.join("home-b");
    std::fs::create_dir_all(&second).expect("creating the second home");
    assert!(run(&second, &["add", "demo@1.0.0"]).status.success());
    let log = String::from_utf8_lossy(&run(&second, &["approve-builds", "log"]).stdout).to_string();
    assert!(log.contains("postinstall"), "{log}");
    assert!(
        !log.contains("preinstall"),
        "the committed refusal should hold here too: {log}"
    );
    assert!(run(&second, &["approve-builds", "--check"])
        .status
        .success());

    let _ = std::fs::remove_dir_all(&root);
}
