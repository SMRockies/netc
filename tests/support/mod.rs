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

/// The one package the fake registry serves. Its `install` script is what `show` should
/// print; its `postinstall` is the marker the gate tests look for and must never see run.
const PACKAGE_JSON: &str = r#"{"name":"demo","version":"1.0.0","main":"index.js","scripts":{"install":"node build.js","postinstall":"echo SHOULD-NOT-RUN"}}"#;

/// A fresh directory per test, under the system temp folder.
pub fn temp_root(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("netc-it-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("creating a temp root");
    root
}

/// A gzipped tarball laid out the way npm publishes one: everything under `package/`.
fn demo_tarball() -> Vec<u8> {
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut builder = tar::Builder::new(encoder);
    for (path, body) in [
        ("package/package.json", PACKAGE_JSON),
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

fn packument(base: &str, integrity: &str) -> String {
    format!(
        r#"{{"dist-tags":{{"latest":"1.0.0"}},"versions":{{"1.0.0":{{"name":"demo","version":"1.0.0","dist":{{"tarball":"{base}/demo/-/demo-1.0.0.tgz","integrity":"{integrity}"}}}}}}}}"#
    )
}

/// Serves `demo@1.0.0` on a loopback port for the lifetime of the value.
pub struct FakeRegistry {
    pub base: String,
    /// The integrity the packument publishes for the tarball.
    pub integrity: String,
    stop: Arc<AtomicBool>,
}

impl FakeRegistry {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("binding a loopback port");
        let base = format!("http://{}", listener.local_addr().expect("local address"));
        listener
            .set_nonblocking(true)
            .expect("making the listener non-blocking");
        let tarball = demo_tarball();
        let integrity = integrity_for(&tarball);
        let stop = Arc::new(AtomicBool::new(false));
        let server_base = base.clone();
        let server_integrity = integrity.clone();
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
                let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                let (body, content_type) = if path.ends_with(".tgz") {
                    (tarball.clone(), "application/octet-stream")
                } else {
                    (
                        packument(&server_base, &server_integrity).into_bytes(),
                        "application/json",
                    )
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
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

/// Runs the binary offline: for project-only work that must never need a registry.
pub fn netc_offline(home: &Path, project: &Path, args: &[&str]) -> Output {
    command(home, project, args)
        .arg("--offline")
        .output()
        .expect("running the netc binary")
}
