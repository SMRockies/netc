//! `netc approve-builds --expire <days>` files an old approval back to pending, per-event
//! decisions included: an event approved earlier must not keep running while the entry reads
//! as pending.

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

/// The approvals file, read back as JSON.
fn approvals(home: &Path) -> serde_json::Value {
    let text = std::fs::read_to_string(home.join("approved.json")).expect("the approvals file");
    serde_json::from_str(&text).expect("the approvals file is JSON")
}

#[test]
fn an_expired_event_decision_cannot_still_run() {
    let registry = FakeRegistry::start_with_runnable_script();
    let root = temp_root("expire-events");
    let (home, project) = scratch(&root);
    let run = |args: &[&str]| netc(&home, &registry.base, &project, args);

    // One event approved on its own: the entry counts as approved, and the event has a
    // decision of its own.
    assert!(run(&["add", "demo@1.0.0"]).status.success());
    assert!(
        run(&["approve-builds", "approve", "1", "--event", "install"])
            .status
            .success()
    );

    // Age the decision, so `--expire` has something to file back.
    let path = home.join("approved.json");
    let mut aged = approvals(&home);
    aged["demo@1.0.0"]["approved_at"] = serde_json::json!(1_600_000_000_u64);
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&aged).expect("aging the file"),
    )
    .expect("writing the aged file");

    let expired = run(&["approve-builds", "--expire", "30"]);
    let err = String::from_utf8_lossy(&expired.stderr).to_string();
    assert!(expired.status.success(), "{err}");
    assert!(err.contains("expired 1 approval(s)"), "{err}");

    let entry = &approvals(&home)["demo@1.0.0"];
    assert_eq!(
        entry["status"], "Pending",
        "the entry is filed back: {entry}"
    );
    let events_clear = match entry.get("events") {
        None => true,
        Some(events) => events.as_object().is_some_and(|events| events.is_empty()),
    };
    assert!(events_clear, "the per-event decision is gone too: {entry}");

    // The approved event must not run after its decision expired.
    let installed = run(&["add", "demo@1.0.0"]);
    assert!(
        installed.status.success(),
        "a skipped script is only a warning: {}",
        String::from_utf8_lossy(&installed.stderr)
    );
    let log = String::from_utf8_lossy(&run(&["approve-builds", "log"]).stdout).to_string();
    assert!(
        log.contains("no lifecycle scripts have run"),
        "nothing may run after the decision expired: {log}"
    );
    assert_eq!(
        run(&["approve-builds", "--check"]).status.code(),
        Some(1),
        "the entry is pending again"
    );

    let _ = std::fs::remove_dir_all(&root);
}
