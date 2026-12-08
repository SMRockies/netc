# Changelog

## 0.2.0 — 2026-12-08

- **Lifecycle scripts need approval.** `preinstall`, `install` and `postinstall` run only
  after a recorded decision for that package's exact tarball (`integrity`). Project scripts
  in `netc.json` are gated the same way, pinned to the project's resolved path. `netc
  approve-builds` lists, shows, approves and denies; `--check` exits 1 while a decision is
  pending, and `forget` (or `forget --stale`) drops entries.
- **The store is checked against the decisions.** An entry's scripts, and then its whole
  extracted tree, are verified before anything runs. `netc store verify` reports entries
  that changed after their decision, and exits 1 on a broken entry or drift so CI can
  refuse.
- **Approvals can be committed.** `netc approve-builds export` writes
  `netc.approvals.json`, so CI and teammates start from the same decisions instead of
  approving on each machine. A local decision wins over the file, and `netc install` warns
  when the file falls behind what this machine has approved.
- **What ran is recorded.** Every lifecycle event appends a line to `executions.log`
  (key, event, scripts digest, exit status) and `netc approve-builds log` lists them, so
  "did this build run here" has an answer, not only "may it run".
