# Changelog

## Unreleased

- **A skipped event can fail the install.** `netc install --require-approvals` (and
  `netc add`) exits non-zero and names the lifecycle events held back for lack of a
  decision, so a clean CI runner cannot finish a build with no scripts run. A denied
  event is a decision and does not fail the run. The default stays a warning.
  `--ignore-scripts` cannot be paired with it: that flag skips every script, so the
  pair is refused instead of passing with nothing run.

## 0.3.0 — 2026-12-08

- **One event at a time.** `netc approve-builds approve <n> --event postinstall` approves a
  single lifecycle event, so a build step can run while an earlier one is refused. An event
  without its own decision follows the entry's status, and an entry stays pending until every
  event is decided. The store runs only the approved events, records which ones ran, and does
  not run an approval twice. A committed `netc.approvals.json` carries the per-event decisions
  too. Do not downgrade to an older netc after using `--event`: the older version ignores the
  per-event decisions and treats a narrowed entry as a full approval.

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
