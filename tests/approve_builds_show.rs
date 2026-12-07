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

    // Installing an unapproved package with lifecycle scripts files the pending entry.
    let added = netc(&home, &registry.base, &project, &["add", "demo@1.0.0"]);
    assert!(
        added.status.success(),
        "installing should succeed: {}",
        String::from_utf8_lossy(&added.stderr)
    );

    let shown = netc(
        &home,
        &registry.base,
        &project,
        &["approve-builds", "show", "1"],
    );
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
    // The scripts come from the extracted store copy, which is the code that would run.
    assert!(
        out.contains("install:") && out.contains("node build.js"),
        "the store copy's scripts should print: {out}"
    );

    // Recording the decision changes the header, never the artifact it names.
    let approved = netc(
        &home,
        &registry.base,
        &project,
        &["approve-builds", "approve", "1"],
    );
    assert!(
        approved.status.success(),
        "approving should succeed: {}",
        String::from_utf8_lossy(&approved.stderr)
    );
    let after = netc(
        &home,
        &registry.base,
        &project,
        &["approve-builds", "show", "1"],
    );
    let after_out = String::from_utf8_lossy(&after.stdout);
    assert!(
        after_out.contains("demo@1.0.0 approved"),
        "the decision should show in the header: {after_out}"
    );
    assert!(
        after_out.contains(&registry.integrity),
        "the pinned artifact should not change with the decision: {after_out}"
    );

    // A number that names nothing stays an error rather than an empty view.
    let missing = netc(
        &home,
        &registry.base,
        &project,
        &["approve-builds", "show", "9"],
    );
    assert!(!missing.status.success());
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("there is no approval 9"),
        "unexpected error: {}",
        String::from_utf8_lossy(&missing.stderr)
    );

    let _ = std::fs::remove_dir_all(&root);
}
