//! What actually ran.
//!
//! The approvals file says what may run, and the store says what a package's copy looks like.
//! Neither answers "did this build execute on this machine", which is the question during an
//! incident — so every lifecycle event that netc runs appends one line here. Appending only:
//! a line is never rewritten or removed, so the log is a witness rather than a setting.

use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};

/// The execution log, inside the netc home.
pub const LOG_FILE: &str = "executions.log";

/// One lifecycle event that ran: how it is identified, what it came from, and how it ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Execution {
    /// When the event finished, in epoch seconds (UTC).
    pub at: i64,
    /// `name@version` for a package, the canonical project path for a project entry.
    pub key: String,
    /// The event itself: `preinstall`, `install`, `postinstall`.
    pub event: String,
    /// A digest of the gated scripts the run used, so a line can be tied to a decision.
    pub scripts: String,
    pub ok: bool,
    /// The shell's exit code, when it exited rather than being terminated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<i32>,
    /// The last lines a failed run wrote, so the log can say why it stopped.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output: Vec<String>,
}

/// How many runs `approve-builds log --prune` keeps: the newest ones.
pub const RUNS_KEPT: usize = 200;

/// The log a context writes to.
pub fn log_path(context: &crate::config::Context) -> PathBuf {
    context.home.join(LOG_FILE)
}

/// Appends one line. Appending is the whole protocol: concurrent installs cannot lose each
/// other's records, and a reader never sees a half-written file.
pub fn append(path: &Path, execution: &Execution) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    let mut line = serde_json::to_string(execution)?;
    line.push('\n');
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    file.write_all(line.as_bytes())
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

/// Keeps only the newest `keep` lines and returns how many were dropped. The file is replaced
/// through a temporary copy, so a reader never sees a half-written log.
pub fn prune(path: &Path, keep: usize) -> Result<usize> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
    };
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let dropped = lines.len().saturating_sub(keep);
    if dropped == 0 {
        return Ok(0);
    }
    let mut kept = String::new();
    for line in &lines[dropped..] {
        kept.push_str(line);
        kept.push('\n');
    }
    let temporary = path.with_extension("log.tmp");
    fs::write(&temporary, kept).with_context(|| format!("writing {}", temporary.display()))?;
    fs::rename(&temporary, path).with_context(|| format!("replacing {}", path.display()))?;
    Ok(dropped)
}

/// Everything the log holds, oldest first, and how many lines could not be read.
pub struct Log {
    pub entries: Vec<Execution>,
    pub unreadable: usize,
}

/// Reads the log. A missing file is an empty log; a line that does not parse is counted and
/// skipped rather than failing the whole read, so one damaged line cannot hide the rest.
pub fn read(path: &Path) -> Result<Log> {
    let mut entries = Vec::new();
    let mut unreadable = 0;
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Log {
                entries,
                unreadable,
            })
        }
        Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
    };
    for line in BufReader::new(file).lines() {
        let Ok(line) = line else {
            unreadable += 1;
            continue;
        };
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Execution>(&line) {
            Ok(execution) => entries.push(execution),
            Err(_) => unreadable += 1,
        }
    }
    Ok(Log {
        entries,
        unreadable,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("netc-audit-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn execution(key: &str, ok: bool) -> Execution {
        Execution {
            at: 1_700_000_000,
            key: key.to_string(),
            event: "install".to_string(),
            scripts: "a".repeat(64),
            ok,
            code: Some(if ok { 0 } else { 1 }),
            output: Vec::new(),
        }
    }

    #[test]
    fn appends_keep_every_record_in_order() {
        let dir = temp_dir("append");
        let path = dir.join(LOG_FILE);
        append(&path, &execution("demo@1.0.0", true)).unwrap();
        append(&path, &execution("demo@1.0.1", false)).unwrap();

        let log = read(&path).unwrap();
        assert_eq!(log.entries.len(), 2);
        assert_eq!(log.unreadable, 0);
        assert_eq!(log.entries[0].key, "demo@1.0.0");
        assert!(log.entries[0].ok);
        assert_eq!(log.entries[1].code, Some(1));
        assert!(!log.entries[1].ok);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_file_is_an_empty_log_and_a_bad_line_is_counted() {
        let dir = temp_dir("bad-line");
        let path = dir.join(LOG_FILE);
        assert!(read(&path).unwrap().entries.is_empty());

        append(&path, &execution("demo@1.0.0", true)).unwrap();
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(b"{not json\n").unwrap();
        drop(file);

        let log = read(&path).unwrap();
        assert_eq!(log.entries.len(), 1);
        assert_eq!(log.unreadable, 1);
        let _ = fs::remove_dir_all(&dir);
    }
}
