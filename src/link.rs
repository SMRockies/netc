//! Linking a project to the shared store.
//!
//! On Windows the first choice is a junction (`mklink /J`), because it needs no
//! administrator rights and, unlike a hardlink, it works across volumes — that is
//! what makes a project on `D:` or a USB stick able to use packages stored on `C:`.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};

use crate::util;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkMode {
    Junction,
    Symlink,
    Copy,
}

impl LinkMode {
    pub fn as_str(self) -> &'static str {
        match self {
            LinkMode::Junction => "junction",
            LinkMode::Symlink => "symlink",
            LinkMode::Copy => "copy",
        }
    }
}

/// Points `link_path` at `target`, replacing anything already there.
pub fn create_dir_link(link_path: &Path, target: &Path, copy: bool) -> Result<LinkMode> {
    if let Some(parent) = link_path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    util::remove_path(link_path)?;

    let target = fs::canonicalize(target)
        .with_context(|| format!("resolving {}", target.display()))?;

    if copy {
        util::copy_dir(&target, link_path)?;
        return Ok(LinkMode::Copy);
    }

    if let Some(mode) = try_link(&target, link_path) {
        return Ok(mode);
    }

    util::copy_dir(&target, link_path)?;
    Ok(LinkMode::Copy)
}

#[cfg(windows)]
fn try_link(target: &Path, link_path: &Path) -> Option<LinkMode> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let status = Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(link_path)
        .arg(target)
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok();

    if status.map(|status| status.success()).unwrap_or(false) && link_path.exists() {
        return Some(LinkMode::Junction);
    }

    // Fallback: a real directory symlink (only works with developer mode or elevation).
    if std::os::windows::fs::symlink_dir(target, link_path).is_ok() {
        return Some(LinkMode::Symlink);
    }

    None
}

#[cfg(unix)]
fn try_link(target: &Path, link_path: &Path) -> Option<LinkMode> {
    std::os::unix::fs::symlink(target, link_path)
        .ok()
        .map(|_| LinkMode::Symlink)
}
