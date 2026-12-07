//! An upgrade through the real binary: approve `demo@1.0.0`, install `demo@2.0.0`, and
//! `show` must name what the new release added instead of starting from a blank slate.

mod support;

use support::{netc, temp_root, FakeRegistry};

#[test]
fn show_names_the_script_an_upgrade_added() {
    let registry = FakeRegistry::start_with_upgrade();
    let root = temp_root("upgrade-diff");
    let home = root.join("home");
    let project = root.join("project");
    std::fs::create_dir_all(&home).expect("creating the fake home");
    std::fs::create_dir_all(&project).expect("creating the project");
    std::fs::write(
        project.join("netc.json"),
        r#"{"name":"app","version":"0.0.0","private":true,"dependencies":{}}"#,
    )
    .expect("writing the project manifest");
    let run = |args: &[&str]| netc(&home, &registry.base, &project, args);

    let first = run(&["add", "demo@1.0.0"]);
    assert!(
        first.status.success(),
        "installing 1.0.0 failed: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert!(run(&["approve-builds", "approve", "1"]).status.success());

    let second = run(&["add", "demo@2.0.0"]);
    assert!(
        second.status.success(),
        "installing 2.0.0 failed: {}",
        String::from_utf8_lossy(&second.stderr)
    );

    let shown = run(&["approve-builds", "show", "demo@2.0.0"]);
    let out = String::from_utf8_lossy(&shown.stdout);
    assert!(
        shown.status.success(),
        "show failed: {}",
        String::from_utf8_lossy(&shown.stderr)
    );
    assert!(
        out.contains("changed since the recorded decision: preinstall"),
        "the added event should be named: {out}"
    );
    assert!(
        out.contains("+ node check.js"),
        "the added body should print: {out}"
    );
    // What both versions share is context, not the change.
    assert!(
        !out.contains("+ node build.js") && !out.contains("- node build.js"),
        "an unchanged script should not be diffed: {out}"
    );

    let _ = std::fs::remove_dir_all(&root);
}
