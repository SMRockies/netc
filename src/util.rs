//! Small helpers shared across netc: JSON on disk, paths, hashes and colours.

use std::fs;
use std::io::{self, IsTerminal};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha512};

pub fn color_enabled() -> bool {
    if std::env::var_os("NO_COLOR").is_some() {
        return false;
    }
    if let Some(value) = std::env::var_os("FORCE_COLOR") {
        if value != "0" {
            return true;
        }
    }
    io::stdout().is_terminal()
}

fn paint(code: &str, text: &str) -> String {
    if color_enabled() {
        format!("\u{1b}[{code}m{text}\u{1b}[0m")
    } else {
        text.to_string()
    }
}

pub fn bold(text: &str) -> String {
    paint("1", text)
}

pub fn dim(text: &str) -> String {
    paint("2", text)
}

pub fn red(text: &str) -> String {
    paint("31", text)
}

pub fn green(text: &str) -> String {
    paint("32", text)
}

pub fn yellow(text: &str) -> String {
    paint("33", text)
}

pub fn cyan(text: &str) -> String {
    paint("36", text)
}

pub fn read_json_opt<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err).with_context(|| format!("reading {}", path.display())),
    };
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let value =
        serde_json::from_str(text).with_context(|| format!("parsing {}", path.display()))?;
    Ok(Some(value))
}

pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    read_json_opt(path)?.with_context(|| format!("{} does not exist", path.display()))
}

pub fn write_json<T: serde::Serialize + ?Sized>(path: &Path, value: &T) -> Result<()> {
    let mut text = serde_json::to_string_pretty(value)?;
    text.push('\n');
    write_text(path, &text)
}

pub fn write_text(path: &Path, text: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        }
    }
    fs::write(path, text).with_context(|| format!("writing {}", path.display()))
}

pub fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Stable cache key for a string (used for tarball files).
pub fn digest_hex(input: &str) -> String {
    to_hex(&Sha256::digest(input.as_bytes()))
}

pub fn sha1_hex(data: &[u8]) -> String {
    to_hex(&Sha1::digest(data))
}

/// Checks an npm `integrity` string (e.g. `sha512-...`) against downloaded bytes.
pub fn verify_integrity(data: &[u8], integrity: &str) -> bool {
    let mut checked = false;
    for part in integrity.split_whitespace() {
        let Some((algorithm, expected)) = part.split_once('-') else {
            continue;
        };
        let actual = match algorithm {
            "sha512" => B64.encode(Sha512::digest(data)),
            "sha256" => B64.encode(Sha256::digest(data)),
            // Integrity values are SRI-encoded (base64), even for sha1. The
            // separate `shasum` field is the one that uses hex.
            "sha1" => B64.encode(Sha1::digest(data)),
            _ => continue,
        };
        checked = true;
        if actual != expected {
            return false;
        }
    }
    checked
}

pub fn now_secs_string() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs();
    secs.to_string()
}

/// Get current time as epoch seconds i64.
pub fn now_secs_i64() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or(std::time::Duration::ZERO)
        .as_secs() as i64
}

