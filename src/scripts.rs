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

use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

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

/// A digest of the gated scripts, in gate order, so an execution can be tied to the exact set
/// an approval recorded.
pub fn scripts_fingerprint(scripts: &BTreeMap<String, String>) -> String {
    let mut canonical = String::new();
    for (event, body) in install_events(scripts) {
        canonical.push_str(event);
        canonical.push('\0');
        canonical.push_str(body);
        canonical.push('\0');
    }
    util::digest_hex(&canonical)
}

/// Appends the run to the device's execution log, when there is a log to write to. The record
/// is a witness: a failure to write it is reported and never fails a build that already ran.
fn record(
    context: Option<&crate::config::Context>,
    key: &str,
    event: &str,
    scripts: &BTreeMap<String, String>,
    outcome: &RunOutcome,
) {
    let Some(context) = context else {
        return;
    };
    let execution = crate::audit::Execution {
        at: util::now_secs_i64(),
        key: key.to_string(),
        event: event.to_string(),
        scripts: scripts_fingerprint(scripts),
        ok: outcome.status.success(),
        code: outcome.status.code(),
        // A run that worked says nothing; the lines matter only when it stopped.
        output: if outcome.status.success() {
            Vec::new()
        } else {
            outcome.output.clone()
        },
    };
    if let Err(error) = crate::audit::append(&crate::audit::log_path(context), &execution) {
        eprintln!(
            "{} could not record the run in {}: {error}",
            util::yellow("netc: warn:"),
            crate::audit::LOG_FILE
        );
    }
}

/// Fails the install when an event did not succeed, with the shell's own vocabulary.
fn check_status(
    name: &str,
    version: &str,
    event: &str,
    status: &std::process::ExitStatus,
) -> Result<()> {
    if status.success() {
        return Ok(());
    }
    match status.code() {
        Some(code) => bail!("{name}@{version} {event} failed with exit code {code}"),
        None => bail!("{name}@{version} {event} was terminated"),
    }
}

/// Runs the given events, in the order the caller lists them, from the package's `scripts`
/// map. Returns the events that ran, so a caller can record which ones are done.
pub fn run_install_scripts(
    context: Option<&crate::config::Context>,
    dir: &Path,
    name: &str,
    version: &str,
    scripts: &BTreeMap<String, String>,
    events: &[(&'static str, &str)],
    extra_bins: &[PathBuf],
) -> Result<Vec<&'static str>> {
    let key = format!("{name}@{version}");
    let mut ran = Vec::new();
    for (event, script) in events {
        let outcome = run_event(dir, name, version, event, script, extra_bins)?;
        record(context, &key, event, scripts, &outcome);
        check_status(name, version, event, &outcome.status)?;
        ran.push(*event);
    }
    Ok(ran)
}

/// Runs one project-level event from `netc.json`, if it is defined and non-empty.
pub fn run_project_scripts(
    context: Option<&crate::config::Context>,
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
    let outcome = run_event(dir, name, version, event, script, extra_bins)?;
    // A project entry is keyed by its path, which is what a decision names.
    record(
        context,
        &crate::config::project_key(dir),
        event,
        scripts,
        &outcome,
    );
    check_status(name, version, event, &outcome.status)?;
    Ok(true)
}

/// How many lines of a failed run the execution log keeps: enough to say why it stopped.
const OUTPUT_LINES_KEPT: usize = 5;

/// How an event ended, and the last lines it wrote.
struct RunOutcome {
    status: std::process::ExitStatus,
    output: Vec<String>,
}

/// Copies one of the child's streams to ours as it arrives, and keeps the last few lines. Echoing
/// while the run goes keeps a long build's progress visible, and the tail is what a failure needs
/// recorded.
fn pump<R: std::io::Read + Send + 'static>(
    stream: R,
    to_stdout: bool,
    tail: Arc<Mutex<VecDeque<String>>>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    if to_stdout {
                        let mut out = std::io::stdout();
                        let _ = out.write_all(line.as_bytes());
                        let _ = out.flush();
                    } else {
                        let mut err = std::io::stderr();
                        let _ = err.write_all(line.as_bytes());
                        let _ = err.flush();
                    }
                    let kept = line.trim_end_matches(['\r', '\n']).to_string();
                    if kept.trim().is_empty() {
                        continue;
                    }
                    if let Ok(mut tail) = tail.lock() {
                        if tail.len() == OUTPUT_LINES_KEPT {
                            tail.pop_front();
                        }
                        tail.push_back(kept);
                    }
                }
                Err(_) => break,
            }
        }
    })
}

fn run_event(
    dir: &Path,
    name: &str,
    version: &str,
    event: &str,
    script: &str,
    extra_bins: &[PathBuf],
) -> Result<RunOutcome> {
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
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .with_context(|| format!("running {event} for {name}@{version}"))?;
    let tail = Arc::new(Mutex::new(VecDeque::new()));
    let mut pumps = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        pumps.push(pump(stdout, true, Arc::clone(&tail)));
    }
    if let Some(stderr) = child.stderr.take() {
        pumps.push(pump(stderr, false, Arc::clone(&tail)));
    }
    let status = child
        .wait()
        .with_context(|| format!("waiting for {event} of {name}@{version}"))?;
    for reader in pumps {
        let _ = reader.join();
    }
    let output = tail
        .lock()
        .map(|tail| tail.iter().cloned().collect())
        .unwrap_or_default();
    Ok(RunOutcome { status, output })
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
        let events = install_events(&scripts);
        let ran = run_install_scripts(None, &dir, "demo", "1.0.0", &scripts, &events, &[]).unwrap();
        assert_eq!(ran, vec!["postinstall"]);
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
        let events = install_events(&scripts);
        run_install_scripts(None, &dir, "demo", "1.0.0", &scripts, &events, &[]).unwrap();
        let out = fs::read_to_string(dir.join("env.txt")).unwrap();
        assert_eq!(out.trim(), "postinstall demo@1.0.0");
        let _ = util::remove_path(&dir);
    }

    #[test]
    fn failing_script_names_the_package_and_event() {
        let dir = temp_dir("fail");
        let scripts = script("install", "exit 3");
        let events = install_events(&scripts);
        let error =
            run_install_scripts(None, &dir, "broken", "2.0.0", &scripts, &events, &[]).unwrap_err();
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
        assert!(
            !run_project_scripts(None, &dir, "app", "0.1.0", &scripts, "postinstall", &[]).unwrap()
        );
        assert!(
            !run_project_scripts(None, &dir, "app", "0.1.0", &scripts, "preinstall", &[]).unwrap()
        );
        let _ = util::remove_path(&dir);
    }
}
