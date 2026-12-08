//! One event at a time: approve `postinstall` and refuse `preinstall`, and the store runs
//! only what was approved, once, even when the other decision arrives later.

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
fn one_event_runs_while_another_is_refused() {
    let registry = FakeRegistry::start_with_two_events();
    let root = temp_root("per-event-decisions");
    let (home, project) = scratch(&root);
    let run = |args: &[&str]| netc(&home, &registry.base, &project, args);
    let log = || String::from_utf8_lossy(&run(&["approve-builds", "log"]).stdout).to_string();

    assert!(run(&["add", "demo@1.0.0"]).status.success());

    // One event decided, one not: the entry is still pending, because silence is not a
    // decision.
    assert!(
        run(&["approve-builds", "approve", "1", "--event", "postinstall"])
            .status
            .success()
    );
    let check = run(&["approve-builds", "--check"]);
    assert_eq!(
        check.status.code(),
        Some(1),
        "an undecided event keeps the entry pending"
    );

    // The install runs the approved event and leaves the other one alone.
    assert!(run(&["add", "demo@1.0.0"]).status.success());
    let first = log();
    assert!(
        first.contains("demo@1.0.0") && first.contains("postinstall"),
        "the approved event should be recorded: {first}"
    );
    assert!(
        !first.contains("preinstall"),
        "the undecided event must not run: {first}"
    );

    // Refusing the other event closes the entry.
    assert!(
        run(&["approve-builds", "deny", "1", "--event", "preinstall"])
            .status
            .success()
    );
    assert!(run(&["approve-builds", "--check"]).status.success());
    assert!(run(&["add", "demo@1.0.0"]).status.success());
    assert_eq!(
        log().matches("postinstall").count(),
        1,
        "a decided event does not run twice"
    );

    // `show` names what each event carries.
    let shown = String::from_utf8_lossy(&run(&["approve-builds", "show", "1"]).stdout).to_string();
    assert!(shown.contains("postinstall (approved)"), "{shown}");
    assert!(shown.contains("preinstall (denied)"), "{shown}");

    // A whole-entry approval clears the refusal, and only the event that never ran runs.
    assert!(run(&["approve-builds", "approve", "1"]).status.success());
    assert!(run(&["add", "demo@1.0.0"]).status.success());
    let last = log();
    assert!(
        last.contains("preinstall"),
        "the newly approved event runs: {last}"
    );
    assert_eq!(
        last.matches("postinstall").count(),
        1,
        "the event that already ran does not run again: {last}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn an_unknown_event_name_is_refused() {
    let registry = FakeRegistry::start_with_two_events();
    let root = temp_root("per-event-typo");
    let (home, project) = scratch(&root);
    let run = |args: &[&str]| netc(&home, &registry.base, &project, args);

    assert!(run(&["add", "demo@1.0.0"]).status.success());
    let refused = run(&["approve-builds", "approve", "1", "--event", "preinstal"]);
    assert!(!refused.status.success(), "a typo must not record anything");
    let err = String::from_utf8_lossy(&refused.stderr);
    assert!(err.contains("unknown event preinstal"), "{err}");
    assert!(
        err.contains("postinstall"),
        "the error names the real events: {err}"
    );

    // Nothing was decided.
    assert_eq!(run(&["approve-builds", "--check"]).status.code(), Some(1));

    let _ = std::fs::remove_dir_all(&root);
}
