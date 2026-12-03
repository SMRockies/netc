//! A cross-process lock for writing one store entry.
//!
//! Two netc processes must never extract the same package into one directory, or run
//! its install scripts at the same time. The lock is a file created with
//! `create_new` (atomic on every platform we support): whoever creates it owns the
//! entry and removes it on drop, everyone else waits. No lock is ever held while
//! another entry's lock is acquired, so a dependency cycle cannot deadlock two
//! processes.
//!
//! The owner refreshes the lock file's timestamp from a background thread for as long
//! as it holds the lock, so a slow download or a long native build never looks
//! abandoned. Only a lock that has not been refreshed for [`STALE_AFTER`] — a crashed
//! (or suspended) process — is reclaimed.

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result};

use crate::util;

/// How long a lock may go without a heartbeat before it is assumed abandoned.
const STALE_AFTER: Duration = Duration::from_secs(60);
const REFRESH_INTERVAL: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_millis(100);
const ANNOUNCE_AFTER: Duration = Duration::from_secs(1);

#[derive(Clone, Copy)]
struct Timing {
    stale_after: Duration,
    refresh: Duration,
    announce: Duration,
}

const DEFAULT_TIMING: Timing = Timing {
    stale_after: STALE_AFTER,
    refresh: REFRESH_INTERVAL,
    announce: ANNOUNCE_AFTER,
};

pub struct FileLock {
    path: PathBuf,
    file: Option<File>,
    stop: Option<mpsc::Sender<()>>,
    heartbeat: Option<JoinHandle<()>>,
}

impl FileLock {
    /// Blocks until this process holds the lock at `path`. `label` names what is being
    /// waited for in the message shown when another process holds it.
    pub fn acquire(path: &Path, label: &str) -> Result<Self> {
        Self::acquire_with(path, label, DEFAULT_TIMING)
    }

    fn acquire_with(path: &Path, label: &str, timing: Timing) -> Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        let started = SystemTime::now();
        let mut announced = false;

        loop {
            match OpenOptions::new().write(true).create_new(true).open(path) {
                Ok(mut file) => {
                    // Diagnostic only: anyone inspecting the file can see the owner.
                    let owner = format!(
                        "pid {} since {}\n",
                        std::process::id(),
                        util::now_secs_string()
                    );
                    let _ = file.write_all(owner.as_bytes());
                    let refresher = match file.try_clone() {
                        Ok(refresher) => refresher,
                        Err(error) => {
                            let _ = fs::remove_file(path);
                            return Err(error)
                                .with_context(|| format!("cloning lock {}", path.display()));
                        }
                    };
                    return Ok(Self::start(path, file, refresher, owner, timing));
                }
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                    if is_stale(path, timing.stale_after) {
                        let _ = fs::remove_file(path);
                        continue;
                    }
                    if !announced && started.elapsed().unwrap_or_default() >= timing.announce {
                        eprintln!(
                            "{} waiting for another netc process to finish {label}",
                            util::yellow("netc:")
                        );
                        announced = true;
                    }
                    thread::sleep(POLL_INTERVAL);
                }
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("creating lock {}", path.display()));
                }
            }
        }
    }

    fn start(path: &Path, file: File, mut refresher: File, owner: String, timing: Timing) -> Self {
        let (stop, stopped) = mpsc::channel::<()>();
        let heartbeat = thread::spawn(move || {
            // A dropped sender makes `recv_timeout` return immediately, so releasing
            // the lock never waits for the next refresh tick.
            while let Err(RecvTimeoutError::Timeout) = stopped.recv_timeout(timing.refresh) {
                if refresh(&mut refresher, &owner).is_err() {
                    break;
                }
            }
        });
        Self {
            path: path.to_path_buf(),
            file: Some(file),
            stop: Some(stop),
            heartbeat: Some(heartbeat),
        }
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(heartbeat) = self.heartbeat.take() {
            let _ = heartbeat.join();
        }
        // Windows will not delete a file that still has an open handle.
        drop(self.file.take());
        let _ = fs::remove_file(&self.path);
    }
}

/// Rewrites the lock file's owner line, which updates its timestamp. The explicit
/// `sync_all` makes that timestamp visible to other processes on Windows, where file
/// times are otherwise only guaranteed to be flushed when the handle closes.
fn refresh(file: &mut File, owner: &str) -> std::io::Result<()> {
    use std::io::{Seek, SeekFrom};
    file.seek(SeekFrom::Start(0))?;
    file.write_all(owner.as_bytes())?;
    file.set_len(owner.len() as u64)?;
    file.sync_all()
}

fn is_stale(path: &Path, threshold: Duration) -> bool {
    fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .map(|modified| modified.elapsed().unwrap_or_default() >= threshold)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("netc-lock-{}-{tag}", std::process::id()));
        let _ = util::remove_path(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn timing(stale_after: Duration, refresh: Duration) -> Timing {
        Timing {
            stale_after,
            refresh,
            announce: Duration::from_secs(1),
        }
    }

    #[test]
    fn acquire_records_owner_and_drop_releases() {
        let dir = temp_dir("release");
        let path = dir.join("nested").join("pkg@1.0.0.lock");
        let lock = FileLock::acquire(&path, "pkg@1.0.0").unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains(&std::process::id().to_string()), "{text}");
        drop(lock);
        assert!(!path.exists());

        // Released locks can be taken again.
        drop(FileLock::acquire(&path, "pkg@1.0.0").unwrap());
        let _ = util::remove_path(&dir);
    }

    #[test]
    fn heartbeat_keeps_a_held_lock_fresh() {
        let dir = temp_dir("heartbeat");
        let path = dir.join("pkg@1.0.0.lock");
        let timing = timing(Duration::from_millis(200), Duration::from_millis(20));
        let lock = FileLock::acquire_with(&path, "pkg@1.0.0", timing).unwrap();
        let created = fs::metadata(&path).unwrap().modified().unwrap();

        // Well past the stale threshold: without the heartbeat this would look
        // abandoned and a second process would steal it.
        thread::sleep(Duration::from_millis(400));
        let refreshed = fs::metadata(&path).unwrap().modified().unwrap();
        assert!(refreshed > created, "heartbeat did not refresh the lock");
        assert!(
            !is_stale(&path, timing.stale_after),
            "a held lock was considered stale"
        );

        drop(lock);
        assert!(!path.exists());
        let _ = util::remove_path(&dir);
    }

    #[test]
    fn abandoned_lock_is_reclaimed() {
        let dir = temp_dir("abandoned");
        let path = dir.join("pkg@1.0.0.lock");
        fs::write(&path, b"pid 0\n").unwrap();
        let timing = timing(Duration::from_millis(50), Duration::from_secs(1));
        thread::sleep(Duration::from_millis(80));
        drop(FileLock::acquire_with(&path, "pkg@1.0.0", timing).unwrap());
        assert!(!path.exists());
        let _ = util::remove_path(&dir);
    }

    #[test]
    fn stale_detection_uses_the_age_of_the_file() {
        let dir = temp_dir("stale");
        let path = dir.join("pkg@1.0.0.lock");
        assert!(!is_stale(&path, STALE_AFTER));
        fs::write(&path, b"pid 1").unwrap();
        assert!(!is_stale(&path, STALE_AFTER));
        assert!(is_stale(&path, Duration::ZERO));
        let _ = util::remove_path(&dir);
    }
}
