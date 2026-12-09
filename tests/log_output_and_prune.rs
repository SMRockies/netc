//! The execution log keeps the last lines of a failed run, so `approve-builds log` can say
//! why a build stopped, and `log --prune` bounds the file that otherwise grows forever.

mod support;

use support::{netc, temp_root, FakeRegistry};

#[test]
fn a_failed_run_keeps_its_output_and_the_log_can_be_pruned() {
    let registry = FakeRegistry::start_with_noisy_failure();
    let root = temp_root("log-output");
    let home = root.join("home");
    let project = root.join("project");
    std::fs::create_dir_all(&home).expect("creating the fake home");
    std::fs::create_dir_all(&project).expect("creating the project");
    std::fs::write(
        project.join("netc.json"),
        r#"{"name":"app","version":"0.0.0","private":true,"dependencies":{}}"#,
    )
    .expect("writing the project manifest");
    let run = |args: &[&str]| netc(&home, &registry.base, &project, args);

    // The first add only files the entry; the second runs the approved script, which fails.
    assert!(run(&["add", "demo@1.0.0"]).status.success());
    assert!(run(&["approve-builds", "approve", "1"]).status.success());
    let failed = run(&["add", "demo@1.0.0"]);
    assert!(!failed.status.success(), "the script exits 3");

    let log = run(&["approve-builds", "log"]);
    let out = String::from_utf8_lossy(&log.stdout).to_string();
    assert!(log.status.success(), "{out}");
    assert!(out.contains("failed (3)"), "the exit code is shown: {out}");
    assert!(
        out.contains("boom"),
        "the script's last line is kept: {out}"
    );

    // Fill the log past what `--prune` keeps, then bound it.
    let path = home.join("executions.log");
    let mut extra = String::new();
    for index in 0..250 {
        extra.push_str(&format!(
            "{{\"at\":1,\"key\":\"filler{index}@1.0.0\",\"event\":\"install\",\"scripts\":\"00\",\"ok\":true}}\n"
        ));
    }
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .expect("opening the log");
    std::io::Write::write_all(&mut file, extra.as_bytes()).expect("appending filler");
    drop(file);

    let pruned = run(&["approve-builds", "log", "--prune"]);
    let pruned_out = String::from_utf8_lossy(&pruned.stdout).to_string();
    assert!(pruned.status.success(), "{pruned_out}");
    assert!(
        pruned_out.contains("dropped 51 older run(s)"),
        "251 runs leave 200: {pruned_out}"
    );
    let kept = std::fs::read_to_string(&path)
        .expect("reading the log")
        .lines()
        .count();
    assert_eq!(kept, 200, "the file keeps the newest 200 runs");

    let _ = std::fs::remove_dir_all(&root);
}
