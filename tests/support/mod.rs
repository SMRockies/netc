//! Shared fixtures for the integration tests: a fake registry on a loopback port, and a
//! runner for the real `netc` binary against a temporary home. Nothing here touches the
//! network or the developer's own store.

#![allow(dead_code)]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// The package the fake registry serves. Its `install` script is what `show` should print;
/// its `postinstall` is the marker the gate tests look for and must never see run.
const PACKAGE_JSON_V1: &str = r#"{"name":"demo","version":"1.0.0","main":"index.js","scripts":{"install":"node build.js","postinstall":"echo SHOULD-NOT-RUN"}}"#;

/// The next release, which adds a `preinstall`: the change an upgrade diff should name.
const PACKAGE_JSON_V2: &str = r#"{"name":"demo","version":"2.0.0","main":"index.js","scripts":{"preinstall":"node check.js","install":"node build.js","postinstall":"echo SHOULD-NOT-RUN"}}"#;

/// A fresh directory per test, under the system temp folder.
pub fn temp_root(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("netc-it-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("creating a temp root");
    root
}

/// A gzipped tarball laid out the way npm publishes one: everything under `package/`.
fn tarball(package_json: &str) -> Vec<u8> {
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut builder = tar::Builder::new(encoder);
    for (path, body) in [
        ("package/package.json", package_json),
        ("package/index.js", "module.exports = 1;\n"),
    ] {
        let mut header = tar::Header::new_gnu();
        header.set_size(body.len() as u64);
        header.set_mode(0o644);
        builder
            .append_data(&mut header, path, body.as_bytes())
            .expect("writing tarball entry");
    }
    let gzip = builder.into_inner().expect("finishing gzip");
    gzip.finish().expect("finishing the tarball")
}

/// The integrity a registry publishes for these bytes, in the SRI form netc verifies.
fn integrity_for(tarball: &[u8]) -> String {
    use base64::Engine as _;
    use sha2::Digest as _;
    let digest = sha2::Sha512::digest(tarball);
    format!(
        "sha512-{}",
        base64::engine::general_purpose::STANDARD.encode(digest)
    )
}

/// A packument listing every served version, with the last one as `latest`.
fn packument(base: &str, versions: &[(String, String)]) -> String {
    let entries: Vec<String> = versions
        .iter()
        .map(|(version, integrity)| {
            format!(
                r#""{version}":{{"name":"demo","version":"{version}","dist":{{"tarball":"{base}/demo/-/demo-{version}.tgz","integrity":"{integrity}"}}}}"#
            )
        })
        .collect();
    let latest = &versions.last().expect("a served version").0;
    format!(
        r#"{{"dist-tags":{{"latest":"{latest}"}},"versions":{{{}}}}}"#,
        entries.join(",")
    )
}

/// One package served by the fake registry.
struct Served {
    version: String,
    tarball: Vec<u8>,
    integrity: String,
}

/// Serves `demo@1.0.0` on a loopback port for the lifetime of the value. `start_with_upgrade`
/// also serves `2.0.0`, which adds a `preinstall`.
pub struct FakeRegistry {
    pub base: String,
    /// The integrity the packument publishes for the newest version.
    pub integrity: String,
    stop: Arc<AtomicBool>,
}

impl FakeRegistry {
    pub fn start() -> Self {
        Self::serve(vec![("1.0.0", PACKAGE_JSON_V1)])
    }

    /// The same package at two versions, for tests about what an upgrade changes.
    pub fn start_with_upgrade() -> Self {
        Self::serve(vec![("1.0.0", PACKAGE_JSON_V1), ("2.0.0", PACKAGE_JSON_V2)])
    }

    /// One package whose install script runs anywhere: `echo` is a builtin of both shells
    /// netc uses, so the scripts can be approved and actually run in a test.
    pub fn start_with_runnable_script() -> Self {
        Self::serve(vec![(
            "1.0.0",
            r#"{"name":"demo","version":"1.0.0","main":"index.js","scripts":{"install":"echo built"}}"#,
        )])
    }

    /// One package with two gated events, so one can be decided and the other not.
    pub fn start_with_two_events() -> Self {
        Self::serve(vec![(
            "1.0.0",
            r#"{"name":"demo","version":"1.0.0","main":"index.js","scripts":{"preinstall":"echo pre > pre.txt","postinstall":"echo post > post.txt"}}"#,
        )])
    }

    /// One package whose approved install script prints noise and then fails, so a test can
    /// check that the log keeps the last lines a failed run wrote. The exit code is 3 so it is
    /// not confused with the 1 of a plain failure.
    pub fn start_with_noisy_failure() -> Self {
        Self::serve(vec![(
            "1.0.0",
            r#"{"name":"demo","version":"1.0.0","main":"index.js","scripts":{"install":"echo noise & echo boom & exit 3"}}"#,
        )])
    }

    /// One package whose approved install script fails, so a run can end badly on purpose.
    pub fn start_with_failing_script() -> Self {
        Self::serve(vec![(
            "1.0.0",
            r#"{"name":"demo","version":"1.0.0","main":"index.js","scripts":{"install":"exit 1"}}"#,
        )])
    }

    fn serve(fixtures: Vec<(&str, &str)>) -> Self {
        let served: Vec<Served> = fixtures
            .into_iter()
            .map(|(version, package_json)| {
                let tarball = tarball(package_json);
                Served {
                    version: version.to_string(),
                    integrity: integrity_for(&tarball),
                    tarball,
                }
            })
            .collect();
        let integrity = served
            .last()
            .map(|entry| entry.integrity.clone())
            .unwrap_or_default();
        let listener = TcpListener::bind("127.0.0.1:0").expect("binding a loopback port");
        let base = format!("http://{}", listener.local_addr().expect("local address"));
        listener
            .set_nonblocking(true)
            .expect("making the listener non-blocking");
        let stop = Arc::new(AtomicBool::new(false));
        let server_base = base.clone();
        let server_stop = Arc::clone(&stop);
        std::thread::spawn(move || {
            while !server_stop.load(Ordering::Relaxed) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let mut reader = BufReader::new(stream.try_clone().expect("cloning the stream"));
                let mut request = String::new();
                let _ = reader.read_line(&mut request);
                // Drain the rest of the request headers. A socket closed with unread bytes
                // left in it is reset instead of closed, and on Windows that reset can kill
                // the response still in flight — the client then sees a truncated body.
                let mut header = String::new();
                while reader.read_line(&mut header).unwrap_or(0) > 0 {
                    let end = header == "\r\n" || header == "\n";
                    header.clear();
                    if end {
                        break;
                    }
                }
                let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                let (body, content_type) = match served
                    .iter()
                    .find(|entry| path.ends_with(&format!("demo-{}.tgz", entry.version)))
                {
                    Some(entry) => (entry.tarball.clone(), "application/octet-stream"),
                    None => {
                        let versions: Vec<(String, String)> = served
                            .iter()
                            .map(|entry| (entry.version.clone(), entry.integrity.clone()))
                            .collect();
                        (
                            packument(&server_base, &versions).into_bytes(),
                            "application/json",
                        )
                    }
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
                // A write shutdown sends the last bytes before the close, so the client is
                // never left reading a socket the server has already dropped.
                let _ = stream.shutdown(std::net::Shutdown::Write);
            }
        });
        Self {
            base,
            integrity,
            stop,
        }
    }
}

impl Drop for FakeRegistry {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn command(home: &Path, project: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_netc"));
    command
        .arg("--home")
        .arg(home)
        .args(args)
        .current_dir(project)
        // A store location from the developer's own environment must not leak in.
        .env_remove("NETC_HOME")
        .env_remove("NETC_REGISTRY")
        .env_remove("NETC_OFFLINE");
    command
}

/// Runs the real binary against `home` and `registry`, inside `project`.
pub fn netc(home: &Path, registry: &str, project: &Path, args: &[&str]) -> Output {
    command(home, project, args)
        .arg("--registry")
        .arg(registry)
        .output()
        .expect("running the netc binary")
}

/// Runs the binary with the Node major it should believe it runs under, so a rebuild can be
/// tested on a machine that has one Node.
pub fn netc_with_node_major(
    home: &Path,
    registry: &str,
    project: &Path,
    major: &str,
    args: &[&str],
) -> Output {
    command(home, project, args)
        .arg("--registry")
        .arg(registry)
        .env("NETC_NODE_MAJOR", major)
        .output()
        .expect("running the netc binary")
}

/// Runs the binary offline with extra environment, so a test can place the project on a drive
/// of its own without a second drive.
pub fn netc_offline_with(
    home: &Path,
    project: &Path,
    env: &[(&str, &str)],
    args: &[&str],
) -> Output {
    let mut command = command(home, project, args);
    command.arg("--offline");
    for (name, value) in env {
        command.env(name, value);
    }
    command.output().expect("running the netc binary")
}

/// Runs the binary offline with the Node major it should believe it runs under, so a stale
/// build can be tested on a machine that has one Node.
pub fn netc_offline_with_node_major(
    home: &Path,
    project: &Path,
    major: &str,
    args: &[&str],
) -> Output {
    command(home, project, args)
        .arg("--offline")
        .env("NETC_NODE_MAJOR", major)
        .output()
        .expect("running the netc binary")
}

/// Runs the binary offline: for project-only work that must never need a registry.
pub fn netc_offline(home: &Path, project: &Path, args: &[&str]) -> Output {
    command(home, project, args)
        .arg("--offline")
        .output()
        .expect("running the netc binary")
}
