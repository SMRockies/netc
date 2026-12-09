//! A project's own script decision can travel: `export` writes it under `name@version`,
//! tied to the scripts fingerprint, so a second checkout starts from the repository's
//! decision. A local decision still wins, and edited scripts lose the carried one.

mod support;

use std::path::{Path, PathBuf};

use support::{netc_offline, temp_root};

const MANIFEST: &str = r#"{"name":"demo-app","version":"0.0.1","private":true,"scripts":{"preinstall":"echo pre > pre.txt","postinstall":"echo post > post.txt"}}"#;
const EDITED: &str = r#"{"name":"demo-app","version":"0.0.1","private":true,"scripts":{"preinstall":"echo pre > pre.txt","postinstall":"echo changed > post.txt"}}"#;

fn scratch(root: &Path) -> (PathBuf, PathBuf) {
    let home = root.join("home");
    let project = root.join("project");
    std::fs::create_dir_all(&home).expect("creating the fake home");
    std::fs::create_dir_all(&project).expect("creating the project");
    std::fs::write(project.join("netc.json"), MANIFEST).expect("writing the project manifest");
    (home, project)
}

fn fresh(root: &Path, tag: &str) -> PathBuf {
    let home = root.join(tag);
    std::fs::create_dir_all(&home).expect("creating the fake home");
    home
}

#[test]
fn a_project_decision_travels_with_the_file() {
    let root = temp_root("shared-project-decisions");
    let (first, project) = scratch(&root);
    let run = |home: &Path, args: &[&str]| netc_offline(home, &project, args);

    // One event approved, the other refused, then both are committed together.
    assert!(run(&first, &["install"]).status.success());
    assert!(run(
        &first,
        &["approve-builds", "approve", "1", "--event", "postinstall"]
    )
    .status
    .success());
    assert!(run(
        &first,
        &["approve-builds", "deny", "1", "--event", "preinstall"]
    )
    .status
    .success());
    assert!(run(&first, &["approve-builds", "export"]).status.success());

    let committed =
        std::fs::read_to_string(project.join("netc.approvals.json")).expect("the exported file");
    assert!(
        committed.contains("\"projects\"") && committed.contains("demo-app@0.0.1"),
        "the project decision should be in the file: {committed}"
    );
    assert!(
        run(&first, &["approve-builds", "export", "--check"])
            .status
            .success(),
        "a fresh export must pass its own check"
    );

    // A second checkout starts from the file: only the approved event runs.
    let second = fresh(&root, "home-b");
    let installed = run(&second, &["install"]);
    assert!(
        installed.status.success(),
        "install failed: {}",
        String::from_utf8_lossy(&installed.stderr)
    );
    assert!(
        project.join("post.txt").exists(),
        "the approved event should run"
    );
    assert!(
        !project.join("pre.txt").exists(),
        "the refused event must not run"
    );
    assert!(
        run(&second, &["approve-builds", "--check"])
            .status
            .success(),
        "nothing should be pending after the carried decision"
    );

    // A refusal made here is not overwritten by the file on the next command.
    let third = fresh(&root, "home-c");
    assert!(run(&third, &["install"]).status.success());
    assert!(run(
        &third,
        &["approve-builds", "deny", "1", "--event", "postinstall"]
    )
    .status
    .success());
    std::fs::remove_file(project.join("post.txt")).expect("clearing the marker");
    assert!(run(&third, &["install"]).status.success());
    assert!(
        !project.join("post.txt").exists(),
        "the local refusal must survive the file"
    );

    // Edited scripts no longer match the fingerprint, so the carried decision is gone.
    std::fs::write(project.join("netc.json"), EDITED).expect("editing the manifest");
    let _ = std::fs::remove_file(project.join("post.txt"));
    assert!(run(&second, &["install"]).status.success());
    assert!(
        !project.join("post.txt").exists(),
        "an edited body needs a new decision"
    );
    assert_eq!(
        run(&second, &["approve-builds", "--check"]).status.code(),
        Some(1),
        "the edit should file the entry back to pending"
    );

    let _ = std::fs::remove_dir_all(&root);
}