/// A UTC calendar date (`YYYY-MM-DD`) for epoch seconds: the listing shows when a build
/// was approved, and a date crate would be a heavy dependency for one column.
pub fn date_from_unix(secs: i64) -> String {
    // Civil-from-days, after Howard Hinnant's algorithm: the epoch is shifted so leap days
    // fall at the end of the year and the month arithmetic needs no table.
    let days = secs.div_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// A UTC clock time (`HH:MM:SS`) for epoch seconds, for records where the day is not enough
/// and a date crate would still be a heavy dependency for one column.
pub fn time_from_unix(secs: i64) -> String {
    let of_day = secs.rem_euclid(86_400);
    format!(
        "{:02}:{:02}:{:02}",
        of_day / 3_600,
        (of_day % 3_600) / 60,
        of_day % 60
    )
}

/// Prepends `entries` to the process `PATH`.
pub fn prepend_path(entries: &[PathBuf]) -> std::ffi::OsString {
    let mut paths = entries.to_vec();
    if let Some(existing) = std::env::var_os("PATH") {
        paths.extend(std::env::split_paths(&existing));
    }
    std::env::join_paths(paths).unwrap_or_default()
}

pub fn sleep_ms(millis: u64) {
    std::thread::sleep(Duration::from_millis(millis));
}

pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Removes a file, a directory, or a link (junction/symlink) *without* touching the
/// directory a link points at. That last part is what keeps the shared store safe.
pub fn remove_path(path: &Path) -> Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err).with_context(|| format!("inspecting {}", path.display())),
    };

    if metadata.file_type().is_symlink() {
        // On Windows a junction is reported as a symlink; remove_dir drops the link only.
        if fs::remove_dir(path).is_ok() {
            return Ok(());
        }
        let _ = fs::remove_file(path);
        return Ok(());
    }

    if metadata.is_dir() {
        fs::remove_dir_all(path).with_context(|| format!("removing {}", path.display()))?;
    } else {
        fs::remove_file(path).with_context(|| format!("removing {}", path.display()))?;
    }
    Ok(())
}

fn copy_dir_inner(source: &Path, destination: &Path) -> Result<()> {
    fs::create_dir_all(destination)
        .with_context(|| format!("creating {}", destination.display()))?;
    for entry in fs::read_dir(source).with_context(|| format!("reading {}", source.display()))? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let from = entry.path();
        let to = destination.join(entry.file_name());
        if file_type.is_symlink() {
            let target = match fs::read_link(&from) {
                Ok(target) => target,
                Err(_) => continue,
            };
            #[cfg(windows)]
            {
                if fs::metadata(&from).map(|m| m.is_dir()).unwrap_or(false) {
                    let _ = std::os::windows::fs::symlink_dir(target, &to);
                } else {
                    let _ = std::os::windows::fs::symlink_file(target, &to);
                }
            }
            #[cfg(not(windows))]
            {
                let _ = std::os::unix::fs::symlink(target, &to);
            }
        } else if file_type.is_dir() {
            copy_dir_inner(&from, &to)?;
        } else {
            fs::copy(&from, &to)
                .with_context(|| format!("copying {} to {}", from.display(), to.display()))?;
        }
    }
    Ok(())
}

pub fn copy_dir(source: &Path, destination: &Path) -> Result<()> {
    remove_path(destination)?;
    copy_dir_inner(source, destination)
}

/// Relative path from `from_dir` to `target`, used by bin shims so they keep working
/// when a project or the store is moved.
pub fn relative_path(from_dir: &Path, target: &Path) -> PathBuf {
    let from: Vec<Component> = from_dir.components().collect();
    let to: Vec<Component> = target.components().collect();
    let mut common = 0;
    while common < from.len() && common < to.len() && from[common] == to[common] {
        common += 1;
    }
    let mut out = PathBuf::new();
    for _ in common..from.len() {
        out.push("..");
    }
    for component in &to[common..] {
        out.push(component.as_os_str());
    }
    out
}

/// Same as [`relative_path`], but returns the absolute path when the two paths live on
/// different volumes (a relative path between `C:` and `D:` does not exist).
pub fn relative_or_absolute(from_dir: &Path, target: &Path) -> PathBuf {
    if !same_volume(from_dir, target) {
        return target.to_path_buf();
    }
    relative_path(from_dir, target)
}

/// Whether two paths live on the same volume / share a comparable root.
fn same_volume(from: &Path, to: &Path) -> bool {
    let from_first = from.components().next();
    let to_first = to.components().next();
    match (from_first, to_first) {
        (Some(left), Some(right)) => {
            #[cfg(windows)]
            {
                left.as_os_str().eq_ignore_ascii_case(right.as_os_str())
            }
            #[cfg(not(windows))]
            {
                left == right
            }
        }
        (None, None) => true,
        // One side is absolute and the other relative: no safe relative path.
        _ => false,
    }
}

