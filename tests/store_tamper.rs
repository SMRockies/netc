//! A store copy edited after its approval must not run: the gate compares the extracted
//! scripts with the recorded decision, re-files the entry as pending, and skips them.

mod support;

use std::path::{Path, PathBuf};
use support::{netc, temp_root, FakeRegistry};

/// The extracted `package.json` of `demo@<version>` in the fake home's store.
fn extracted_manifest(store_root: &Path, version: &str) -> PathBuf {
    let mut stack = vec![store_root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.ends_with(Path::new(version).join("package.json")) {
                return path;
            }
        }
    }
    panic!(
        "no extracted package.json for demo {version} under {}",
        store_root.display()
    );
}

#[test]
fn an_edited_store_copy_cannot_run_as_approved() {
    let registry = FakeRegistry::start();
    let root = temp_root("store-tamper");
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

    let first = run(&["add", "demo@1.0.0"]);
    assert!(
        first.status.success(),
        "installing failed: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert!(run(&["approve-builds", "approve", "1"]).status.success());

    // Edit the extracted package.json only: the marker and the recorded decision are left
    // alone, so the tarball's integrity still matches what was approved.
    let manifest = extracted_manifest(&home.join("store"), "1.0.0");
    let text = std::fs::read_to_string(&manifest).expect("reading the extracted manifest");
    assert!(
        text.contains("node build.js"),
        "the fixture should carry the approved script: {text}"
    );
    std::fs::write(&manifest, text.replace("node build.js", "node evil.js"))
        .expect("rewriting the extracted manifest");

    let again = run(&["add", "demo@1.0.0"]);
    let stderr = String::from_utf8_lossy(&again.stderr);
    assert!(
        again.status.success(),
        "the install should still finish: {stderr}"
    );
    assert!(
        stderr.contains("were not run"),
        "the skipped scripts should be said out loud: {stderr}"
    );

    let check = run(&["approve-builds", "--check"]);
    assert!(
        !check.status.success(),
        "the edit should be pending, so --check must fail"
    );

    // The diff is against the approved scripts, not against the edited copy.
    let shown = run(&["approve-builds", "show", "demo@1.0.0"]);
    let out = String::from_utf8_lossy(&shown.stdout);
    assert!(
        shown.status.success(),
        "show failed: {}",
        String::from_utf8_lossy(&shown.stderr)
    );
    assert!(
        out.contains("- node build.js") && out.contains("+ node evil.js"),
        "the edit should print against what was approved: {out}"
    );

    let _ = std::fs::remove_dir_all(&root);
}
