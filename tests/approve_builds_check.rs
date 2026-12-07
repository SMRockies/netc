//! `approve-builds --check` through the real binary: a fixture project with a `postinstall`
//! installed into a throwaway home must fail the check, and approving must clear it. Project
//! scripts need no registry, so the test runs offline.

mod support;

use support::netc_offline;

const MANIFEST: &str =
    r#"{"name":"fixture","version":"0.0.0","private":true,"scripts":{"postinstall":"echo built"}}"#;

#[test]
fn check_fails_while_a_project_script_is_pending_and_passes_once_it_is_approved() {
    let root = support::temp_root("check-gate");
    let home = root.join("home");
    let project = root.join("project");
    std::fs::create_dir_all(&home).expect("creating the throwaway home");
    std::fs::create_dir_all(&project).expect("creating the fixture project");
    std::fs::write(project.join("netc.json"), MANIFEST).expect("writing the fixture manifest");
    let run = |args: &[&str]| netc_offline(&home, &project, args);

    let installed = run(&["install"]);
    assert!(
        installed.status.success(),
        "install failed: {}",
        String::from_utf8_lossy(&installed.stderr)
    );

    // The install filed the project's postinstall for approval, so the gate must trip.
    let pending = run(&["approve-builds", "--check"]);
    let stdout = String::from_utf8_lossy(&pending.stdout);
    let stderr = String::from_utf8_lossy(&pending.stderr);
    assert_eq!(
        pending.status.code(),
        Some(1),
        "check should exit 1 while a script is pending\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stdout.contains("pending"),
        "listing should show it: {stdout}"
    );
    assert!(
        stderr.contains("need approval"),
        "the reason should say so: {stderr}"
    );

    // Approving covers the script, so the same command now passes.
    let approved = run(&["approve-builds", "approve", "1"]);
    assert!(
        approved.status.success(),
        "approving failed: {}",
        String::from_utf8_lossy(&approved.stderr)
    );
    let clean = run(&["approve-builds", "--check"]);
    assert!(
        clean.status.success(),
        "check should pass once approved: {}",
        String::from_utf8_lossy(&clean.stdout)
    );

    let _ = std::fs::remove_dir_all(&root);
}
