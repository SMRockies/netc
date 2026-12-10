//! The drive lookup on macOS starts `diskutil`, which costs a process. One run must not pay
//! for it more than once for the same drive, so this test puts a fake `diskutil` on `PATH`
//! that counts its own starts.

#![cfg(target_os = "macos")]

use std::path::{Path, PathBuf};

/// A directory for this test, emptied before it starts.
fn scratch(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("netc-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("creating the scratch directory");
    root
}

/// Writes a fake `diskutil` into `bin` that counts each start and answers with a plist that
/// says the medium is removable. The count is kept in `count`.
fn fake_diskutil(bin: &Path, count: &Path) {
    use std::os::unix::fs::PermissionsExt;

    std::fs::create_dir_all(bin).expect("creating the bin directory");
    let script = bin.join("diskutil");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\n\
             printf x >> '{count}'\n\
             cat <<'PLIST'\n\
             <?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <plist version=\"1.0\">\n\
             <dict>\n\
             <key>RemovableMedia</key>\n\
             <true/>\n\
             <key>VolumeUUID</key>\n\
             <string>1A2B-3C4D</string>\n\
             </dict>\n\
             </plist>\n\
             PLIST\n",
            count = count.display()
        ),
    )
    .expect("writing the fake diskutil");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .expect("making the fake diskutil executable");
}

/// Puts `bin` first on `PATH`, so it is the `diskutil` a lookup finds.
fn use_path(bin: &Path) {
    let current = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs = vec![bin.to_path_buf()];
    dirs.extend(std::env::split_paths(&current));
    let joined = std::env::join_paths(dirs).expect("joining the PATH");
    std::env::set_var("PATH", joined);
}

/// How many times the fake `diskutil` has started.
fn starts(count: &Path) -> usize {
    std::fs::read(count).map(|bytes| bytes.len()).unwrap_or(0)
}

#[test]
fn one_run_starts_diskutil_once_for_a_drive() {
    let root = scratch("diskutil-cache");
    let bin = root.join("bin");
    let count = root.join("calls");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("creating the project directory");
    fake_diskutil(&bin, &count);
    use_path(&bin);
    // An override would answer without looking at the drive, so the test would prove nothing.
    std::env::remove_var("NETC_VOLUME_ID");
    std::env::remove_var("NETC_VOLUME_REMOVABLE");

    let first = netc::volume::of(&project).expect("the drive of the project");
    assert_eq!(
        first.id, "uuid:1a2b-3c4d",
        "the volume UUID names the drive, as the fake diskutil reports it"
    );
    assert!(
        first.removable,
        "the fake diskutil says the medium is removable"
    );
    assert_eq!(starts(&count), 1, "the first read starts diskutil once");

    // The same drive, asked about again in the same process, is not read again.
    let second = netc::volume::of(&project).expect("the drive of the project");
    assert_eq!(second, first, "the remembered answer is the same");
    assert_eq!(starts(&count), 1, "the second read must not start diskutil");

    // A drive the environment names starts no diskutil at all.
    std::env::set_var("NETC_VOLUME_ID", "stick-a");
    let named = netc::volume::of(&project).expect("the named drive");
    assert_eq!(named.id, "stick-a");
    assert_eq!(starts(&count), 1, "an override starts no diskutil");

    let _ = std::fs::remove_dir_all(&root);
}
