//! npm's `os`, `cpu` and `libc` constraints, checked against this machine.
//!
//! Packages use them to say where they can run: esbuild publishes one binary package
//! per platform, `fsevents` is macOS-only, sharp ships per-architecture prebuilds.
//! Installing a mismatch is wasted download and disk, and its install scripts may even
//! fail, so dependencies that cannot run here are skipped.

use crate::registry::VersionMeta;

/// The subset of a package manifest that says where it can run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Constraints {
    pub os: Vec<String>,
    pub cpu: Vec<String>,
    pub libc: Vec<String>,
}

impl From<&VersionMeta> for Constraints {
    fn from(meta: &VersionMeta) -> Self {
        Self {
            os: meta.os.clone(),
            cpu: meta.cpu.clone(),
            libc: meta.libc.clone(),
        }
    }
}

/// The names npm compares against `process.platform`, `process.arch` and the C library.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target<'a> {
    pub os: &'a str,
    pub cpu: &'a str,
    /// `None` when the C library is unknown (every non-Linux platform).
    pub libc: Option<&'a str>,
}

impl Constraints {
    /// Whether a package with these constraints can run on `target`.
    pub fn accepts(&self, target: &Target) -> bool {
        accepts_list(&self.os, Some(target.os))
            && accepts_list(&self.cpu, Some(target.cpu))
            && accepts_list(&self.libc, target.libc)
    }

    /// The first unmet constraint, described for a warning.
    pub fn mismatch(&self, target: &Target) -> Option<String> {
        if !accepts_list(&self.os, Some(target.os)) {
            Some(format!("os {}", self.os.join(", ")))
        } else if !accepts_list(&self.cpu, Some(target.cpu)) {
            Some(format!("cpu {}", self.cpu.join(", ")))
        } else if !accepts_list(&self.libc, target.libc) {
            Some(format!("libc {}", self.libc.join(", ")))
        } else {
            None
        }
    }
}

/// The platform this process is running on.
pub fn current_target() -> Target<'static> {
    Target {
        os: npm_os(std::env::consts::OS),
        cpu: npm_cpu(std::env::consts::ARCH),
        libc: current_libc(),
    }
}

/// npm's rule: a `!value` entry always excludes, otherwise at least one positive entry
/// must match (a list of only exclusions accepts anything they do not exclude). When
/// the value is unknown, the list is not filtered on.
fn accepts_list(values: &[String], value: Option<&str>) -> bool {
    if values.is_empty() {
        return true;
    }
    let Some(value) = value else {
        return true;
    };
    if values
        .iter()
        .any(|entry| entry.strip_prefix('!') == Some(value))
    {
        return false;
    }
    let positives = values.iter().filter(|entry| !entry.starts_with('!'));
    let mut has_positive = false;
    for entry in positives {
        has_positive = true;
        if entry == value {
            return true;
        }
    }
    !has_positive
}

/// `process.platform` name for the operating system Rust reports.
fn npm_os(os: &str) -> &str {
    match os {
        "windows" => "win32",
        "macos" => "darwin",
        other => other,
    }
}

/// `process.arch` name for the architecture Rust reports.
fn npm_cpu(arch: &str) -> &str {
    match arch {
        "x86_64" => "x64",
        "x86" => "ia32",
        "aarch64" => "arm64",
        "powerpc64" => "ppc64",
        other => other,
    }
}

