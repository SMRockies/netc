//! The approvals listing says how deep a package sits: a direct dependency is what the
//! project asked for, a deeper one came along with it.

mod support;

use std::path::{Path, PathBuf};

use support::netc_offline;

const LOCK: &str = r#"{
  "lockfileVersion": 1,
  "storeVersion": "v1",
  "importers": { ".": { "dependencies": { "demo": "1.0.0" } } },
  "packages": {
    "demo@1.0.0": { "name": "demo", "version": "1.0.0", "dependencies": { "leaf": "1.0.0" } },
    "leaf@1.0.0": { "name": "leaf", "version": "1.0.0", "dependencies": {} }
  }
}"#;

const APPROVED: &str = r#"{
  "demo@1.0.0": { "integrity": "sha512-demo", "status": "Approved", "approved_at": 0, "project": false },
  "leaf@1.0.0": { "integrity": "sha512-leaf", "status": "Approved", "approved_at": 0, "project": false }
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
fn a_transitive_dependency_is_marked() {
    let root = support::temp_root("listing-depth");
    let (home, project) = scratch(&root);

    let listed = netc_offline(&home, &project, &["approve-builds"]);
    let out = String::from_utf8_lossy(&listed.stdout);
    assert!(listed.status.success(), "{out}");
    assert!(
        out.contains("demo@1.0.0"),
        "the direct entry is listed: {out}"
    );
    assert!(
        out.contains("leaf@1.0.0"),
        "the transitive entry is listed: {out}"
    );
    assert_eq!(
        out.matches("(transitive)").count(),
        1,
        "only the package that came along is marked: {out}"
    );
    let leaf_row = out
        .lines()
        .find(|line| line.contains("leaf@1.0.0"))
        .expect("a leaf row");
    assert!(
        leaf_row.contains("(transitive)"),
        "the leaf row carries it: {leaf_row}"
    );
    let demo_row = out
        .lines()
        .find(|line| line.contains("demo@1.0.0"))
        .expect("a demo row");
    assert!(
        !demo_row.contains("(transitive)"),
        "a direct dependency is not marked: {demo_row}"
    );

    let _ = std::fs::remove_dir_all(&root);
}
