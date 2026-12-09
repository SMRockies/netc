//! `netc approve-builds export --check`: CI must hear about an approval that was made on
//! this machine and never committed. The check reads the file, writes nothing, and exits
//! non-zero when the two disagree.

mod support;

use support::{netc, temp_root, FakeRegistry};

fn scratch(root: &std::path::Path) -> (std::path::PathBuf, std::path::PathBuf) {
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
fn export_check_reports_a_decision_the_file_does_not_carry() {
    let registry = FakeRegistry::start_with_runnable_script();
    let root = temp_root("export-check");
    let (home, project) = scratch(&root);
    let run = |args: &[&str]| netc(&home, &registry.base, &project, args);
    let file = project.join("netc.approvals.json");

    assert!(run(&["add", "demo@1.0.0"]).status.success());
    assert!(run(&["approve-builds", "approve", "1"]).status.success());

    // Nothing is committed yet, so the check fails and names what is missing.
    let missing = run(&["approve-builds", "export", "--check"]);
    let out = String::from_utf8_lossy(&missing.stdout);
    assert_eq!(
        missing.status.code(),
        Some(1),
        "a missing file must fail the check: {out}"
    );
    assert!(out.contains("demo@1.0.0"), "the entry is named: {out}");
    assert!(
        !file.exists(),
        "the check must not write the file it is checking"
    );

    // Exporting brings the two in line.
    assert!(run(&["approve-builds", "export"]).status.success());
    let before = std::fs::read_to_string(&file).expect("the exported file");
    let clean = run(&["approve-builds", "export", "--check"]);
    assert!(
        clean.status.success(),
        "a fresh export must pass: {}",
        String::from_utf8_lossy(&clean.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(&file).expect("the file is still there"),
        before,
        "the check must leave the file untouched"
    );

    // A later local decision the file does not carry fails the check again.
    assert!(run(&["approve-builds", "deny", "1"]).status.success());
    let stale = run(&["approve-builds", "export", "--check"]);
    let stale_out = String::from_utf8_lossy(&stale.stdout);
    assert_eq!(stale.status.code(), Some(1), "{stale_out}");
    assert!(
        stale_out.contains("not a decision here: demo@1.0.0"),
        "the file entry that no longer matches is named: {stale_out}"
    );

    // A deleted file is a difference too, not a quiet pass.
    std::fs::remove_file(&file).expect("removing the file");
    assert!(run(&["approve-builds", "approve", "1"]).status.success());
    assert_eq!(
        run(&["approve-builds", "export", "--check"]).status.code(),
        Some(1),
        "a deleted file must fail the check"
    );

    let _ = std::fs::remove_dir_all(&root);
}
