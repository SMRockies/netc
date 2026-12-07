//! Lifecycle scripts.
//!
//! Packages that ship native code expect `preinstall`, `install` and `postinstall` to
//! run. netc runs them only for a `name@version` that `approved.json` approves (see
//! `config::scripts_approved`); an unapproved package is extracted and linked without
//! running any of its code, and a `pending` entry is filed for `netc approve-builds`.
//!
//! The events run **once per package version**, inside the package's directory in the
//! shared store, so a compiled result is shared by every project like the rest of the
//! store. The child process gets npm's environment (`npm_lifecycle_event`,
//! `npm_package_name`/`_version`, `INIT_CWD`) and a `PATH` that starts with the
//! package's `node_modules/.bin`, which is where its dependencies' bins are linked.
//!
//! The store records whether the scripts ran (`scripts_run` in the entry metadata), so
//! an entry whose scripts were skipped is completed later instead of downloaded again.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context as _, Result};
use serde::Deserialize;

use crate::util;

/// The events npm runs, in order, for an installed package.
pub const INSTALL_EVENTS: [&str; 3] = ["preinstall", "install", "postinstall"];

const USER_AGENT: &str = concat!("netc/", env!("CARGO_PKG_VERSION"));

#[derive(Deserialize)]
struct PackageJson {
    #[serde(default)]
    scripts: BTreeMap<String, String>,
}

/// Reads the `scripts` map from an extracted package's `package.json`.
pub fn package_scripts(dir: &Path) -> Result<BTreeMap<String, String>> {
    match util::read_json_opt::<PackageJson>(&dir.join("package.json"))? {
        Some(package) => Ok(package.scripts),
        None => Ok(BTreeMap::new()),
    }
}

/// The package's non-empty install events, in npm's order.
/// The gated lifecycle scripts keyed by event, as an approval records them: trimmed, empty
/// bodies dropped, and only the events the gate considers.
pub fn gated_map(scripts: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    install_events(scripts)
        .into_iter()
        .map(|(event, body)| (event.to_string(), body.to_string()))
        .collect()
}

pub fn install_events(scripts: &BTreeMap<String, String>) -> Vec<(&'static str, &str)> {
    INSTALL_EVENTS
        .iter()
        .filter_map(|event| {
            let script = scripts.get(*event)?.trim();
            (!script.is_empty()).then_some((*event, script))
        })
        .collect()
}

/// Runs `preinstall`, `install` and `postinstall` from a package's `scripts` map.
/// Returns how many events actually ran.
pub fn run_install_scripts(
    dir: &Path,
    name: &str,
    version: &str,
    scripts: &BTreeMap<String, String>,
    extra_bins: &[PathBuf],
) -> Result<usize> {
    let mut ran = 0;
    for (event, script) in install_events(scripts) {
        run_event(dir, name, version, event, script, extra_bins)?;
        ran += 1;
    }
    Ok(ran)
}

/// Runs one project-level event from `netc.json`, if it is defined and non-empty.
pub fn run_project_scripts(
    dir: &Path,
    name: &str,
    version: &str,
    scripts: &BTreeMap<String, String>,
    event: &str,
    extra_bins: &[PathBuf],
) -> Result<bool> {
    let Some(script) = scripts
        .get(event)
        .map(|script| script.trim())
        .filter(|script| !script.is_empty())
    else {
        return Ok(false);
    };
    run_event(dir, name, version, event, script, extra_bins)?;
    Ok(true)
}

fn run_event(
    dir: &Path,
    name: &str,
    version: &str,
    event: &str,
    script: &str,
    extra_bins: &[PathBuf],
) -> Result<()> {
    let mut path_entries = vec![dir.join("node_modules").join(".bin")];
    for bin in extra_bins {
        if !path_entries.contains(bin) {
            path_entries.push(bin.clone());
        }
    }
    let init_cwd = std::env::current_dir().unwrap_or_else(|_| dir.to_path_buf());

    println!("{} {name}@{version} {event}", util::dim(">"));
    let mut command = shell_command(script);
    command
        .current_dir(dir)
        .env("npm_lifecycle_event", event)
        .env("npm_lifecycle_script", script)
        .env("npm_package_name", name)
        .env("npm_package_version", version)
        .env("npm_package_json", dir.join("package.json"))
        .env("npm_config_user_agent", USER_AGENT)
        .env("INIT_CWD", &init_cwd)
        .env("PATH", util::prepend_path(&path_entries));
    let status = command
        .status()
        .with_context(|| format!("running {event} for {name}@{version}"))?;
    if status.success() {
        return Ok(());
    }
    match status.code() {
        Some(code) => bail!("{name}@{version} {event} failed with exit code {code}"),
        None => bail!("{name}@{version} {event} was terminated"),
    }
}

