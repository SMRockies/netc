//! A store entry is built for the Node major that made it. Another major marks the build
//! stale and runs the approved events again, because native code is tied to the runtime that
//! produced it.

mod support;

use std::path::{Path, PathBuf};

use support::{netc_with_node_major, temp_root, FakeRegistry};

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

/// How many times the package's script has run on this device.
fn runs(home: &Path) -> usize {
    std::fs::read_to_string(home.join("executions.log"))
        .unwrap_or_default()
        .lines()
        .filter(|line| line.contains("demo@1.0.0"))
        .count()
}

/// The Node major recorded in the entry's marker, if any.
fn built_with(home: &Path) -> Option<String> {
    let path = home
        .join("store")
        .join("v1")
        .join("meta")
        .join("demo@1.0.0.json");
    let text = std::fs::read_to_string(&path).expect("the entry marker");
    let marker: serde_json::Value = serde_json::from_str(&text).expect("the marker is JSON");
    marker
        .get("node")
        .and_then(|node| node.as_str())
        .map(str::to_string)
}

#[test]
fn another_node_major_marks_the_build_stale_and_runs_the_approved_event() {
    let registry = FakeRegistry::start_with_runnable_script();
    let root = temp_root("node-rebuild");
    let (home, project) = scratch(&root);
    let run = |major: &str, args: &[&str]| {
        netc_with_node_major(&home, &registry.base, &project, major, args)
    };

    assert!(run("22", &["add", "demo@1.0.0"]).status.success());
    assert!(run("22", &["approve-builds", "approve", "1"])
        .status
        .success());
    assert!(run("22", &["add", "demo@1.0.0"]).status.success());
    assert_eq!(runs(&home), 1, "the approved script ran once");
    assert_eq!(built_with(&home).as_deref(), Some("22"));

    // The same major is not a rebuild.
    assert!(run("22", &["add", "demo@1.0.0"]).status.success());
    assert_eq!(runs(&home), 1, "nothing runs under the same major");

    // Another major: the entry is stale, so the approved event runs again.
    let rebuilt = run("24", &["add", "demo@1.0.0"]);
    let err = String::from_utf8_lossy(&rebuilt.stderr).to_string();
    assert!(rebuilt.status.success(), "{err}");
    assert!(
        err.contains("built with Node 22"),
        "the stale build is named: {err}"
    );
    assert_eq!(runs(&home), 2, "the approved event ran again");
    assert_eq!(
        built_with(&home).as_deref(),
        Some("24"),
        "the marker follows the new build"
    );

    // The rebuild happens once, not on every install after it.
    assert!(run("24", &["add", "demo@1.0.0"]).status.success());
    assert_eq!(runs(&home), 2);

    let _ = std::fs::remove_dir_all(&root);
}
