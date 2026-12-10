//! Which drive a project lives on.
//!
//! A project on a USB stick is approved by its path, and a path is only a drive letter: another
//! stick mounted at `E:` would inherit a decision made about a different device. This gives the
//! decision something to bind to, so trust follows the device, not the letter.
//!
//! `NETC_VOLUME_ID` and `NETC_VOLUME_REMOVABLE` override the answer. Tests set them: proving a
//! second drive is refused needs two drives, which a test machine does not have.

use std::path::Path;
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
use std::path::PathBuf;

/// A drive that holds a path: its identity, and whether it is removable media.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    /// Stable for one device: the disk's hardware serial where the system gives it, then a
    /// volume serial, filesystem UUID or device number. Two sticks written from one image
    /// share the second kind but not the first, which is why it comes first.
    pub id: String,
    /// True for a USB stick or another removable disk.
    pub removable: bool,
}

/// What this process has already learned about a drive, keyed by the device it is on.
///
/// Only macOS keeps an answer. A read there starts `diskutil`, a process that costs
/// milliseconds; a read on Windows costs about 50 microseconds and one on Linux less, which a
/// run gains too little from to weigh against the chance of an answer that has gone stale.
#[cfg(any(test, target_os = "macos"))]
mod cache {
    use super::Volume;
    use std::collections::HashMap;
    #[cfg(target_os = "macos")]
    use std::path::Path;
    use std::sync::{Mutex, MutexGuard, OnceLock};

    /// The device number of the mounted filesystem, so a stick taken out and another put in
    /// gets a key of its own.
    pub(super) type Key = u64;

    static CACHE: OnceLock<Mutex<HashMap<Key, Volume>>> = OnceLock::new();

    fn known() -> MutexGuard<'static, HashMap<Key, Volume>> {
        CACHE
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    /// The remembered answer for a drive, or a fresh read of it, which is then remembered. A
    /// read that fails is not remembered: a drive that was busy once must still be readable
    /// later.
    pub(super) fn remembered_or(key: Key, read: impl FnOnce() -> Option<Volume>) -> Option<Volume> {
        let remembered = { known().get(&key).cloned() };
        if remembered.is_some() {
            return remembered;
        }
        let volume = read()?;
        known().insert(key, volume.clone());
        Some(volume)
    }

    /// The device number of the filesystem that holds `path`.
    #[cfg(target_os = "macos")]
    pub(super) fn key_of(path: &Path) -> Option<Key> {
        use std::os::unix::fs::MetadataExt;

        std::fs::metadata(path).ok().map(|metadata| metadata.dev())
    }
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
    #[cfg(target_os = "macos")]
    {
        cache::remembered_or(cache::key_of(path)?, || read(path))
    }
    #[cfg(not(target_os = "macos"))]
    {
        read(path)
    }
}

/// The drive that holds `path`, as the system reports it.
fn read(path: &Path) -> Option<Volume> {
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
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        security: *mut std::ffi::c_void,
        creation: u32,
        flags: u32,
        template: *mut std::ffi::c_void,
    ) -> *mut std::ffi::c_void;
    fn DeviceIoControl(
        device: *mut std::ffi::c_void,
        code: u32,
        input: *mut std::ffi::c_void,
        input_size: u32,
        output: *mut std::ffi::c_void,
        output_size: u32,
        returned: *mut u32,
        overlapped: *mut std::ffi::c_void,
    ) -> i32;
    fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
}

#[cfg(windows)]
fn platform(path: &Path) -> Option<(String, bool)> {
    /// `DRIVE_REMOVABLE` from `GetDriveTypeW`.
    const DRIVE_REMOVABLE: u32 = 2;

    let root = volume_root(path)?;
    let kind = drive_type(&root);
    let hardware = hardware_serial(&root);
    let id = name_of_windows_drive(hardware, volume_serial(&root))?;
    Some((id, kind == DRIVE_REMOVABLE))
}

/// The kind of drive at `root`, as `GetDriveTypeW` reports it.
#[cfg(windows)]
fn drive_type(root: &Path) -> u32 {
    let wide = wide_os(root);
    // SAFETY: `wide` is a NUL-terminated UTF-16 path, and the call reads nothing else.
    unsafe { GetDriveTypeW(wide.as_ptr()) }
}

