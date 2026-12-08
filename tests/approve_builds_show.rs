//! `netc approve-builds show` through the real binary: a package entry filed by an install,
//! and the header that names the artifact the decision is about. The unit tests cover the
//! resolution rules; this covers what a person actually sees.

mod support;

use support::{netc, FakeRegistry};

#[test]
fn show_names_a_packages_integrity_and_the_scripts_it_would_run() {
    let registry = FakeRegistry::start();
    let root = support::temp_root("show");
    let home = root.join("home");
    let project = root.join("project");
    std::fs::create_dir_all(&home).expect("creating the fake home");
    std::fs::create_dir_all(&project).expect("creating the project");
    std::fs::write(
        project.join("netc.json"),
        r#"{"name":"demo-app","version":"0.0.1","private":true}"#,
    )
    .expect("writing the project manifest");
    let run = |args: &[&str]| netc(&home, &registry.base, &project, args);

    // Installing an unapproved package with lifecycle scripts files the pending entry.
    let added = run(&["add", "demo@1.0.0"]);
    assert!(
        added.status.success(),
        "installing should succeed: {}",
        String::from_utf8_lossy(&added.stderr)
    );

    let shown = run(&["approve-builds", "show", "1"]);
    let out = String::from_utf8_lossy(&shown.stdout);
    assert!(
        shown.status.success(),
        "show failed: {}",
        String::from_utf8_lossy(&shown.stderr)
    );
    assert!(
        out.contains("demo@1.0.0 pending"),
        "the header should name the entry and its decision: {out}"
    );
    // The header carries the integrity the registry published, so the decision is visibly
    // about those bytes and not just a name.
    assert!(
        out.contains(&format!("integrity: {}", registry.integrity)),
        "the header should carry the published integrity: {out}"
    );
    // The scripts come from the extracted store copy, which is the code that would run, and
    // each one says what its own decision is.
    assert!(
        out.contains("install (pending):") && out.contains("node build.js"),
        "the store copy's scripts should print with their decisions: {out}"
    );

    // Recording the decision changes the status in the header, not the artifact it names.
    let approved = run(&["approve-builds", "approve", "1"]);
    assert!(
        approved.status.success(),
        "approving should succeed: {}",
        String::from_utf8_lossy(&approved.stderr)
    );
    let after = run(&["approve-builds", "show", "1"]);
    let after_out = String::from_utf8_lossy(&after.stdout);
    assert!(
        after_out.contains("demo@1.0.0 approved"),
        "the decision should show in the header: {after_out}"
    );

    let _ = std::fs::remove_dir_all(&root);
}
