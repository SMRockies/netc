# Changelog

## 0.4.1 — 2026-12-10

- **A Mac drive is named by its volume UUID.** `diskutil`'s answer was used only to tell
  removable media, so a Mac drive was named by its device number while the README promised the
  volume UUID. The UUID now names the drive, and the device number is the fallback when
  `diskutil` does not answer.
- **Read the drive once per run on macOS.** Every approval gate check started `diskutil`
  again, which costs milliseconds. One process now keeps the answer per device, and a drive
  that could not be read is asked again next time. On Windows a read costs about 50
  microseconds and the kept answer saved 12 of them, too little to weigh against an answer
  that goes stale when a stick is swapped in, so the drive is read at every check there. A
  macOS test puts a fake `diskutil` on `PATH` that counts its starts, and finds one per run.
- **A Mac approval taken before this version asks once more.** An approval recorded on macOS
  before 0.4.1 carries the old device number, not the volume UUID, so it does not match the
  drive and its projects ask for a decision again.

## 0.4.0 — 2026-12-09

- **A project decision belongs to its drive.** A project's script approval is bound to the
  volume it was decided on, so another USB stick mounted at the same letter does not inherit
  it. A committed `netc.approvals.json` on removable media is not adopted for the project's own
  scripts, a `node_modules` link that does not resolve into the store is rebuilt before any
  script runs, and `netc doctor` says when the project is on removable media. The drive is
  named by its hardware serial where the system gives one (Windows and Linux), then by its
  volume serial, filesystem UUID or device number, and by its volume UUID on macOS. Two sticks
  written from one image share a volume serial or a filesystem UUID, but not the serial burned
  into the hardware, so they do not share a decision. A drive that cannot be read matches no
  approval, so its scripts stay skipped. An approval recorded before this version carries no
  drive, so those projects ask once more.
- **A skipped event can fail the install.** `netc install --require-approvals` (and
  `netc add`) exits non-zero and names the lifecycle events held back for lack of a
  decision, so a clean CI runner cannot finish a build with no scripts run. A denied
  event is a decision and does not fail the run. The default stays a warning.
  `--ignore-scripts` cannot be paired with it: that flag skips every script, so the
  pair is refused instead of passing with nothing run.
- **Rebuild after a Node upgrade.** A store entry records the Node major that built it. A
  later install under another major marks the build stale and runs its approved events
  again, because native code is tied to the runtime that produced it. `netc doctor` lists
  the entries a Node upgrade left behind.
- **Check the committed approvals.** `netc approve-builds export --check` exits non-zero
  and names the entries when `netc.approvals.json` differs from this machine's decisions, so
  CI catches an approval that was never committed. It writes nothing.
- **Share a project's own decisions.** `netc.approvals.json` now carries a decision about
  the project's `preinstall`/`postinstall` under `name@version`, tied to the scripts
  fingerprint, so a clone or CI checkout starts from the repository's decision. A decision
  made on the device still wins, and edited scripts need a new one. Only packages the
  project's lockfile pins are adopted, so a file cannot approve a package another project
  installs.
- **Decide everything pending at once.** `netc approve-builds approve --all` and
  `deny --all` cover every pending entry, so a first install of a real tree takes one
  command.
- **Keep the output of a failed run.** The execution log now stores the last lines a
  failed script wrote, and `netc approve-builds log --prune` keeps only the newest 200
  runs.
- **See what you did not ask for.** The listing marks a package the project did not ask
  for as transitive, so an approval list does not read as a list of your own choices.
- **Doctor checks approvals.** `netc doctor` reports an unreadable `approved.json`,
  approvals whose package left the store, and a committed file that is out of date.
- **Read the listing from a script.** `netc approve-builds --json` prints only a JSON array
  of `{number, key, status}` rows and nothing else, so it can be piped into `jq`. An empty
  listing is `[]`. With `--check` it still exits 1 while a decision is pending, and the
  count goes to stderr so the array stays clean.
- **Let an old decision expire.** `netc approve-builds --expire <days>` files approvals
  older than that many days back to pending, and says how many it moved. The per-event
  decisions go with it, so an event approved earlier cannot keep running while the entry
  reads as pending. The scripts of those packages stay skipped until someone decides
  again, so `--check` fails until then. Expiring happens before the listing is read, so
  `--expire 30 --check` cannot pass while an entry it just filed back is pending, and
  `--json --expire` expires too.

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