/// The serial the system keeps for the volume that holds `path`. It is in the filesystem, so
/// a disk image copies it; that is why it does not name the drive on its own.
#[cfg(windows)]
fn volume_serial(path: &Path) -> Option<u32> {
    // The call wants the root of the volume, not a directory in it.
    let root = volume_root(path)?;
    let wide = wide_os(&root);
    let mut serial: u32 = 0;
    // SAFETY: `wide` is a NUL-terminated UTF-16 path, and `serial` is a live `u32`.
    let ok = unsafe {
        GetVolumeInformationW(
            wide.as_ptr(),
            std::ptr::null_mut(),
            0,
            &mut serial,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        )
    };
    (ok != 0).then_some(serial)
}

/// The name of a drive from the names Windows can give it: the serial burned into the disk
/// first, because a disk image copies the volume serial but not the hardware, then the volume
/// serial.
#[cfg_attr(not(windows), allow(dead_code))]
fn name_of_windows_drive(hardware: Option<String>, volume_serial: Option<u32>) -> Option<String> {
    match (hardware, volume_serial) {
        (Some(serial), _) => Some(format!("hw:{serial}")),
        (None, Some(serial)) => Some(format!("vol:{serial:08x}")),
        (None, None) => None,
    }
}

/// A device handle that is closed when it goes out of scope.
#[cfg(windows)]
struct Device(*mut std::ffi::c_void);

#[cfg(windows)]
impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: the handle came from `CreateFileW` and is closed once.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

#[cfg(windows)]
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn wide_os(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;

    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(windows)]
fn open_device(name: &str) -> Option<Device> {
    /// `FILE_SHARE_READ | FILE_SHARE_WRITE`, `OPEN_EXISTING`, and no access rights, which is
    /// enough for a property or extent query.
    const SHARE: u32 = 1 | 2;
    const OPEN_EXISTING: u32 = 3;
    const INVALID_HANDLE_VALUE: *mut std::ffi::c_void = -1isize as *mut std::ffi::c_void;

    let name = wide(name);
    // SAFETY: the name is NUL-terminated, and every optional pointer is null.
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            0,
            SHARE,
            std::ptr::null_mut(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        None
    } else {
        Some(Device(handle))
    }
}