/// The shell npm uses: `cmd /S /C` on Windows, `sh -c` elsewhere.
pub fn shell_command(line: &str) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut command = Command::new("cmd");
        command.args(["/S", "/C"]);
        // `raw_arg` keeps our quoting intact; `arg` would re-quote the line and break
        // scripts that contain quoted paths.
        command.raw_arg(format!("\"{line}\""));
        command
    }
    #[cfg(not(windows))]
    {
        let mut command = Command::new("sh");
        command.arg("-c").arg(line);
        command
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("netc-scripts-{}-{tag}", std::process::id()));
        let _ = util::remove_path(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn script(name: &str, body: &str) -> BTreeMap<String, String> {
        BTreeMap::from([(name.to_string(), body.to_string())])
    }

    #[test]
    fn install_events_follow_npm_order_and_skip_blanks() {
        let scripts = BTreeMap::from([
            ("postinstall".to_string(), "c".to_string()),
            ("preinstall".to_string(), "a".to_string()),
            ("install".to_string(), "   ".to_string()),
            ("test".to_string(), "ignored".to_string()),
        ]);
        assert_eq!(
            install_events(&scripts),
            vec![("preinstall", "a"), ("postinstall", "c")]
        );
    }

    #[test]
    fn package_without_scripts_has_no_events() {
        assert!(install_events(&BTreeMap::new()).is_empty());
    }

    #[test]
    fn package_scripts_reads_package_json() {
        let dir = temp_dir("pkgjson");
        fs::write(
            dir.join("package.json"),
            r#"{"name":"x","scripts":{"postinstall":"node build.js"}}"#,
        )
        .unwrap();
        let scripts = package_scripts(&dir).unwrap();
        assert_eq!(
            scripts.get("postinstall").map(String::as_str),
            Some("node build.js")
        );
        let _ = util::remove_path(&dir);

        let empty = temp_dir("pkgjson-empty");
        assert!(package_scripts(&empty).unwrap().is_empty());
        let _ = util::remove_path(&empty);
    }

    #[test]
    fn runs_script_inside_package_dir() {
        let dir = temp_dir("run");
        let scripts = script("postinstall", "echo ok > out.txt");
        let ran = run_install_scripts(&dir, "demo", "1.0.0", &scripts, &[]).unwrap();
        assert_eq!(ran, 1);
        let out = fs::read_to_string(dir.join("out.txt")).unwrap();
        assert_eq!(out.trim(), "ok");
        let _ = util::remove_path(&dir);
    }

    #[test]
    fn scripts_see_the_npm_environment() {
        let dir = temp_dir("env");
        let body = if cfg!(windows) {
            "echo %npm_lifecycle_event% %npm_package_name%@%npm_package_version% > env.txt"
        } else {
            "echo \"$npm_lifecycle_event $npm_package_name@$npm_package_version\" > env.txt"
        };
        let scripts = script("postinstall", body);
        run_install_scripts(&dir, "demo", "1.0.0", &scripts, &[]).unwrap();
        let out = fs::read_to_string(dir.join("env.txt")).unwrap();
        assert_eq!(out.trim(), "postinstall demo@1.0.0");
        let _ = util::remove_path(&dir);
    }

    #[test]
    fn failing_script_names_the_package_and_event() {
        let dir = temp_dir("fail");
        let scripts = script("install", "exit 3");
        let error = run_install_scripts(&dir, "broken", "2.0.0", &scripts, &[]).unwrap_err();
        let text = error.to_string();
        assert!(text.contains("broken@2.0.0"), "{text}");
        assert!(text.contains("install"), "{text}");
        assert!(text.contains('3'), "{text}");
        let _ = util::remove_path(&dir);
    }

    #[test]
    fn project_scripts_skip_missing_and_blank_events() {
        let dir = temp_dir("project");
        let scripts = BTreeMap::from([("postinstall".to_string(), "  ".to_string())]);
        assert!(!run_project_scripts(&dir, "app", "0.1.0", &scripts, "postinstall", &[]).unwrap());
        assert!(!run_project_scripts(&dir, "app", "0.1.0", &scripts, "preinstall", &[]).unwrap());
        let _ = util::remove_path(&dir);
    }
}
