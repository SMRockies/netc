//! `netc doctor` answers the approvals questions: a file that cannot be read, approvals for
//! packages no longer in the store, and a committed file that fell behind this machine.

mod support;

use std::path::{Path, PathBuf};

use support::netc_offline;

const LOCK: &str = r#"{
  "lockfileVersion": 1,
  "storeVersion": "v1",
  "importers": { ".": { "dependencies": { "demo": "1.0.0" } } },
  "packages": {
    "demo@1.0.0": { "name": "demo", "version": "1.0.0", "dependencies": {} }
  }
}"#;

const APPROVED: &str = r#"{
  "demo@1.0.0": { "integrity": "sha512-demo", "status": "Approved", "approved_at": 0, "project": false }
}"#;

fn scratch(root: &Path) -> (PathBuf, PathBuf) {
    let home = root.join("home");
    let project = root.join("project");
    std::fs::create_dir_all(&home).expect("creating the fake home");
    std::fs::create_dir_all(&project).expect("creating the project");
    std::fs::write(
        project.join("netc.json"),
        r#"{"name":"app","version":"0.0.0","private":true,"dependencies":{"demo":"^1.0.0"}}"#,
    )
    .expect("writing the project manifest");
    std::fs::write(project.join("netc.lock.json"), LOCK).expect("writing the lockfile");
    std::fs::write(home.join("approved.json"), APPROVED).expect("writing the approvals");
    (home, project)
}

#[test]
fn doctor_reports_approvals_health() {
    let root = support::temp_root("doctor-approvals");
    let (home, project) = scratch(&root);

    let healthy = netc_offline(&home, &project, &["doctor"]);
    let out = String::from_utf8_lossy(&healthy.stdout).to_string();
    assert!(healthy.status.success(), "{out}");
    assert!(out.contains("1 entries"), "the count is shown: {out}");
    assert!(
        out.contains("not in the store"),
        "an approval for a package with no copy is called out: {out}"
    );
    assert!(
        out.contains("approvals file") && out.contains("out of date"),
        "the committed file is compared: {out}"
    );

    // A file that cannot be read is reported, not hidden behind a zero count.
    std::fs::write(home.join("approved.json"), "{not json").expect("breaking the file");
    let broken = netc_offline(&home, &project, &["doctor"]);
    let broken_out = String::from_utf8_lossy(&broken.stdout).to_string();
    assert!(
        broken.status.success(),
        "doctor reports, it does not fail: {broken_out}"
    );
    assert!(
        broken_out.contains("unreadable"),
        "the broken file is named: {broken_out}"
    );

    let _ = std::fs::remove_dir_all(&root);
}