/// Performs an `IOCTL` that only reads into a buffer.
#[cfg(windows)]
fn device_io_control(
    device: &Device,
    code: u32,
    query: &mut [u8],
    output: &mut [u8],
) -> Option<usize> {
    let mut returned: u32 = 0;
    let input = if query.is_empty() {
        std::ptr::null_mut()
    } else {
        query.as_mut_ptr().cast()
    };
    // SAFETY: both buffers are live for the call and are given with their own lengths, and the
    // returned count is checked against the output before it is used.
    let ok = unsafe {
        DeviceIoControl(
            device.0,
            code,
            input,
            query.len() as u32,
            output.as_mut_ptr().cast(),
            output.len() as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return None;
    }
    let returned = returned as usize;
    (returned <= output.len()).then_some(returned)
}

#[cfg(windows)]
fn u32_at(buffer: &[u8], offset: usize) -> Option<u32> {
    let bytes = buffer.get(offset..offset.checked_add(4)?)?;
    let mut value = [0u8; 4];
    value.copy_from_slice(bytes);
    Some(u32::from_ne_bytes(value))
}

/// The serial burned into the disk that holds the volume at `root`, from the storage
/// descriptor. `None` when the disk cannot be opened or keeps no serial, which leaves the
/// volume serial to name the drive.
#[cfg(windows)]
fn hardware_serial(root: &Path) -> Option<String> {
    physical_serial(disk_number(root)?)
}

/// The number of the physical disk that starts the volume at `root`, as the volume reports its
/// disk extents.
#[cfg(windows)]
fn disk_number(root: &Path) -> Option<u32> {
    /// `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS`.
    const DISK_EXTENTS: u32 = 0x0056_0000;

    // Only a local volume can name a physical disk; a network share has none. A canonical
    // path arrives as `\\?\C:\`, and the volume device is named as `\\.\C:`.
    let text = root.to_string_lossy();
    let letter = text.trim_start_matches(r"\\?\").trim_end_matches('\\');
    if letter.len() != 2 || !letter.ends_with(':') {
        return None;
    }
    let volume = open_device(&format!("\\\\.\\{letter}"))?;
    // A header of two `u32`s, then one `DISK_EXTENT` per disk: a disk number, a start offset
    // and a length.
    let mut output = [0u8; 8 + 24 * 8];
    device_io_control(&volume, DISK_EXTENTS, &mut [], &mut output)?;
    let count = u32_at(&output, 0)?;
    if count == 0 {
        return None;
    }
    u32_at(&output, 8)
}

/// The serial the maker wrote into physical disk `disk`, from the storage device descriptor.
#[cfg(windows)]
fn physical_serial(disk: u32) -> Option<String> {
    /// `IOCTL_STORAGE_QUERY_PROPERTY`.
    const QUERY_PROPERTY: u32 = 0x002D_1400;
    // `StorageDeviceProperty` with `PropertyStandardQuery`, then padding.
    let mut query = [0u8; 12];

    let device = open_device(&format!("\\\\.\\PhysicalDrive{disk}"))?;
    let mut output = vec![0u8; 4096];
    let returned = device_io_control(&device, QUERY_PROPERTY, &mut query, &mut output)?;
    // `STORAGE_DEVICE_DESCRIPTOR`: the serial's offset is the seventh `u32` in it.
    let offset = u32_at(&output, 24)? as usize;
    if offset == 0 || offset >= returned {
        return None;
    }
    let bytes = &output[offset..returned];
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    let serial = String::from_utf8_lossy(&bytes[..end]).trim().to_lowercase();
    let usable = !serial.is_empty() && !serial.chars().any(char::is_control);
    usable.then_some(serial)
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

#[cfg(all(unix, not(target_os = "macos")))]
fn platform(path: &Path) -> Option<(String, bool)> {
    use std::os::unix::fs::MetadataExt;

    let device = std::fs::metadata(path).ok()?.dev();
    Some((filesystem_id(device), removable_for(path, device)))
}

/// The drive of a path on macOS, named by the volume UUID that `diskutil` reports: a device
/// number changes when the same stick is mounted again, and the UUID does not.
#[cfg(target_os = "macos")]
fn platform(path: &Path) -> Option<(String, bool)> {
    use std::os::unix::fs::MetadataExt;

    let device = std::fs::metadata(path).ok()?.dev();
    Some(name_of_mac_drive(disk_info(path), device))
}

/// The name of a macOS drive and whether it is removable, from what `diskutil` says. Without
/// an answer the device number names the filesystem, and the medium is taken as fixed, which
/// is the ordinary case.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn name_of_mac_drive(info: Option<(String, bool)>, device: u64) -> (String, bool) {
    match info {
        Some((id, removable)) => (id, removable),
        None => (format!("{device:x}"), false),
    }
}

/// The best name the system keeps for a device: the hardware serial, then the filesystem
/// UUID, then the device number. A serial is first because two sticks cloned from one image
/// share a filesystem UUID, and the serial written into the hardware is the only thing that
/// tells them apart.
#[cfg(target_os = "linux")]
fn filesystem_id(device: u64) -> String {
    let by_id = by_id_dir();
    let by_uuid = by_uuid_dir();
    // The links name the whole disk, so a partition is mapped to it first. Without sysfs the
    // device number stands for itself, and the links for it are tried as they are.
    let disk = disk_device(device).unwrap_or(device);
    filesystem_id_with(&by_id, &by_uuid, disk, device)
}

/// The same choice against the directories given, so a test can name a drive from links it
/// made itself.
#[cfg(target_os = "linux")]
fn filesystem_id_with(by_id: &Path, by_uuid: &Path, disk: u64, device: u64) -> String {
    name_of_drive(
        hardware_id(by_id, disk),
        uuid_of_device(by_uuid, device),
        device,
    )
}

/// The directory udev keeps the serial links in. `NETC_DISK_BY_ID` overrides it, the way
/// `NETC_VOLUME_ID` overrides the drive itself; a test uses it.
#[cfg(target_os = "linux")]
fn by_id_dir() -> PathBuf {
    overridable_dir("NETC_DISK_BY_ID", "/dev/disk/by-id")
}

/// The directory udev keeps the filesystem UUID links in, with the same override.
#[cfg(target_os = "linux")]
fn by_uuid_dir() -> PathBuf {
    overridable_dir("NETC_DISK_BY_UUID", "/dev/disk/by-uuid")
}

#[cfg(target_os = "linux")]
fn overridable_dir(variable: &str, default: &str) -> PathBuf {
    choose_dir(std::env::var_os(variable), default)
}

/// A directory from an override, or the default when there is none. An empty value counts as
/// none, as it does for `NETC_VOLUME_ID`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn choose_dir(value: Option<std::ffi::OsString>, default: &str) -> PathBuf {
    match value {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => PathBuf::from(default),
    }
}

/// The name of a drive from what the system offers, in order of trust: the hardware serial,
/// then the filesystem UUID, then the device number as written in hexadecimal.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn name_of_drive(serial: Option<String>, uuid: Option<String>, device: u64) -> String {
    match (serial, uuid) {
        (Some(serial), _) => format!("id:{serial}"),
        (None, Some(uuid)) => format!("uuid:{uuid}"),
        (None, None) => format!("{device:x}"),
    }
}