pub fn dir_size(path: &Path) -> u64 {
    let mut total = 0;
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            total += dir_size(&entry.path());
        } else if let Ok(metadata) = entry.metadata() {
            total += metadata.len();
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn dates_render_as_utc_calendar_days() {
        assert_eq!(date_from_unix(0), "1970-01-01");
        // A leap day, so the shifted year in the algorithm is exercised.
        assert_eq!(date_from_unix(951_782_400), "2000-02-29");
        assert_eq!(date_from_unix(1_700_000_000), "2023-11-14");
    }

    #[test]
    fn relative_path_walks_up_common_root() {
        let from = PathBuf::from("C:/proj/node_modules/.bin");
        let to = PathBuf::from("C:/store/packages/foo/1.0.0/bin/cli.js");
        let rel = relative_path(&from, &to);
        assert_eq!(
            rel,
            PathBuf::from("../../../store/packages/foo/1.0.0/bin/cli.js")
        );
    }

    #[test]
    fn relative_path_same_dir_is_empty() {
        let dir = PathBuf::from("C:/x");
        assert_eq!(relative_path(&dir, &dir), PathBuf::new());
    }

    #[test]
    fn relative_or_absolute_same_volume_is_relative() {
        let from = PathBuf::from("C:/proj/node_modules/.bin");
        let to = PathBuf::from("C:/store/foo.js");
        let out = relative_or_absolute(&from, &to);
        assert!(out.is_relative());
        assert!(!out.to_string_lossy().contains("C:"));
    }

    // Drive letters only mean "volume" on Windows; elsewhere these are just path
    // components, so the cross-volume behaviour cannot be exercised.
    #[cfg(windows)]
    #[test]
    fn relative_or_absolute_cross_drive_is_absolute() {
        let from = PathBuf::from("C:/proj/node_modules/.bin");
        let to = PathBuf::from("D:/store/packages/foo/1.0.0/bin/cli.js");
        let out = relative_or_absolute(&from, &to);
        assert_eq!(out, to);
        assert!(out.is_absolute());
    }

    #[cfg(windows)]
    #[test]
    fn relative_or_absolute_case_insensitive_drive() {
        let from = PathBuf::from("c:/proj/.bin");
        let to = PathBuf::from("C:/store/foo.js");
        let out = relative_or_absolute(&from, &to);
        assert!(out.is_relative());
    }

    #[test]
    fn relative_or_absolute_relative_target_stays_relative() {
        let from = PathBuf::from("C:/proj/.bin");
        let to = PathBuf::from("foo.js");
        let out = relative_or_absolute(&from, &to);
        assert_eq!(out, to);
    }

    #[test]
    fn verify_integrity_sha512() {
        let data = b"hello";
        // sha512 of "hello"
        let expected = "sha512-m3HSJL1i83hdltRq0+o9czGb+8KJDKra4t/3JRlnPKcjI8PZm6XBHXx6zG4UuMXaDEZjR1wuXDre9G9zvN7AQw==";
        assert!(verify_integrity(data, expected));
        assert!(!verify_integrity(b"world", expected));
    }

    #[test]
    fn verify_integrity_sha1_is_base64() {
        let data = b"hello";
        // sha1 base64 of "hello" = qUqP5cyxm6YcTAhz05Hph5gvu9M=
        assert!(verify_integrity(data, "sha1-qvTGHdzF6KLavt4PO0gs2a6pQ00="));
        assert!(!verify_integrity(
            data,
            "sha1-0000000000000000000000000000000000000000"
        ));
    }

    #[test]
    fn remove_path_missing_is_ok() {
        let dir = std::env::temp_dir().join("netc-test-missing");
        let _ = remove_path(&dir); // ensure
        assert!(remove_path(&dir).is_ok());
    }
}
