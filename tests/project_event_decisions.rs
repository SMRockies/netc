//! Per-event decisions on a project's own `netc.json` scripts, through the real binary:
//! approve `postinstall`, refuse `preinstall`, and only the approved body runs. Project
//! scripts need no registry, so the test runs offline.

mod support;

use support::netc_offline;

const MANIFEST: &str = r#"{"name":"demo-app","version":"0.0.1","private":true,"scripts":{"preinstall":"echo pre > pre.txt","postinstall":"echo post > post.txt"}}"#;

#[test]
fn only_the_approved_project_event_runs() {
    let root = support::temp_root("project-events");
    let home = root.join("home");
    let project = root.join("project");
    std::fs::create_dir_all(&home).expect("creating the fake home");
    std::fs::create_dir_all(&project).expect("creating the project");
    std::fs::write(project.join("netc.json"), MANIFEST).expect("writing the project manifest");
    let run = |args: &[&str]| netc_offline(&home, &project, args);

    // Both events are undecided: neither body runs, and the gate stays closed.
    let first = run(&["install"]);
    assert!(
        first.status.success(),
        "install failed: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert!(
        !project.join("pre.txt").exists() && !project.join("post.txt").exists(),
        "an undecided event must not run"
    );
    assert_eq!(
        run(&["approve-builds", "--check"]).status.code(),
        Some(1),
        "an undecided project event keeps the check failing"
    );

    // One event decided, the other not: the project entry is still pending.
    let approved = run(&["approve-builds", "approve", "1", "--event", "postinstall"]);
    assert!(
        approved.status.success(),
        "approving failed: {}",
        String::from_utf8_lossy(&approved.stderr)
    );
    assert_eq!(
        run(&["approve-builds", "--check"]).status.code(),
        Some(1),
        "silence about preinstall is not a decision"
    );

    // The install runs the approved event and leaves the other one alone.
    let second = run(&["install"]);
    assert!(
        second.status.success(),
        "reinstall failed: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert!(
        project.join("post.txt").exists(),
        "the approved event should run"
    );
    assert!(
        !project.join("pre.txt").exists(),
        "the undecided event must not run"
    );

    // Refusing the other event closes the entry.
    assert!(
        run(&["approve-builds", "deny", "1", "--event", "preinstall"])
            .status
            .success()
    );
    assert!(run(&["approve-builds", "--check"]).status.success());
    let third = run(&["install"]);
    assert!(
        third.status.success(),
        "install failed: {}",
        String::from_utf8_lossy(&third.stderr)
    );
    assert!(
        !project.join("pre.txt").exists(),
        "a refused event must never run"
    );

    // `show` names both decisions, and the log holds only the body that ran.
    let shown = String::from_utf8_lossy(&run(&["approve-builds", "show", "1"]).stdout).to_string();
    assert!(shown.contains("postinstall (approved)"), "{shown}");
    assert!(shown.contains("preinstall (denied)"), "{shown}");
    let log = String::from_utf8_lossy(&run(&["approve-builds", "log"]).stdout).to_string();
    assert!(log.contains("postinstall"), "{log}");
    assert!(!log.contains("preinstall"), "{log}");

    let _ = std::fs::remove_dir_all(&root);
}