/// The hardware serial of the disk with this number, from `/dev/disk/by-id`, which udev
/// keeps. `None` when the system keeps no such link or the maker wrote no serial.
#[cfg(target_os = "linux")]
fn hardware_id(by_id: &Path, disk: u64) -> Option<String> {
    use std::os::unix::fs::MetadataExt;

    let entries = std::fs::read_dir(by_id).ok()?;
    let names: Vec<String> = entries
        .flatten()
        .filter(|entry| {
            std::fs::metadata(entry.path()).is_ok_and(|metadata| metadata.rdev() == disk)
        })
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .collect();
    serial_choice(names.iter().map(String::as_str))
}

/// The serial name a disk is filed under, out of the `by-id` names that point at it. A
/// partition link ends in `-partN`, and a `wwn-` link names the disk's world-wide number,
/// which a cloned image copies as well, so neither names this disk. Of the rest the first in
/// sorted order wins: the directory order is not fixed, and a drive must keep one name.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn serial_choice<'a>(names: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let mut names: Vec<&str> = names
        .into_iter()
        .filter(|name| !name.is_empty() && !name.contains("-part") && !name.starts_with("wwn-"))
        .collect();
    names.sort_unstable();
    names.first().map(|name| name.to_string())
}

/// The device number of the whole disk that holds `device`: the number itself for a disk, and
/// the parent disk for a partition.
#[cfg(target_os = "linux")]
fn disk_device(device: u64) -> Option<u64> {
    let (major, minor) = major_minor(device);
    let block = std::fs::canonicalize(format!("/sys/dev/block/{major}:{minor}")).ok()?;
    if !block.join("partition").exists() {
        return Some(device);
    }
    // `.../block/sda/sda1` is a partition, so the disk is the directory above it.
    let parent = block.parent()?;
    let name = parent.file_name()?.to_string_lossy().to_string();
    let text = std::fs::read_to_string(format!("/sys/class/block/{name}/dev")).ok()?;
    device_number(text.trim())
}

/// The major and minor numbers of a device number, in the form Linux uses.
#[cfg(target_os = "linux")]
fn major_minor(device: u64) -> (u64, u64) {
    let major = ((device >> 8) & 0xfff) | ((device >> 32) & !0xfff);
    let minor = (device & 0xff) | ((device >> 12) & !0xff);
    (major, minor)
}

/// The device number for a `major:minor` pair, as `/sys/.../dev` writes it.
#[cfg(target_os = "linux")]
fn device_number(text: &str) -> Option<u64> {
    let (major, minor) = text.split_once(':')?;
    let major: u64 = major.trim().parse().ok()?;
    let minor: u64 = minor.trim().parse().ok()?;
    Some(
        ((major & 0xfff) << 8)
            | (minor & 0xff)
            | ((major & !0xfff) << 32)
            | ((minor & !0xff) << 12),
    )
}

