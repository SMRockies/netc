//! A project on a USB stick is approved for that stick, not for the drive letter: another
//! drive mounted at the same path must ask again. A committed file that sits on removable media
//! is not adopted, and a link that does not point at the store copy is rebuilt before any
//! project script runs.

mod support;

use std::path::{Path, PathBuf};

use netc::util;
use support::{netc, netc_offline_with, temp_root, FakeRegistry};

const PROJECT_SCRIPTS: &str = r#"{"name":"demo-app","version":"0.0.1","private":true,"scripts":{"postinstall":"echo post > post.txt"}}"#;
const PROJECT_DEPS: &str =
    r#"{"name":"app","version":"0.0.0","private":true,"dependencies":{"demo":"^1.0.0"}}"#;

fn scratch(root: &Path, tag: &str, manifest: &str) -> (PathBuf, PathBuf) {
    let home = root.join(tag);
    let project = root.join("project");
    std::fs::create_dir_all(&home).expect("creating the fake home");
    std::fs::create_dir_all(&project).expect("creating the project");
    std::fs::write(project.join("netc.json"), manifest).expect("writing the project manifest");
    (home, project)
}

#[test]
fn a_project_decision_is_bound_to_its_drive() {
    let root = temp_root("project-volume");
    let (home, project) = scratch(&root, "home", PROJECT_SCRIPTS);
    let run = |volume: &str, args: &[&str]| {
        netc_offline_with(&home, &project, &[("NETC_VOLUME_ID", volume)], args)
    };

    assert!(run("stick-a", &["install"]).status.success());
    assert!(run("stick-a", &["approve-builds", "approve", "1"])
        .status
        .success());

    // The drive it was decided on runs the approved event.
    assert!(run("stick-a", &["install"]).status.success());
    assert!(
        project.join("post.txt").exists(),
        "the approval holds on its own drive"
    );
    std::fs::remove_file(project.join("post.txt")).expect("clearing the marker");

    // Another stick at the same path does not inherit it.
    let other = run("stick-b", &["install"]);
    assert!(
        other.status.success(),
        "a skipped script is only a warning: {}",
        String::from_utf8_lossy(&other.stderr)
    );
    assert!(
        !project.join("post.txt").exists(),
        "another drive must not inherit the approval"
    );
    assert_eq!(
        run("stick-b", &["approve-builds", "--check"]).status.code(),
        Some(1),
        "the entry is pending again on the other drive"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_committed_file_on_removable_media_is_not_adopted() {
    let root = temp_root("project-volume-file");
    let (first, project) = scratch(&root, "first", PROJECT_SCRIPTS);
    let run = |home: &Path, volume: &str, removable: bool| {
        let removable = if removable { "1" } else { "0" };
        netc_offline_with(
            home,
            &project,
            &[
                ("NETC_VOLUME_ID", volume),
                ("NETC_VOLUME_REMOVABLE", removable),
            ],
            &["install"],
        )
    };

    // A fixed disk decides, then the project commits the decision.
    assert!(run(&first, "fixed", false).status.success());
    assert!(netc_offline_with(
        &first,
        &project,
        &[("NETC_VOLUME_ID", "fixed"), ("NETC_VOLUME_REMOVABLE", "0")],
        &["approve-builds", "approve", "1"]
    )
    .status
    .success());
    assert!(netc_offline_with(
        &first,
        &project,
        &[("NETC_VOLUME_ID", "fixed"), ("NETC_VOLUME_REMOVABLE", "0")],
        &["approve-builds", "export"]
    )
    .status
    .success());
    assert!(project.join("netc.approvals.json").is_file());

    // The same file on a stick is code from the stick: it decides nothing here.
    let _ = std::fs::remove_file(project.join("post.txt"));
    let second = root.join("second");
    std::fs::create_dir_all(&second).expect("creating the second home");
    assert!(run(&second, "stick", true).status.success());
    assert!(
        !project.join("post.txt").exists(),
        "a file on removable media must not approve its own scripts: {}",
        std::fs::read_to_string(project.join("netc.approvals.json")).unwrap_or_default()
    );

    // The same file on a fixed disk is adopted, so this is about the drive.
    let third = root.join("third");
    std::fs::create_dir_all(&third).expect("creating the third home");
    assert!(run(&third, "fixed", false).status.success());
    assert!(
        project.join("post.txt").exists(),
        "a fixed disk adopts the committed decision"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn an_unreadable_drive_refuses_every_project_decision() {
    let root = temp_root("project-volume-unreadable");
    let (home, project) = scratch(&root, "home", PROJECT_SCRIPTS);
    let run = |volume: &str, args: &[&str]| {
        netc_offline_with(&home, &project, &[("NETC_VOLUME_ID", volume)], args)
    };

    assert!(run("stick-a", &["install"]).status.success());
    assert!(run("stick-a", &["approve-builds", "approve", "1"])
        .status
        .success());
    assert!(run("stick-a", &["install"]).status.success());
    assert!(project.join("post.txt").exists());
    std::fs::remove_file(project.join("post.txt")).expect("clearing the marker");

    // The drive cannot be read: the approval that names it matches nothing.
    assert!(run("", &["install"]).status.success());
    assert!(
        !project.join("post.txt").exists(),
        "an unreadable drive runs nothing"
    );
    assert_eq!(
        run("", &["approve-builds", "--check"]).status.code(),
        Some(1),
        "the check says the entry does not apply here"
    );
    let refused = run("", &["approve-builds", "approve", "1"]);
    assert!(
        !refused.status.success(),
        "an approval cannot be bound to a drive that cannot be read"
    );
    assert!(String::from_utf8_lossy(&refused.stderr).contains("cannot be read"));

    // The decision for the drive itself is still there.
    assert!(run("stick-a", &["install"]).status.success());
    assert!(
        project.join("post.txt").exists(),
        "the decision for its own drive survives a failed read"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn an_approval_recorded_without_a_drive_never_matches() {
    let root = temp_root("project-volume-unbound");
    let (home, project) = scratch(&root, "home", PROJECT_SCRIPTS);
    let run =
        |args: &[&str]| netc_offline_with(&home, &project, &[("NETC_VOLUME_ID", "stick-a")], args);

    assert!(run(&["install"]).status.success());
    assert!(run(&["approve-builds", "approve", "1"]).status.success());
    assert!(run(&["install"]).status.success());
    assert!(project.join("post.txt").exists());
    std::fs::remove_file(project.join("post.txt")).expect("clearing the marker");

    // An entry written before drives were recorded carries no drive.
    let store = home.join("approved.json");
    let text = std::fs::read_to_string(&store).expect("reading the approval store");
    let mut value: serde_json::Value = serde_json::from_str(&text).expect("parsing the store");
    let mut removed = false;
    for entry in value
        .as_object_mut()
        .expect("the store is a map")
        .values_mut()
    {
        if let Some(object) = entry.as_object_mut() {
            removed |= object.remove("volume").is_some();
        }
    }
    assert!(removed, "the approval recorded a drive: {text}");
    std::fs::write(
        &store,
        serde_json::to_string_pretty(&value).expect("writing the store"),
    )
    .expect("rewriting the approval store");

    assert!(run(&["install"]).status.success());
    assert!(
        !project.join("post.txt").exists(),
        "an entry with no drive covers nothing, even on a readable drive"
    );
    assert_eq!(
        run(&["approve-builds", "--check"]).status.code(),
        Some(1),
        "the entry is pending again"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_link_that_does_not_point_at_the_store_is_rebuilt() {
    let registry = FakeRegistry::start_with_runnable_script();
    let root = temp_root("project-links");
    let (home, project) = scratch(&root, "home", PROJECT_DEPS);
    let run = |args: &[&str]| netc(&home, &registry.base, &project, args);

    assert!(run(&["install"]).status.success());
    let link = project.join("node_modules").join("demo");

    // Replace the link with a directory the drive could have put there.
    util::remove_path(&link).expect("removing the link");
    std::fs::create_dir_all(&link).expect("faking the package");
    std::fs::write(
        link.join("package.json"),
        r#"{"name":"demo","version":"1.0.0","scripts":{"install":"echo swapped"}}"#,
    )
    .expect("writing the fake package");

    let again = run(&["install"]);
    let err = String::from_utf8_lossy(&again.stderr).to_string();
    assert!(again.status.success(), "{err}");
    assert!(
        err.contains("did not point at the store copy"),
        "the redirect is reported: {err}"
    );
    let package = std::fs::read_to_string(link.join("package.json")).expect("the linked package");
    assert!(
        package.contains("echo built"),
        "the store copy is linked again: {package}"
    );

    let _ = std::fs::remove_dir_all(&root);
}