/// The C library packages care about. Only Linux distinguishes them.
fn current_libc() -> Option<&'static str> {
    if let Ok(value) = std::env::var("NETC_LIBC") {
        return match value.trim().to_ascii_lowercase().as_str() {
            "musl" => Some("musl"),
            "glibc" => Some("glibc"),
            _ => None,
        };
    }

    #[cfg(target_os = "linux")]
    {
        // A musl system has the musl dynamic loader; glibc systems do not.
        for dir in ["/lib", "/usr/lib"] {
            if let Ok(entries) = std::fs::read_dir(dir) {
                let musl = entries
                    .flatten()
                    .any(|entry| entry.file_name().to_string_lossy().starts_with("ld-musl-"));
                if musl {
                    return Some("musl");
                }
            }
        }
        Some("glibc")
    }

    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn constraints(os: &[&str], cpu: &[&str], libc: &[&str]) -> Constraints {
        Constraints {
            os: os.iter().map(|value| value.to_string()).collect(),
            cpu: cpu.iter().map(|value| value.to_string()).collect(),
            libc: libc.iter().map(|value| value.to_string()).collect(),
        }
    }

    fn target<'a>(os: &'a str, cpu: &'a str, libc: Option<&'a str>) -> Target<'a> {
        Target { os, cpu, libc }
    }

    #[test]
    fn empty_constraints_accept_everything() {
        let constraints = constraints(&[], &[], &[]);
        assert!(constraints.accepts(&target("win32", "x64", None)));
        assert_eq!(
            constraints.mismatch(&target("linux", "arm64", Some("musl"))),
            None
        );
    }

    #[test]
    fn os_must_match() {
        let darwin = constraints(&["darwin"], &[], &[]);
        assert!(darwin.accepts(&target("darwin", "arm64", None)));
        assert!(!darwin.accepts(&target("win32", "x64", None)));
        assert_eq!(
            darwin.mismatch(&target("win32", "x64", None)).as_deref(),
            Some("os darwin")
        );
    }

    #[test]
    fn excluded_os_is_rejected() {
        let not_windows = constraints(&["!win32"], &[], &[]);
        assert!(!not_windows.accepts(&target("win32", "x64", None)));
        assert!(not_windows.accepts(&target("linux", "x64", Some("glibc"))));
    }

    #[test]
    fn exclusion_wins_over_a_positive_entry() {
        let conflicting = constraints(&["linux", "!linux"], &[], &[]);
        assert!(!conflicting.accepts(&target("linux", "x64", Some("glibc"))));
    }

    #[test]
    fn cpu_must_match() {
        let x64_only = constraints(&[], &["x64"], &[]);
        assert!(x64_only.accepts(&target("win32", "x64", None)));
        assert!(!x64_only.accepts(&target("win32", "arm64", None)));
        assert_eq!(
            x64_only
                .mismatch(&target("win32", "arm64", None))
                .as_deref(),
            Some("cpu x64")
        );
    }

    #[test]
    fn libc_is_compared_when_known() {
        let musl = constraints(&[], &[], &["musl"]);
        assert!(musl.accepts(&target("linux", "x64", Some("musl"))));
        assert!(!musl.accepts(&target("linux", "x64", Some("glibc"))));
        assert_eq!(
            musl.mismatch(&target("linux", "x64", Some("glibc")))
                .as_deref(),
            Some("libc musl")
        );
    }

    #[test]
    fn unknown_libc_is_not_filtered_on() {
        let musl = constraints(&[], &[], &["musl"]);
        assert!(musl.accepts(&target("darwin", "arm64", None)));
        assert_eq!(musl.mismatch(&target("darwin", "arm64", None)), None);
    }

    #[test]
    fn every_constraint_must_match() {
        let esbuild_windows = constraints(&["win32"], &["x64"], &[]);
        assert!(esbuild_windows.accepts(&target("win32", "x64", None)));
        assert!(!esbuild_windows.accepts(&target("linux", "x64", Some("glibc"))));
        assert!(!esbuild_windows.accepts(&target("win32", "arm64", None)));
    }

    #[test]
    fn rust_platform_names_map_to_npm_ones() {
        assert_eq!(npm_os("windows"), "win32");
        assert_eq!(npm_os("macos"), "darwin");
        assert_eq!(npm_os("linux"), "linux");
        assert_eq!(npm_cpu("x86_64"), "x64");
        assert_eq!(npm_cpu("x86"), "ia32");
        assert_eq!(npm_cpu("aarch64"), "arm64");
        assert_eq!(npm_cpu("powerpc64"), "ppc64");
        assert_eq!(npm_cpu("riscv64"), "riscv64");
    }

    #[test]
    fn registry_metadata_feeds_the_constraints() {
        let meta: VersionMeta = serde_json::from_str(
            r#"{"name":"@esbuild/darwin-arm64","version":"0.25.0","os":["darwin"],"cpu":["arm64"]}"#,
        )
        .unwrap();
        let constraints = Constraints::from(&meta);
        assert!(constraints.accepts(&target("darwin", "arm64", None)));
        assert!(!constraints.accepts(&target("win32", "x64", None)));
    }
}
