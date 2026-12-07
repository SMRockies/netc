//! The project script diff through the real binary: approve a project, edit its
//! `postinstall` the way a `git pull` would, install again, and read the change back out of
//! `netc approve-builds show`. Project scripts need no registry, so the test runs offline.

mod support;

use support::netc_offline;

const BEFORE: &str = r#"{"name":"demo-app","version":"0.0.1","private":true,"scripts":{"postinstall":"npm run build\nnode report.js\necho done"}}"#;
const AFTER: &str = r#"{"name":"demo-app","version":"0.0.1","private":true,"scripts":{"postinstall":"npm run build\nnode upload.js\necho done"}}"#;

#[test]
fn show_prints_the_lines_a_project_script_edit_changed() {
    let root = support::temp_root("project-diff");
    let home = root.join("home");
    let project = root.join("project");
    std::fs::create_dir_all(&home).expect("creating the fake home");
    std::fs::create_dir_all(&project).expect("creating the project");
    let run = |args: &[&str]| netc_offline(&home, &project, args);

    std::fs::write(project.join("netc.json"), BEFORE).expect("writing the project manifest");
    let first = run(&["install"]);
    assert!(
        first.status.success(),
        "install failed: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    let approved = run(&["approve-builds", "approve", "1"]);
    assert!(
        approved.status.success(),
        "approving failed: {}",
        String::from_utf8_lossy(&approved.stderr)
    );

    // Nothing has changed yet, so the detail view has nothing to compare against.
    let quiet = run(&["approve-builds", "show", "1"]);
    let quiet_out = String::from_utf8_lossy(&quiet.stdout);
    assert!(
        !quiet_out.contains("changed since the recorded decision"),
        "no diff should be shown before an edit: {quiet_out}"
    );

    // The edit lands, and the next install files the entry back to pending.
    std::fs::write(project.join("netc.json"), AFTER).expect("editing the project manifest");
    let second = run(&["install"]);
    assert!(
        second.status.success(),
        "reinstall failed: {}",
        String::from_utf8_lossy(&second.stderr)
    );

    let shown = run(&["approve-builds", "show", "1"]);
    let out = String::from_utf8_lossy(&shown.stdout);
    assert!(
        shown.status.success(),
        "show failed: {}",
        String::from_utf8_lossy(&shown.stderr)
    );
    assert!(
        out.contains("changed since the recorded decision: postinstall"),
        "the changed event should be named: {out}"
    );
    assert!(
        out.contains("- node report.js") && out.contains("+ node upload.js"),
        "the removed and added lines should both print: {out}"
    );
    // The lines both versions share are context, not part of the edit.
    assert!(
        !out.contains("- npm run build") && !out.contains("+ npm run build"),
        "unchanged lines should not be diffed: {out}"
    );

    // Approving again covers the new body, so the diff resets rather than repeating forever.
    assert!(run(&["approve-builds", "approve", "1"]).status.success());
    let after = run(&["approve-builds", "show", "1"]);
    let after_out = String::from_utf8_lossy(&after.stdout);
    assert!(
        !after_out.contains("changed since the recorded decision"),
        "the diff should clear once the edit is approved: {after_out}"
    );

    let _ = std::fs::remove_dir_all(&root);
}
