//! `netc store verify` is how an entry edited *after* its scripts ran is found: the gate
//! stops looking once the scripts have executed, so verification has to report it instead.

mod support;

use std::path::{Path, PathBuf};
use support::{netc, temp_root, FakeRegistry};

fn extracted(store_root: &Path, file: &str) -> PathBuf {
    let mut stack = vec![store_root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.ends_with(Path::new("1.0.0").join(file)) {
                return path;
            }
        }
    }
    panic!(
        "no extracted {file} for demo under {}",
        store_root.display()
    );
}

#[test]
fn verify_reports_an_entry_edited_after_its_scripts_ran() {
    let registry = FakeRegistry::start_with_runnable_script();
    let root = temp_root("store-verify");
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

    assert!(run(&["add", "demo@1.0.0"]).status.success());
    assert!(run(&["approve-builds", "approve", "1"]).status.success());
    // Approving lets the install script run, which is when the gate stops looking.
    let built = run(&["add", "demo@1.0.0"]);
    let built_out = String::from_utf8_lossy(&built.stdout);
    assert!(
        built_out.contains("demo@1.0.0 install"),
        "the approved script should run: {built_out}"
    );

    let clean = run(&["store", "verify"]);
    let clean_out = String::from_utf8_lossy(&clean.stdout);
    assert!(
        clean.status.success(),
        "verify should succeed: {}",
        String::from_utf8_lossy(&clean.stderr)
    );
    assert!(
        clean_out.contains("0 changed since their decision"),
        "an untouched store has nothing to report: {clean_out}"
    );

    // The scripts have run, so nothing checks the entry again — only verification can.
    let store = home.join("store");
    let code = extracted(&store, "index.js");
    std::fs::write(&code, "module.exports = 'tampered';\n").expect("rewriting the extracted code");

    let files = run(&["store", "verify"]);
    let files_out = String::from_utf8_lossy(&files.stdout);
    assert!(
        !files.status.success(),
        "a changed entry must fail the check so CI can gate on it"
    );
    assert!(
        files_out.contains("demo@1.0.0 changed since its decision was recorded"),
        "the edited entry should be named: {files_out}"
    );
    assert!(
        files_out.contains("(other files changed)"),
        "the report should say what changed: {files_out}"
    );
    assert!(
        files_out.contains("1 changed since their decision"),
        "the count should include it: {files_out}"
    );

    // Nothing is deleted or repaired: the edited copy is still there.
    assert_eq!(
        std::fs::read_to_string(&code).expect("the entry should still exist"),
        "module.exports = 'tampered';\n"
    );

    // A changed script is reported too, and the entry says both changed.
    let manifest = extracted(&store, "package.json");
    let text = std::fs::read_to_string(&manifest).expect("reading the extracted manifest");
    std::fs::write(&manifest, text.replace("echo built", "echo swapped"))
        .expect("rewriting the extracted manifest");
    let scripts = run(&["store", "verify"]);
    let scripts_out = String::from_utf8_lossy(&scripts.stdout);
    assert!(
        scripts_out.contains("(its scripts and other files changed)"),
        "a changed script should be named as well: {scripts_out}"
    );

    // A changed script fails the check too.
    assert!(
        !scripts.status.success(),
        "a changed script must fail the check: {scripts_out}"
    );

    // So does an entry that is gone from the store.
    let entry_dir = code.parent().expect("the entry's directory").to_path_buf();
    std::fs::remove_dir_all(&entry_dir).expect("removing the entry");
    let missing = run(&["store", "verify"]);
    let missing_out = String::from_utf8_lossy(&missing.stdout);
    assert!(
        !missing.status.success(),
        "a missing entry must fail the check: {missing_out}"
    );
    assert!(
        missing_out.contains("is missing from the store"),
        "the missing entry should be named: {missing_out}"
    );

    let _ = std::fs::remove_dir_all(&root);
}
