//! Bin shims.
//!
//! A package's `bin` entry becomes a tiny launcher in `node_modules/.bin` (for a
//! project) or in the store's `bin` directory (for a global tool). The launcher runs
//! `node` on the real script inside the store, so nothing has to be copied.
//!
//! The script path given to [`write_shim`] may be relative (same volume as the store)
//! or absolute (the project sits on another drive, where no relative path exists).

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::util;

pub fn write_shim(bin_dir: &Path, bin_name: &str, script: &Path) -> Result<Vec<PathBuf>> {
    fs::create_dir_all(bin_dir).with_context(|| format!("creating {}", bin_dir.display()))?;

    let absolute = script.is_absolute();
    let posix_path = script.to_string_lossy().replace('\\', "/");
    let windows_path = script.to_string_lossy().replace('/', "\\");

    let mut created = Vec::new();

    let shell = if absolute {
        format!("#!/bin/sh\nexec node \"{posix_path}\" \"$@\"\n")
    } else {
        format!(
            "#!/bin/sh\nbasedir=$(cd \"$(dirname \"$0\")\" && pwd)\nexec node \"$basedir/{posix_path}\" \"$@\"\n"
        )
    };
    let shell_path = bin_dir.join(bin_name);
    util::write_text(&shell_path, &shell)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&shell_path, fs::Permissions::from_mode(0o755));
    }
    created.push(shell_path);

    #[cfg(windows)]
    {
        let body = if absolute {
            format!("node \"{windows_path}\" %*")
        } else {
            format!("node \"%basedir%{windows_path}\" %*")
        };
        let cmd = format!("@ECHO off\r\nSETLOCAL\r\nSET \"basedir=%~dp0\"\r\n{body}\r\n");
        let cmd_path = bin_dir.join(format!("{bin_name}.cmd"));
        util::write_text(&cmd_path, &cmd)?;
        created.push(cmd_path);

        let ps1_body = if absolute {
            format!("& node \"{windows_path}\" @args")
        } else {
            format!("& node \"$basedir\\{windows_path}\" @args")
        };
        let ps1 = format!(
            "$basedir = Split-Path -Parent $MyInvocation.MyCommand.Path\r\n{ps1_body}\r\n"
        );
        let ps1_path = bin_dir.join(format!("{bin_name}.ps1"));
        util::write_text(&ps1_path, &ps1)?;
        created.push(ps1_path);
    }

    Ok(created)
}

pub fn remove_shim(bin_dir: &Path, bin_name: &str) {
    for suffix in ["", ".cmd", ".ps1"] {
        let _ = util::remove_path(&bin_dir.join(format!("{bin_name}{suffix}")));
    }
}
