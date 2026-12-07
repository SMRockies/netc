//! A package whose lifecycle scripts are held back files a pending approval so
//! `netc approve-builds` can list it. There are two places that happens: a store entry
//! extracted for the first time, and a cached one whose scripts still have not run. When
//! `approved.json` cannot be read, both must report that and leave the file alone, because
//! writing a pending entry over it would discard the decisions it still holds.
//!
//! The registry is faked over loopback, so the test never touches npm and can serve a
//! package that carries a `postinstall`.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// What a hand-damaged approvals file looks like: a truncated write.
const CORRUPT: &str = "{ \"left-pad@1.0.0\": ";

/// A gzipped tarball laid out the way npm publishes one: everything under `package/`.
fn demo_tarball() -> Vec<u8> {
    let package_json = r#"{"name":"demo","version":"1.0.0","main":"index.js","scripts":{"postinstall":"echo SHOULD-NOT-RUN"}}"#;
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
    builder
        .into_inner()
        .expect("finishing gzip")
        .finish()
        .expect("finishing gzip")
}

fn packument(base: &str) -> String {
    format!(
        r#"{{"dist-tags":{{"latest":"1.0.0"}},"versions":{{"1.0.0":{{"name":"demo","version":"1.0.0","dist":{{"tarball":"{base}/demo/-/demo-1.0.0.tgz"}}}}}}}}"#
    )
}

/// Serves `demo@1.0.0` on a loopback port for the lifetime of the value.
struct FakeRegistry {
    base: String,
    stop: Arc<AtomicBool>,
}

impl FakeRegistry {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("binding a loopback port");
        let base = format!("http://{}", listener.local_addr().expect("local address"));
        listener
            .set_nonblocking(true)
            .expect("making the listener non-blocking");
        let stop = Arc::new(AtomicBool::new(false));
        let tarball = demo_tarball();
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
                let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                let (body, content_type) = if path.ends_with(".tgz") {
                    (tarball.clone(), "application/octet-stream")
                } else {
                    (packument(&server_base).into_bytes(), "application/json")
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
        Self { base, stop }
    }
}

impl Drop for FakeRegistry {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn netc(home: &Path, registry: &str, project: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_netc"))
        .args(["--home", &home.to_string_lossy(), "--registry", registry])
        .args(args)
        .current_dir(project)
        // A store location from the developer's own environment must not leak in.
        .env_remove("NETC_HOME")
        .env_remove("NETC_REGISTRY")
        .env_remove("NETC_OFFLINE")
        .output()
        .expect("running the netc binary")
}

#[test]
fn a_broken_approved_json_is_reported_at_both_pending_approval_sites() {
    let registry = FakeRegistry::start();
    let root = std::env::temp_dir().join(format!("netc-approval-warning-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let home = root.join("home");
    let project = root.join("project");
    std::fs::create_dir_all(&home).expect("creating the fake home");
    std::fs::create_dir_all(&project).expect("creating the project");
    let approvals = home.join("approved.json");
    std::fs::write(&approvals, CORRUPT).expect("writing a damaged approvals file");
    std::fs::write(
        project.join("netc.json"),
        r#"{"name":"demo-app","version":"0.0.1","private":true}"#,
    )
    .expect("writing the project manifest");

    // First add: the tarball is extracted, so the pending entry is filed from the path that
    // finishes a fresh store entry.
    let fresh = netc(&home, &registry.base, &project, &["add", "demo@1.0.0"]);
    let fresh_out = String::from_utf8_lossy(&fresh.stdout).into_owned();
    let fresh_err = String::from_utf8_lossy(&fresh.stderr).into_owned();
    assert!(
        fresh.status.success(),
        "installing should still succeed: {fresh_err}"
    );
    assert!(
        fresh_out.contains("downloaded"),
        "expected a freshly extracted store entry: {fresh_out}"
    );
    assert!(
        fresh_err.contains("could not file this install for approval"),
        "no warning from the fresh-entry path: {fresh_err}"
    );
    assert!(
        fresh_err.contains("approved.json") && fresh_err.contains("parsing"),
        "the warning should name the file and why it failed: {fresh_err}"
    );
    assert!(
        fresh_err.contains("scripts of demo@1.0.0 were not run"),
        "the skip should still be reported: {fresh_err}"
    );
    // The gate held: the package's own code never ran.
    assert!(
        !fresh_out.contains("SHOULD-NOT-RUN") && !fresh_err.contains("SHOULD-NOT-RUN"),
        "an unapproved script ran: {fresh_out}{fresh_err}"
    );
    assert_eq!(
        std::fs::read_to_string(&approvals).expect("reading the approvals file"),
        CORRUPT,
        "the damaged file was rewritten"
    );

    // Second add: the entry is cached with its scripts still unrun, so the pending entry is
    // filed from the reuse path instead.
    let reused = netc(&home, &registry.base, &project, &["add", "demo@1.0.0"]);
    let reused_out = String::from_utf8_lossy(&reused.stdout).into_owned();
    let reused_err = String::from_utf8_lossy(&reused.stderr).into_owned();
    assert!(
        reused.status.success(),
        "reusing a store entry should still succeed: {reused_err}"
    );
    assert!(
        reused_out.contains("reused from store"),
        "expected the cached entry to be reused: {reused_out}"
    );
    assert!(
        reused_err.contains("could not file this install for approval"),
        "no warning from the reuse path: {reused_err}"
    );
    assert_eq!(
        std::fs::read_to_string(&approvals).expect("reading the approvals file"),
        CORRUPT,
        "the damaged file was rewritten by the reuse path"
    );

    // Repairing the file lets the entry be filed, so the warning is about the file and not
    // about a path that could never record anything.
    std::fs::write(&approvals, "{}\n").expect("repairing the approvals file");
    let repaired = netc(&home, &registry.base, &project, &["install"]);
    let repaired_err = String::from_utf8_lossy(&repaired.stderr).into_owned();
    assert!(
        !repaired_err.contains("could not file this install for approval"),
        "the entry should file once the file is readable: {repaired_err}"
    );
    let listed = netc(&home, &registry.base, &project, &["approve-builds"]);
    let listed_out = String::from_utf8_lossy(&listed.stdout).into_owned();
    assert!(
        listed_out.contains("demo@1.0.0") && listed_out.contains("pending"),
        "the pending entry was not filed: {listed_out}"
    );

    let _ = std::fs::remove_dir_all(&root);
}