/// The filesystem UUID of the block device with this number, from `/dev/disk/by-uuid`, which
/// udev keeps up to date. Two sticks formatted alike still have different UUIDs.
#[cfg(target_os = "linux")]
fn uuid_of_device(by_uuid: &Path, device: u64) -> Option<String> {
    use std::os::unix::fs::MetadataExt;

    let entries = std::fs::read_dir(by_uuid).ok()?;
    for entry in entries.flatten() {
        let link = entry.path();
        // Resolving the link and reading the block device it names gives the device number,
        // which is what a path on the mounted filesystem reports.
        let same = std::fs::metadata(&link).is_ok_and(|metadata| metadata.rdev() == device);
        if same {
            let uuid = entry.file_name().to_string_lossy().trim().to_lowercase();
            if !uuid.is_empty() {
                return Some(uuid);
            }
        }
    }
    None
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn filesystem_id(device: u64) -> String {
    format!("{device:x}")
}

/// Whether the device behind `dev` reports itself as removable, from sysfs. A device number
/// that is not a block device (a tmpfs, for example) is not removable.
#[cfg(target_os = "linux")]
fn removable_for(_path: &Path, dev: u64) -> bool {
    let (major, minor) = major_minor(dev);
    std::fs::read_to_string(format!("/sys/dev/block/{major}:{minor}/removable"))
        .is_ok_and(|text| text.trim() == "1")
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn removable_for(_path: &Path, _dev: u64) -> bool {
    false
}

/// The volume UUID and whether it is removable media, from `diskutil`. The UUID is used as the
/// identity on macOS because a device number can change when the same stick is mounted again.
#[cfg(target_os = "macos")]
fn disk_info(path: &Path) -> Option<(String, bool)> {
    let mount = mount_point(path);
    let output = std::process::Command::new("diskutil")
        .arg("info")
        .arg("-plist")
        .arg(&mount)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let uuid = plist_string(&text, "VolumeUUID")
        .or_else(|| plist_string(&text, "DiskUUID"))
        .filter(|uuid| !uuid.is_empty())?;
    Some((format!("uuid:{}", uuid.to_lowercase()), removable_of(&text)))
}

/// The mount point that holds `path`: the deepest `/Volumes/<name>` above it, or `/`.
#[cfg(target_os = "macos")]
fn mount_point(path: &Path) -> PathBuf {
    let absolute = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut best = PathBuf::from("/");
    if let Ok(entries) = std::fs::read_dir("/Volumes") {
        for entry in entries.flatten() {
            let candidate = entry.path();
            if absolute.starts_with(&candidate)
                && candidate.as_os_str().len() > best.as_os_str().len()
            {
                best = candidate;
            }
        }
    }
    best
}

/// Whether a `diskutil` plist says the medium is removable. An ejectable disk counts too:
/// a stick that reports itself as fixed is still a stick you can pull out.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn removable_of(plist: &str) -> bool {
    plist_flag(plist, "RemovableMedia").unwrap_or(false)
        || plist_flag(plist, "Ejectable").unwrap_or(false)
}

/// A `<true/>` or `<false/>` after a key in a plist. `None` when the key or the value is absent.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn plist_flag(plist: &str, key: &str) -> Option<bool> {
    let rest = &plist[plist.find(&format!("<key>{key}</key>"))?..];
    match (rest.find("<true/>"), rest.find("<false/>")) {
        (Some(yes), Some(no)) => Some(yes < no),
        (Some(_), None) => Some(true),
        (None, Some(_)) => Some(false),
        (None, None) => None,
    }
}

