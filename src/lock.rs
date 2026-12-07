//! A cross-process lock for writing one store entry.
//!
//! Two netc processes must never build the same package into one directory at the
//! same time. The lock is an OS advisory lock on a file per entry (`flock` on Unix,
//! `LockFileEx` on Windows): the kernel releases it when the process exits, so a
//! crashed or killed process cannot leave a stale lock behind, and a long download or
//! native build keeps its lock for as long as it runs.
//!
//! The lock file is never deleted. Removing it would let a waiting process lock the
//! old inode while a third process creates and locks a new file of the same name.
//! No lock is held while another entry's lock is acquired, so dependency cycles
//! cannot deadlock two processes.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use fs4::FileExt;

use crate::util;

const POLL_INTERVAL: Duration = Duration::from_millis(50);
const ANNOUNCE_AFTER: Duration = Duration::from_secs(1);

pub struct FileLock {
    // Held for its `Drop`, not for reading: closing the handle releases the lock.
    _file: File,
}

impl FileLock {
    /// Blocks until this process holds the lock at `path`. `label` names what is being
    /// waited for in the message shown when another process holds it.
    pub fn acquire(path: &Path, label: &str) -> Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .with_context(|| format!("opening lock {}", path.display()))?;

        let started = Instant::now();
        let mut announced = false;
        loop {
            match file.try_lock_exclusive() {
                Ok(()) => return Ok(Self { _file: file }),
                Err(error) if contended(&error) => {
                    if !announced && started.elapsed() >= ANNOUNCE_AFTER {
                        eprintln!(
                            "{} waiting for another netc process to finish {label}",
                            util::yellow("netc:")
                        );
                        announced = true;
                    }
                    std::thread::sleep(POLL_INTERVAL);
                }
                Err(error) => {
                    return Err(error).with_context(|| format!("locking {}", path.display()));
                }
            }
        }
    }
}

/// Whether a failed lock attempt means "someone else holds it" rather than a real
/// error. Unix reports `EWOULDBLOCK`; Windows reports `ERROR_LOCK_VIOLATION`.
fn contended(error: &io::Error) -> bool {
    #[cfg(windows)]
    {
        error.raw_os_error() == Some(33)
    }
    #[cfg(not(windows))]
    {
        error.kind() == io::ErrorKind::WouldBlock
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("netc-lock-{}-{tag}", std::process::id()));
        let _ = util::remove_path(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn acquire_releases_on_drop_and_keeps_the_lock_file() {
        let dir = temp_dir("release");
        let path = dir.join("nested").join("pkg@1.0.0.lock");
        drop(FileLock::acquire(&path, "pkg@1.0.0").unwrap());
        // The file stays behind on purpose: deleting it would let two processes lock
        // different inodes under the same name.
        assert!(path.is_file());

        drop(FileLock::acquire(&path, "pkg@1.0.0").unwrap());
        let _ = util::remove_path(&dir);
    }

    #[test]
    fn a_second_holder_waits_for_the_first() {
        let dir = temp_dir("exclusion");
        let path = dir.join("pkg@1.0.0.lock");
        let lock = FileLock::acquire(&path, "pkg@1.0.0").unwrap();

        let acquired = Arc::new(AtomicBool::new(false));
        let flag = acquired.clone();
        let other_path = path.clone();
        let waiter = std::thread::spawn(move || {
            let _lock = FileLock::acquire(&other_path, "pkg@1.0.0").unwrap();
            flag.store(true, Ordering::SeqCst);
        });

        std::thread::sleep(Duration::from_millis(200));
        assert!(
            !acquired.load(Ordering::SeqCst),
            "the second lock was acquired while the first was held"
        );

        drop(lock);
        waiter.join().unwrap();
        assert!(acquired.load(Ordering::SeqCst));
        let _ = util::remove_path(&dir);
    }
}
