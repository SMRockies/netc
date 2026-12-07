//! A store copy edited after its approval must not run: the gate compares the extracted
//! entry — its scripts and every other file — with the recorded decision, re-files the entry
//! as pending, and skips the scripts.

mod support;

use std::path::{Path, PathBuf};
use support::{netc, temp_root, FakeRegistry};

/// A file of the extracted `demo@<version>` entry inside the fake home's store.
fn extracted(store_root: &Path, version: &str, file: &str) -> PathBuf {
    let mut stack = vec![store_root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.ends_with(Path::new(version).join(file)) {
                return path;
            }
        }
    }
    panic!(
        "no extracted {file} for demo {version} under {}",
        store_root.display()
    );
}

/// Installs `demo@1.0.0` into a scratch project and approves it, returning the home, the
/// project, the store root and the process runner.
fn approved_install(tag: &str) -> (PathBuf, PathBuf, PathBuf, FakeRegistry, PathBuf) {
    let registry = FakeRegistry::start();
    let root = temp_root(tag);
    let home = root.join("home");
    let project = root.join("project");
    std::fs::create_dir_all(&home).expect("creating the fake home");
    std::fs::create_dir_all(&project).expect("creating the project");
    std::fs::write(
        project.join("netc.json"),
        r#"{"name":"app","version":"0.0.0","private":true,"dependencies":{}}"#,
    )
    .expect("writing the project manifest");
    let run = netc(&home, &registry.base, &project, &["add", "demo@1.0.0"]);
    assert!(
        run.status.success(),
        "installing failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let approve = netc(
        &home,
        &registry.base,
        &project,
        &["approve-builds", "approve", "1"],
    );
    assert!(
        approve.status.success(),
        "approving failed: {}",
        String::from_utf8_lossy(&approve.stderr)
    );
    let store = home.join("store");
    (home, project, store, registry, root)
}

/// Reinstalls, and asserts the entry was skipped and re-filed as pending.
fn assert_refiled(home: &Path, project: &Path, registry: &FakeRegistry, script: bool) {
    let again = netc(home, &registry.base, project, &["add", "demo@1.0.0"]);
    let stderr = String::from_utf8_lossy(&again.stderr);
    assert!(
        again.status.success(),
        "the install should still finish: {stderr}"
    );
    assert!(
        stderr.contains("were not run"),
        "the skipped scripts should be said out loud: {stderr}"
    );
    let check = netc(
        home,
        &registry.base,
        project,
        &["approve-builds", "--check"],
    );
    assert!(
        !check.status.success(),
        "the edit should be pending, so --check must fail"
    );
    if script {
        // The diff is against the approved scripts, not against the edited copy.
        let shown = netc(
            home,
            &registry.base,
            project,
            &["approve-builds", "show", "demo@1.0.0"],
        );
        let out = String::from_utf8_lossy(&shown.stdout);
        assert!(
            out.contains("- node build.js") && out.contains("+ node evil.js"),
            "the edit should print against what was approved: {out}"
        );
    }
}

#[test]
fn an_edited_store_manifest_cannot_run_as_approved() {
    let (home, project, store, registry, root) = approved_install("store-tamper-manifest");
    // Edit the extracted package.json only: the marker and the recorded decision are left
    // alone, so the tarball's integrity still matches what was approved.
    let manifest = extracted(&store, "1.0.0", "package.json");
    let text = std::fs::read_to_string(&manifest).expect("reading the extracted manifest");
    assert!(
        text.contains("node build.js"),
        "the fixture should carry the approved script: {text}"
    );
    std::fs::write(&manifest, text.replace("node build.js", "node evil.js"))
        .expect("rewriting the extracted manifest");

    assert_refiled(&home, &project, &registry, true);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn an_edited_store_file_cannot_run_as_approved() {
    let (home, project, store, registry, root) = approved_install("store-tamper-file");
    // The scripts still say exactly what was approved; only the package's code changed.
    let code = extracted(&store, "1.0.0", "index.js");
    std::fs::write(&code, "module.exports = 'tampered';\n").expect("rewriting the extracted code");

    assert_refiled(&home, &project, &registry, false);

    let _ = std::fs::remove_dir_all(&root);
}
