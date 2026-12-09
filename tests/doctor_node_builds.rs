//! `netc doctor` lists the store entries a Node upgrade left behind, with the major that
//! built each one, so a stale build is visible before the next install runs.

mod support;

use std::path::{Path, PathBuf};

use support::{netc_offline_with_node_major, temp_root};

fn scratch(root: &Path) -> (PathBuf, PathBuf) {
    let home = root.join("home");
    let project = root.join("project");
    std::fs::create_dir_all(home.join("store").join("v1").join("meta"))
        .expect("creating the fake store");
    std::fs::create_dir_all(&project).expect("creating the project");
    std::fs::write(
        project.join("netc.json"),
        r#"{"name":"app","version":"0.0.0","private":true,"dependencies":{}}"#,
    )
    .expect("writing the project manifest");
    (home, project)
}

/// Writes an entry marker as a completed build, made by `node`.
fn marker(home: &Path, key: &str, node: &str) {
    let path = home
        .join("store")
        .join("v1")
        .join("meta")
        .join(format!("{key}.json"));
    std::fs::write(
        path,
        format!(
            r#"{{"name":"{}","version":"1.0.0","scripts":{{"install":"echo built"}},"scripts_run":true,"node":"{node}"}}"#,
            key.split('@').next().unwrap_or(key)
        ),
    )
    .expect("writing the entry marker");
}

#[test]
fn doctor_lists_an_entry_built_by_another_node_major() {
    let root = temp_root("doctor-node-builds");
    let (home, project) = scratch(&root);
    marker(&home, "old@1.0.0", "8");
    marker(&home, "current@1.0.0", "24");

    let doctor = netc_offline_with_node_major(&home, &project, "24", &["doctor"]);
    let out = String::from_utf8_lossy(&doctor.stdout).to_string();
    assert!(doctor.status.success(), "{out}");
    assert!(
        out.contains("node builds"),
        "the stale build is counted: {out}"
    );
    assert!(
        out.contains("old@1.0.0") && out.contains("was built with Node 8"),
        "the stale entry and its major are shown: {out}"
    );
    assert!(
        !out.contains("current@1.0.0 was built"),
        "an entry from this Node is not listed: {out}"
    );

    // Under the major that built the other entry, only the second one is stale. The list
    // follows the running Node, not a fixed side.
    let other = netc_offline_with_node_major(&home, &project, "8", &["doctor"]);
    let other_out = String::from_utf8_lossy(&other.stdout).to_string();
    assert!(other.status.success(), "{other_out}");
    assert!(
        other_out.contains("current@1.0.0") && other_out.contains("was built with Node 24"),
        "the entry from the other Node is listed: {other_out}"
    );
    assert!(
        !other_out.contains("old@1.0.0"),
        "the entry built by this Node is left alone: {other_out}"
    );

    let _ = std::fs::remove_dir_all(&root);
}
