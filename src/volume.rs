//! Which drive a project lives on.
//!
//! A project on a USB stick is approved by its path, and a path is only a drive letter: another
//! stick mounted at `E:` would inherit a decision made about a different device. This gives the
//! decision something to bind to, so trust follows the device, not the letter.
//!
//! `NETC_VOLUME_ID` and `NETC_VOLUME_REMOVABLE` override the answer. Tests set them: proving a
//! second drive is refused needs two drives, which a test machine does not have.

use std::path::{Path, PathBuf};

/// A drive that holds a path: its identity, and whether it is removable media.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    /// Stable within one boot for one device: the volume serial on Windows, the device number
    /// elsewhere. Two drives never share it, and a reformat or remount can change it, which
    /// only makes a decision stale.
    pub id: String,
    /// True for a USB stick or another removable disk.
    pub removable: bool,
}

/// The volume that holds `path`, or `None` when it cannot be read.
pub fn of(path: &Path) -> Option<Volume> {
    if let Some(id) = std::env::var_os("NETC_VOLUME_ID") {
        let id = id.to_string_lossy().trim().to_string();
        if id.is_empty() {
            return None;
        }
        let removable = std::env::var_os("NETC_VOLUME_REMOVABLE")
            .is_some_and(|value| value.to_string_lossy() != "0");
        return Some(Volume { id, removable });
    }
    let (id, removable) = platform(path)?;
    Some(Volume { id, removable })
}

/// Whether `path` lives on removable media. `false` when it cannot be read: the safe default is
/// to treat a drive as fixed only when the OS says so, but a failed read must not block work,
/// and a fixed drive is the ordinary case.
pub fn is_removable(path: &Path) -> bool {
    of(path).is_some_and(|volume| volume.removable)
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GetVolumeInformationW(
        root: *const u16,
        name: *mut u16,
        name_size: u32,
        serial: *mut u32,
        max_component: *mut u32,
        flags: *mut u32,
        fs_name: *mut u16,
        fs_name_size: u32,
    ) -> i32;
    fn GetDriveTypeW(root: *const u16) -> u32;
}

#[cfg(windows)]
fn platform(path: &Path) -> Option<(String, bool)> {
    use std::os::windows::ffi::OsStrExt;

    /// `DRIVE_REMOVABLE` from `GetDriveTypeW`.
    const DRIVE_REMOVABLE: u32 = 2;

    let root = volume_root(path)?;
    let wide: Vec<u16> = root
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `wide` is a NUL-terminated UTF-16 path, and every out-pointer is either null or
    // points at a live local of the size the call expects.
    unsafe {
        let kind = GetDriveTypeW(wide.as_ptr());
        let mut serial: u32 = 0;
        let ok = GetVolumeInformationW(
            wide.as_ptr(),
            std::ptr::null_mut(),
            0,
            &mut serial,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        if ok == 0 {
            return None;
        }
        Some((format!("{serial:08x}"), kind == DRIVE_REMOVABLE))
    }
}

/// The root of the volume a path is on: `E:\` for `E:\work\app`, or the share for a UNC path.
#[cfg(windows)]
fn volume_root(path: &Path) -> Option<PathBuf> {
    for component in path.components() {
        if let std::path::Component::Prefix(prefix) = component {
            let mut root = prefix.as_os_str().to_os_string();
            if !root.to_string_lossy().ends_with('\\') {
                root.push("\\");
            }
            return Some(PathBuf::from(root));
        }
    }
    None
}

#[cfg(unix)]
fn platform(path: &Path) -> Option<(String, bool)> {
    use std::os::unix::fs::MetadataExt;

    let device = std::fs::metadata(path).ok()?.dev();
    Some((format!("{device:x}"), is_removable_device(device)))
}

/// Whether the block device behind `dev` reports itself as removable, from sysfs. A device
/// number that is not a block device (a tmpfs, for example) is not removable.
#[cfg(target_os = "linux")]
fn is_removable_device(dev: u64) -> bool {
    let major = ((dev >> 8) & 0xfff) | ((dev >> 32) & !0xfff);
    let minor = (dev & 0xff) | ((dev >> 12) & !0xff);
    std::fs::read_to_string(format!("/sys/dev/block/{major}:{minor}/removable"))
        .is_ok_and(|text| text.trim() == "1")
}

#[cfg(all(unix, not(target_os = "linux")))]
fn is_removable_device(_dev: u64) -> bool {
    false
}
