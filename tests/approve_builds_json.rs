//! `netc approve-builds --json` writes the listing as JSON and nothing else, so a script can
//! pipe it into `jq`. The table must not come first, and an empty list must be `[]` rather
//! than a sentence.

mod support;

use std::path::{Path, PathBuf};

use support::netc_offline;

const APPROVED: &str = r#"{
  "demo@1.0.0": { "integrity": "sha512-demo", "status": "Approved", "approved_at": 0, "project": false },
  "leaf@1.0.0": { "integrity": "sha512-leaf", "status": "Pending", "approved_at": 0, "project": false }
}"#;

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
    std::fs::write(home.join("approved.json"), APPROVED).expect("writing the approvals");
    (home, project)
}

#[test]
fn the_output_is_one_json_array_and_nothing_else() {
    let root = support::temp_root("approvals-json");
    let (home, project) = scratch(&root);

    let listed = netc_offline(&home, &project, &["approve-builds", "--json"]);
    let out = String::from_utf8_lossy(&listed.stdout).to_string();
    assert!(listed.status.success(), "{out}");
    assert_eq!(
        out.lines().count(),
        1,
        "the array is the only line printed: {out}"
    );
    let rows: serde_json::Value = serde_json::from_str(out.trim()).expect("the output is JSON");
    let rows = rows.as_array().expect("the output is an array");
    assert_eq!(rows.len(), 2, "{out}");
    assert_eq!(rows[0]["number"], 1);
    assert_eq!(rows[0]["key"], "demo@1.0.0");
    assert_eq!(rows[0]["status"], "approved");
    assert_eq!(rows[1]["key"], "leaf@1.0.0");
    assert_eq!(rows[1]["status"], "pending");

    // A home with nothing recorded is an empty array, not a sentence a pipe cannot read.
    let empty_home = root.join("empty-home");
    std::fs::create_dir_all(&empty_home).expect("creating the empty home");
    let empty = netc_offline(&empty_home, &project, &["approve-builds", "--json"]);
    let empty_out = String::from_utf8_lossy(&empty.stdout).to_string();
    assert!(empty.status.success(), "{empty_out}");
    assert_eq!(empty_out.trim(), "[]", "{empty_out}");
    assert!(
        serde_json::from_str::<serde_json::Value>(empty_out.trim()).is_ok(),
        "an empty listing still parses: {empty_out}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn check_keeps_stdout_clean_and_fails_while_a_decision_is_pending() {
    let root = support::temp_root("approvals-json-check");
    let (home, project) = scratch(&root);

    // `leaf@1.0.0` is pending, so `--check` has something to refuse.
    let checked = netc_offline(&home, &project, &["approve-builds", "--json", "--check"]);
    let out = String::from_utf8_lossy(&checked.stdout).to_string();
    let err = String::from_utf8_lossy(&checked.stderr).to_string();
    assert_eq!(
        checked.status.code(),
        Some(1),
        "a pending decision must fail the check: {out}{err}"
    );
    assert_eq!(
        out.lines().count(),
        1,
        "the array is the only line on stdout: {out}"
    );
    let rows: serde_json::Value = serde_json::from_str(out.trim()).expect("stdout is JSON");
    let rows = rows.as_array().expect("stdout is an array");
    assert_eq!(rows.len(), 1, "--check lists only what is pending: {out}");
    assert_eq!(rows[0]["key"], "leaf@1.0.0");
    assert_eq!(rows[0]["status"], "pending");
    assert!(
        err.contains("build(s) need approval"),
        "the count is reported on stderr: {err}"
    );

    let _ = std::fs::remove_dir_all(&root);
}
