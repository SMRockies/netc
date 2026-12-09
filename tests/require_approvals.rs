//! `netc install --require-approvals`: a lifecycle event held back for lack of a decision
//! fails the run, so a clean CI runner cannot finish a build with no scripts run. The
//! default stays a warning, and a denied event is a decision, not a failure.

mod support;

use support::{netc, netc_offline, FakeRegistry};

const PROJECT: &str = r#"{"name":"demo-app","version":"0.0.1","private":true,"scripts":{"postinstall":"echo built"}}"#;

#[test]
fn a_project_event_that_needs_approval_fails_the_strict_install() {
    let root = support::temp_root("require-approvals-project");
    let home = root.join("home");
    let project = root.join("project");
    std::fs::create_dir_all(&home).expect("creating the fake home");
    std::fs::create_dir_all(&project).expect("creating the project");
    std::fs::write(project.join("netc.json"), PROJECT).expect("writing the project manifest");
    let run = |args: &[&str]| netc_offline(&home, &project, args);

    // The default reports the skip and succeeds.
    let plain = run(&["install"]);
    let plain_err = String::from_utf8_lossy(&plain.stderr);
    assert!(
        plain.status.success(),
        "the default must not fail: {plain_err}"
    );
    assert!(
        plain_err.contains("need approval"),
        "the default should warn: {plain_err}"
    );

    // With the flag the same install fails, and the message says what to do.
    let strict = run(&["install", "--require-approvals"]);
    let err = String::from_utf8_lossy(&strict.stderr);
    assert!(
        !strict.status.success(),
        "a skipped event must fail the strict install: {err}"
    );
    assert!(err.contains("postinstall"), "the event is named: {err}");
    assert!(err.contains("approve-builds"), "the remedy is named: {err}");

    // Once decided, the strict install passes and the script runs.
    let approved = run(&["approve-builds", "approve", "1"]);
    assert!(
        approved.status.success(),
        "approving failed: {}",
        String::from_utf8_lossy(&approved.stderr)
    );
    let after = run(&["install", "--require-approvals"]);
    assert!(
        after.status.success(),
        "an approved event must pass: {}",
        String::from_utf8_lossy(&after.stderr)
    );
    let log = String::from_utf8_lossy(&run(&["approve-builds", "log"]).stdout).to_string();
    assert!(log.contains("postinstall"), "the script should run: {log}");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_strict_flag_is_refused_with_ignore_scripts() {
    let root = support::temp_root("require-approvals-ignore");
    let home = root.join("home");
    let project = root.join("project");
    std::fs::create_dir_all(&home).expect("creating the fake home");
    std::fs::create_dir_all(&project).expect("creating the project");
    std::fs::write(project.join("netc.json"), PROJECT).expect("writing the project manifest");
    let run = |args: &[&str]| netc_offline(&home, &project, args);

    // The pair skips every script, so it must not report a finished install.
    for args in [
        &["install", "--require-approvals", "--ignore-scripts"][..],
        &["install", "--ignore-scripts", "--require-approvals"][..],
    ] {
        let refused = run(args);
        let err = String::from_utf8_lossy(&refused.stderr);
        assert!(!refused.status.success(), "the pair must be refused: {err}");
        assert!(err.contains("--require-approvals"), "{err}");
        assert!(err.contains("--ignore-scripts"), "{err}");
        assert!(
            err.contains("drop one of them"),
            "the error says what to do: {err}"
        );
    }

    // Each flag on its own still works as before.
    let ignored = run(&["install", "--ignore-scripts"]);
    assert!(
        ignored.status.success(),
        "--ignore-scripts alone must still pass: {}",
        String::from_utf8_lossy(&ignored.stderr)
    );
    assert!(
        !run(&["install", "--require-approvals"]).status.success(),
        "--require-approvals alone still reports the skipped event"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_denied_package_event_does_not_fail_the_strict_install() {
    let registry = FakeRegistry::start_with_two_events();
    let root = support::temp_root("require-approvals-package");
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

    // Neither event is decided, so the strict add fails and names both.
    let strict = run(&["add", "demo@1.0.0", "--require-approvals"]);
    let err = String::from_utf8_lossy(&strict.stderr);
    assert!(
        !strict.status.success(),
        "undecided events must fail the strict add: {err}"
    );
    assert!(err.contains("postinstall"), "{err}");
    assert!(err.contains("preinstall"), "{err}");

    // One approved, one refused: both are decisions, so the run is allowed.
    assert!(
        run(&["approve-builds", "approve", "1", "--event", "postinstall"])
            .status
            .success()
    );
    assert!(
        run(&["approve-builds", "deny", "1", "--event", "preinstall"])
            .status
            .success()
    );
    let added = run(&["add", "demo@1.0.0", "--require-approvals"]);
    assert!(
        added.status.success(),
        "a denied event is a decision: {}",
        String::from_utf8_lossy(&added.stderr)
    );
    let log = String::from_utf8_lossy(&run(&["approve-builds", "log"]).stdout).to_string();
    assert!(log.contains("postinstall"), "{log}");
    assert!(!log.contains("preinstall"), "{log}");

    let _ = std::fs::remove_dir_all(&root);
}
