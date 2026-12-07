//! A package whose lifecycle scripts are held back files a pending approval so
//! `netc approve-builds` can list it. There are two places that happens: a store entry
//! extracted for the first time, and a cached one whose scripts still have not run. When
//! `approved.json` cannot be read, both must report that and leave the file alone, because
//! writing a pending entry over it would discard the decisions it still holds.

mod support;

use support::{netc, FakeRegistry};

/// What a hand-damaged approvals file looks like: a truncated write.
const CORRUPT: &str = "{ \"left-pad@1.0.0\": ";

/// The sentence both pending-approval sites print when the file cannot be read.
const UNRECORDED: &str = "could not file this install for approval";

#[test]
fn a_broken_approved_json_is_reported_at_both_pending_approval_sites() {
    let registry = FakeRegistry::start();
    let root = support::temp_root("warning");
    let home = root.join("home");
    let project = root.join("project");
    std::fs::create_dir_all(&home).expect("creating the fake home");
    std::fs::create_dir_all(&project).expect("creating the project");
    let approvals = home.join("approved.json");
    std::fs::write(&approvals, CORRUPT).expect("writing a damaged approvals file");
    std::fs::write(
        project.join("netc.json"),
        r#"{"name":"demo-app","version":"0.0.1","private":true}"#,
    )
    .expect("writing the project manifest");

    // First add: the tarball is extracted, so the pending entry is filed from the path that
    // finishes a fresh store entry.
    let fresh = netc(&home, &registry.base, &project, &["add", "demo@1.0.0"]);
    let fresh_out = String::from_utf8_lossy(&fresh.stdout);
    let fresh_err = String::from_utf8_lossy(&fresh.stderr);
    assert!(
        fresh.status.success(),
        "installing should still succeed: {fresh_err}"
    );
    assert!(
        fresh_out.contains("downloaded"),
        "expected a freshly extracted store entry: {fresh_out}"
    );
    assert!(
        fresh_err.contains(UNRECORDED),
        "no warning from the fresh-entry path: {fresh_err}"
    );
    assert!(
        fresh_err.contains("approved.json") && fresh_err.contains("parsing"),
        "the warning should name the file and why it failed: {fresh_err}"
    );
    assert!(
        fresh_err.contains("scripts of demo@1.0.0 were not run"),
        "the skip should still be reported: {fresh_err}"
    );
    // The gate held: the package's own code never ran.
    assert!(
        !fresh_out.contains("SHOULD-NOT-RUN") && !fresh_err.contains("SHOULD-NOT-RUN"),
        "an unapproved script ran: {fresh_out}{fresh_err}"
    );
    assert_eq!(
        std::fs::read_to_string(&approvals).expect("reading the approvals file"),
        CORRUPT,
        "the damaged file was rewritten"
    );

    // Second add: the entry is cached with its scripts still unrun, so the pending entry is
    // filed from the reuse path instead.
    let reused = netc(&home, &registry.base, &project, &["add", "demo@1.0.0"]);
    let reused_out = String::from_utf8_lossy(&reused.stdout);
    let reused_err = String::from_utf8_lossy(&reused.stderr);
    assert!(
        reused.status.success(),
        "reusing a store entry should still succeed: {reused_err}"
    );
    assert!(
        reused_out.contains("reused from store"),
        "expected the cached entry to be reused: {reused_out}"
    );
    assert!(
        reused_err.contains(UNRECORDED),
        "no warning from the reuse path: {reused_err}"
    );
    assert_eq!(
        std::fs::read_to_string(&approvals).expect("reading the approvals file"),
        CORRUPT,
        "the damaged file was rewritten by the reuse path"
    );

    // Repairing the file lets the entry be filed, so the warning is about the file and not
    // about a path that could never record anything.
    std::fs::write(&approvals, "{}\n").expect("repairing the approvals file");
    let repaired = netc(&home, &registry.base, &project, &["install"]);
    let repaired_err = String::from_utf8_lossy(&repaired.stderr);
    assert!(
        !repaired_err.contains(UNRECORDED),
        "the entry should file once the file is readable: {repaired_err}"
    );
    // Filed, not merely un-warned about: the entry is in the file.
    let filed = std::fs::read_to_string(&approvals).expect("reading the approvals file");
    assert!(
        filed.contains("demo@1.0.0") && filed.contains("Pending"),
        "the pending entry was not filed: {filed}"
    );

    let _ = std::fs::remove_dir_all(&root);
}