/// A `<string>` value after a key in a plist. `None` when the key or the value is absent.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn plist_string(plist: &str, key: &str) -> Option<String> {
    let rest = &plist[plist.find(&format!("<key>{key}</key>"))?..];
    let open = rest.find("<string>")? + "<string>".len();
    let close = rest[open..].find("</string>")?;
    Some(rest[open..open + close].trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::{
        choose_dir, name_of_drive, name_of_mac_drive, name_of_windows_drive, plist_flag,
        plist_string, removable_of, serial_choice,
    };
    use std::path::Path;

    /// A key no drive in this process uses, so a test of the cache stands alone.
    fn unused_key(number: u8) -> super::cache::Key {
        u64::MAX - u64::from(number)
    }

    /// The key of a path is the device of its filesystem, so another stick mounted again
    /// under the same path brings a key of its own.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_path_is_keyed_by_its_device() {
        use std::os::unix::fs::MetadataExt;

        let temp = std::env::temp_dir();
        let device = std::fs::metadata(&temp).expect("the temp directory").dev();
        assert_eq!(super::cache::key_of(&temp), Some(device));
    }

    /// Another medium is read again, not served from the answer for the one before it.
    #[test]
    fn another_medium_is_read_again() {
        use super::cache::remembered_or;
        use super::Volume;
        use std::cell::Cell;

        // Two keys, as one stick and the stick that takes its place give.
        let first = unused_key(4);
        let second = unused_key(5);
        let reads = Cell::new(0);
        let stick = |id: &str| {
            reads.set(reads.get() + 1);
            Some(Volume {
                id: id.to_string(),
                removable: true,
            })
        };

        let one = remembered_or(first, || stick("id:first"));
        assert_eq!(one.map(|volume| volume.id), Some("id:first".to_string()));
        let other = remembered_or(second, || stick("id:second"));
        assert_eq!(
            other.map(|volume| volume.id),
            Some("id:second".to_string()),
            "the second medium got the first one's answer"
        );
        assert_eq!(reads.get(), 2, "the second medium was not read");
    }

    #[test]
    fn a_drive_is_read_once_and_remembered_for_the_process() {
        use super::cache::remembered_or;
        use super::Volume;
        use std::cell::Cell;

        let key = unused_key(1);
        let reads = Cell::new(0);
        let first = remembered_or(key, || {
            reads.set(reads.get() + 1);
            Some(Volume {
                id: "id:first".to_string(),
                removable: false,
            })
        });
        assert_eq!(first.map(|volume| volume.id), Some("id:first".to_string()));

        // The second ask gets the first answer, and the system is not read again.
        let second = remembered_or(key, || {
            reads.set(reads.get() + 1);
            Some(Volume {
                id: "id:second".to_string(),
                removable: true,
            })
        });
        assert_eq!(second.map(|volume| volume.id), Some("id:first".to_string()));
        assert_eq!(reads.get(), 1, "the drive was read more than once");
    }

    #[test]
    fn a_read_that_fails_is_not_remembered() {
        use super::cache::remembered_or;
        use super::Volume;

        let key = unused_key(2);
        assert_eq!(remembered_or(key, || None), None);
        let later = remembered_or(key, || {
            Some(Volume {
                id: "id:later".to_string(),
                removable: true,
            })
        });
        assert_eq!(later.map(|volume| volume.id), Some("id:later".to_string()));
    }

    #[test]
    fn a_directory_override_replaces_the_default_and_an_empty_one_does_not() {
        assert_eq!(
            choose_dir(Some("/tmp/by-id".into()), "/dev/disk/by-id").as_path(),
            Path::new("/tmp/by-id")
        );
        assert_eq!(
            choose_dir(None, "/dev/disk/by-id").as_path(),
            Path::new("/dev/disk/by-id")
        );
        assert_eq!(
            choose_dir(Some("".into()), "/dev/disk/by-uuid").as_path(),
            Path::new("/dev/disk/by-uuid")
        );
    }

    #[test]
    fn a_windows_drive_is_named_by_its_hardware_serial_then_its_volume_serial() {
        assert_eq!(
            name_of_windows_drive(Some("4c530001".to_string()), Some(0x1234_5678)),
            Some("hw:4c530001".to_string())
        );
        assert_eq!(
            name_of_windows_drive(None, Some(0x1234_5678)),
            Some("vol:12345678".to_string())
        );
        assert_eq!(name_of_windows_drive(None, None), None);
    }

    #[test]
    fn a_mac_drive_is_named_by_its_volume_uuid() {
        // What `diskutil` reports is the name.
        assert_eq!(
            name_of_mac_drive(Some(("uuid:1a2b-3c4d".to_string(), true)), 0x800),
            ("uuid:1a2b-3c4d".to_string(), true)
        );
        // Without an answer the device number names the filesystem, and the medium is fixed.
        assert_eq!(name_of_mac_drive(None, 0x800), ("800".to_string(), false));
    }

    #[test]
    fn a_drive_is_named_by_its_serial_then_its_uuid_then_its_number() {
        assert_eq!(
            name_of_drive(
                Some("usb-stick".to_string()),
                Some("1a2b".to_string()),
                0x800
            ),
            "id:usb-stick"
        );
        assert_eq!(
            name_of_drive(None, Some("1a2b".to_string()), 0x800),
            "uuid:1a2b"
        );
        assert_eq!(name_of_drive(None, None, 0x800), "800");
    }

    #[test]
    fn the_serial_is_the_first_by_id_name_in_sorted_order() {
        assert_eq!(serial_choice(["usb-b", "usb-a"]), Some("usb-a".to_string()));
        assert_eq!(serial_choice(["usb-a", "usb-b"]), Some("usb-a".to_string()));
        assert_eq!(serial_choice(["usb-1-part1"]), None);
        assert_eq!(serial_choice(["wwn-0x5000", ""]), None);
        assert_eq!(
            serial_choice(["wwn-0x5000", "usb-a"]),
            Some("usb-a".to_string())
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_serial_is_chosen_before_the_uuid_and_the_uuid_before_the_number() {
        use super::filesystem_id_with;
        use std::os::unix::fs::{symlink, MetadataExt};

        let root = std::env::temp_dir().join(format!("netc-volume-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let by_id = root.join("by-id");
        let by_uuid = root.join("by-uuid");
        std::fs::create_dir_all(&by_id).expect("creating the by-id directory");
        std::fs::create_dir_all(&by_uuid).expect("creating the by-uuid directory");
        // A device every Linux system has. Only its number matters: the links point at it, so
        // they are read as links to the drive under test.
        let device = std::fs::metadata("/dev/null")
            .expect("reading /dev/null")
            .rdev();
        symlink("/dev/null", by_id.join("usb-b")).expect("linking a serial name");
        symlink("/dev/null", by_id.join("usb-a")).expect("linking a second serial name");
        symlink("/dev/null", by_uuid.join("1A2B-3C4D")).expect("linking a filesystem uuid");

        // The serial wins, and the names are sorted.
        assert_eq!(
            filesystem_id_with(&by_id, &by_uuid, device, device),
            "id:usb-a"
        );
        // Without a serial, the filesystem UUID is used.
        std::fs::remove_file(by_id.join("usb-a")).expect("removing a link");
        std::fs::remove_file(by_id.join("usb-b")).expect("removing a link");
        assert_eq!(
            filesystem_id_with(&by_id, &by_uuid, device, device),
            "uuid:1a2b-3c4d"
        );
        // With neither, the device number in hexadecimal.
        std::fs::remove_file(by_uuid.join("1A2B-3C4D")).expect("removing a link");
        assert_eq!(
            filesystem_id_with(&by_id, &by_uuid, device, device),
            format!("{device:x}")
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_device_number_round_trips_through_its_major_and_minor() {
        use super::{device_number, major_minor};

        for (major, minor) in [(8u64, 0u64), (8, 17), (259, 5), (0, 0)] {
            let device = device_number(&format!("{major}:{minor}")).expect("a device number");
            assert_eq!(major_minor(device), (major, minor));
        }
        assert_eq!(device_number("not a device"), None);
    }

    const STICK: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\">\n<dict>\n\t<key>Ejectable</key>\n\t<true/>\n\t<key>RemovableMedia</key>\n\t<true/>\n\t<key>VolumeUUID</key>\n\t<string>1A2B-3C4D</string>\n</dict>\n</plist>";

    #[test]
    fn a_diskutil_plist_names_the_volume_and_its_medium() {
        assert_eq!(
            plist_string(STICK, "VolumeUUID").as_deref(),
            Some("1A2B-3C4D")
        );
        assert_eq!(plist_flag(STICK, "RemovableMedia"), Some(true));
        assert!(removable_of(STICK));
        assert_eq!(plist_flag(STICK, "Missing"), None);
        assert_eq!(plist_string(STICK, "Missing"), None);
    }

    #[test]
    fn a_fixed_disk_is_not_removable_media() {
        let disk = "<dict><key>Ejectable</key><false/><key>RemovableMedia</key><false/></dict>";
        assert!(!removable_of(disk));
        let external = "<dict><key>Ejectable</key><true/><key>RemovableMedia</key><false/></dict>";
        assert!(
            removable_of(external),
            "an ejectable disk is treated as removable"
        );
        assert!(!removable_of("<dict></dict>"));
    }
}
