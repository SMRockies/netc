# netc

A device-global package manager written in Rust. It is like pnpm's shared store, taken
one step further: **a package is downloaded and extracted once per machine, and every
project just links to it** — even projects on another drive or on a USB stick.

```console
D:\work\api>  netc add express
  + express 5.1.0 reused from store [junction]

E:\usb\demo> netc add express
  + express 5.1.0 reused from store [junction]   # 0 bytes downloaded
```

## Why this works across drives

pnpm hardlinks from its store into `node_modules`. Hardlinks cannot cross volumes, so a
project on `D:` or a USB stick would need its own copies. netc does not copy anything:

* the store lives in the user's home folder, not next to any project:
  `%LOCALAPPDATA%\netc` on Windows, `~/.local/share/netc` on Linux/macOS;
* a project only gets a **junction** (`mklink /J`) or a symlink to the extracted package;
* each stored package links its own dependencies *inside the store*, so Node resolves
  the whole tree from the single shared copy;
* a junction needs no administrator rights and, unlike a hardlink, works between
  volumes (`C:` store ↔ `D:`/`E:` project).

If a filesystem refuses links (exotic network shares, some FAT USB sticks), netc falls
back to a real symlink and finally to a copy, and tells you which one it used.

## Install

```console
D:\netc> cargo build --release
D:\netc> target\release\netc.exe doctor
```

On Windows this crate is built with the `x86_64-pc-windows-gnu` toolchain, so `gcc` on
`PATH` must be a 64-bit MinGW-w64 (`gcc -dumpmachine` prints `x86_64-w64-mingw32`). If an
older 32-bit MinGW shadows it, put the right `mingw64\bin` directory first:

```console
D:\netc> set PATH=C:\path\to\winlibs\mingw64\bin;%PATH%
D:\netc> cargo build --release
```

Put `target\release` on your `PATH`, then put the store's bin directory on `PATH` as
well so globally installed tools work everywhere:

```console
> netc bin
C:\Users\<you>\AppData\Local\netc\bin
```

`netc doctor` prints the exact directory and whether it is already on `PATH`.

## Download a release

Tagged versions are released with a binary, so you do not have to build from source. The
files are on the releases page: <https://github.com/SMRockies/netc/releases/latest>. Take
the archive for your machine, and put its version in place of `<version>` below:

| File | Machine |
| --- | --- |
| `netc-<version>-x86_64-unknown-linux-gnu.tar.gz` | 64-bit Linux |
| `netc-<version>-x86_64-pc-windows-msvc.tar.gz` | 64-bit Windows |
| `netc-<version>-aarch64-apple-darwin.tar.gz` | Mac with Apple silicon (M1 and later) |
| `netc-<version>-x86_64-apple-darwin.tar.gz` | Mac with an Intel processor |

Each archive holds the binary, plus `README.md`, `CHANGELOG.md`, `DRIVE_CHECK.md` and `LICENSE`. Each has a
`.sha256` file next to it with the same name. The hash in that file must match the one your
machine computes. Check it before the first run, so a damaged or swapped download is caught
first; if it differs, do not run the binary, download again, and open an issue if it still
differs.

Linux:

```console
$ sha256sum -c netc-<version>-x86_64-unknown-linux-gnu.tar.gz.sha256
netc-<version>-x86_64-unknown-linux-gnu.tar.gz: OK
$ tar -xzf netc-<version>-x86_64-unknown-linux-gnu.tar.gz
$ ./netc-<version>-x86_64-unknown-linux-gnu/netc doctor
```

macOS:

```console
$ shasum -a 256 -c netc-<version>-aarch64-apple-darwin.tar.gz.sha256
netc-<version>-aarch64-apple-darwin.tar.gz: OK
$ tar -xzf netc-<version>-aarch64-apple-darwin.tar.gz
$ ./netc-<version>-aarch64-apple-darwin/netc doctor
```

Use the `x86_64-apple-darwin` archive on an Intel Mac. `shasum` ships with macOS;
`sha256sum` does not, so use `shasum -a 256` there.

Windows, in PowerShell:

```console
> Get-Content .\netc-<version>-x86_64-pc-windows-msvc.tar.gz.sha256
> Get-FileHash .\netc-<version>-x86_64-pc-windows-msvc.tar.gz -Algorithm SHA256
> tar -xzf .\netc-<version>-x86_64-pc-windows-msvc.tar.gz
> .\netc-<version>-x86_64-pc-windows-msvc\netc.exe doctor
```

`certutil -hashfile <file> SHA256` prints the same hash without PowerShell.

## Commands

| Command | What it does |
| --- | --- |
| `netc init` | create `netc.json` in the current folder |
| `netc add <pkg[@range]>...` | ensure it is in the device store, then link it here |
| `netc add -D <pkg>` | same, but as a `devDependency` |
| `netc install` | link everything in `netc.json` (pinned by `netc.lock.json`) |
| `netc remove <pkg>...` | unlink here; `--purge` also deletes it from the store |
| `netc list` | show this project's packages, versions and link mode |
| `netc run <script> [args]` | run a script from `netc.json` |
| `netc exec <bin> [args]` | run a bin linked here or installed globally |
| `netc which <bin>` | print where a bin resolves from |
| `netc add -g <pkg>...` | install a tool once for the whole device |
| `netc list -g` / `netc remove -g <pkg>` | manage global tools |
| `netc store path\|list\|prune\|verify` | inspect the store; `prune` drops dead records and reports unreferenced entries, `verify` reports entries that changed since their decision |
| `netc doctor` | store size, link support, PATH status |
| `netc approve-builds [--pending] [--check]` | list recorded decisions; `--pending` hides decided ones; `--check` exits non-zero while anything is pending; `approve` and `deny` take `--event <name>` to decide one lifecycle event; `approve`, `deny` and `show` take a list number, an entry key, or a project path; `show` also prints the scripts an entry would run; `export` writes `netc.approvals.json` for the project to commit, and `export --check` exits non-zero when that file and this machine disagree; `approve --all` and `deny --all` decide every pending entry at once; `log` lists what has actually run, and `log --prune` keeps only the newest 200 runs; `--json` prints only the rows, as `[{number,key,status}]`, for a script to pipe into `jq`; `--expire <days>` files approvals older than that back to pending; `forget` drops an entry, or with `--stale` every entry nothing on the device still refers to |

Global options: `--offline`, `--force`, `--copy`, `--ignore-scripts`, `--home <dir>`,
`--registry <url>`.
Environment variables: `NETC_HOME`, `NETC_REGISTRY`, `NETC_OFFLINE`,
`NETC_LIBC` (`glibc` or `musl`, overrides libc detection on Linux),
`NETC_NODE_MAJOR` (the Node major netc records for a build; a test uses it so a rebuild can
be checked on a machine with one Node), `NETC_VOLUME_ID` and `NETC_VOLUME_REMOVABLE` (the drive
netc believes a project is on; tests use them, because a test machine has one drive),
`NETC_DISK_BY_ID` and `NETC_DISK_BY_UUID` (on Linux, the directories netc reads drive names
from; tests use them).

## On-disk layout

```text
%LOCALAPPDATA%\netc\
  store\v1\
    cache\<sha256>.tgz          downloaded tarballs (content addressed)
    index\<pkg>.json            cached registry metadata
    packages\<name>\<version>\   extracted package
      node_modules\<dep>        junction to another stored package
    meta\<name>@<version>.json  install record (deps, bins, integrity)
    locks\<name>@<version>.lock  OS-locked while an entry is staged
    tmp\                        staging area for installs in progress
  bin\                          shims for `netc add -g` tools
  global.json                   globally installed tools
  approved.json                 what may run, and why
  executions.log                what actually ran, one line per event
  approved.json                 build approvals, keyed name@version or project path
  registry.json                 which project roots pin each name@version
  netc-home.json                store schema and device identity
```

Project files:

```text
netc.json          dependencies, devDependencies, scripts
netc.lock.json     exact resolved tree (root + every transitive dependency)
node_modules\      links into the store + .bin shims
.netc\state.json   which link each package has, and to where
```

The Rust library API mirrors the CLI: `Context::load`, `store::ensure_package`,
`installer::{add_packages, install_project, add_global, ...}`.

## Lifecycle scripts run only for approved builds

`preinstall`, `install` and `postinstall` are **arbitrary shell commands taken from the
package**, executed with your user's permissions and network access — exactly like npm.
netc never runs them for a version you have not approved:

* a package that ships lifecycle scripts is extracted and linked as usual, and its
  `name@version` is filed as `pending` in `approved.json`, pinned to the tarball's
  `integrity`;
* `netc approve-builds` lists every recorded decision with its status;
* once approved, the next `netc install` or `netc add` runs the scripts inside the store
  entry and marks it `scripts_run`, so they run once per version and every project
  shares the result;
* `deny` keeps them off, and a re-published tarball for the same version goes back to
  pending because its integrity changed;
* an install that skipped scripts says so on stderr, naming the package or the project
  and pointing at `netc approve-builds`, so a quiet install is one where nothing was
  held back.

Add `--require-approvals` to `netc install` or `netc add` to make a held-back event an
error instead of a warning: it exits non-zero and names the events that need a decision.
That is what CI should use, so a job cannot pass with no scripts run.
It cannot be combined with `--ignore-scripts`, which skips every script: the pair is
refused, because it would report success while nothing ran.

`--ignore-scripts` skips every lifecycle script for that run and files nothing. The
store keeps `scripts_run` in `meta\<name>@<version>.json`, so an entry whose scripts were
skipped is completed later instead of being downloaded again.

## Approving builds

```console
netc approve-builds                        # list every recorded decision and its status
netc approve-builds approve 1              # approve the entry numbered 1
netc approve-builds approve express@5.1.0  # or name the entry directly
netc approve-builds deny 2                 # deny (or revoke) the entry numbered 2
netc approve-builds --pending              # hide entries that were already decided
netc approve-builds show 2                 # print the scripts entry 2 would run
netc approve-builds --check                # exit non-zero while anything is pending
netc approve-builds approve 2 --event postinstall   # decide one event, not the whole entry
netc approve-builds deny 2 --event preinstall       # run the build, refuse the extra step
netc approve-builds approve --all          # approve every pending entry at once
netc approve-builds deny --all             # refuse every pending entry at once
netc approve-builds export                 # write netc.approvals.json for the project to commit
netc approve-builds export --check         # exit non-zero when that file is out of date (CI)
netc approve-builds log                    # show what has actually run, newest last
netc approve-builds log --prune            # keep only the newest 200 runs
netc approve-builds --json                 # also print the rows as JSON for a script
netc approve-builds --expire 30            # file approvals older than 30 days back to pending
netc approve-builds forget --stale         # drop approvals nothing refers to any more
```

```console
$ netc approve-builds
  [1] approved 2026-12-07 \\?\C:\work\app (project scripts)
  [2] pending             core-js@3.51.0 (integrity: sha512-7bDKx…)
  [3] denied              left-pad@1.0.0 (integrity: sha512-9aQ2…)
```

Approved rows carry the date the decision was recorded (UTC), so the listing doubles as a
small audit trail of what was trusted, and when.

A decision can cover a whole entry or one event. `--event` names a single event, and it
repeats: `netc approve-builds approve 2 --event postinstall --event install`. The store then
runs only the events you approved, says which ones it skipped and why, and remembers which
ones ran, so approving `preinstall` an hour later runs that event alone. An event with no
decision follows the entry's status, and the entry itself stays pending until every event is
decided: silence is not a decision, so `--check` still fails until you approve or deny the
rest. A refusal is not final; approving the whole entry clears it, and only the events that
never ran run then. The commands accept `preinstall`, `install` and `postinstall` and refuse
anything else, so a typo cannot record a decision that never applies.

Do not go back to a netc that predates this once you have used `--event`. The older program
does not read the per-event decisions, so it sees only the entry's status and treats a
narrowed entry as a full approval. `postinstall` still runs, and `preinstall` runs too.

`netc approve-builds show 2` prints the `preinstall`, `install` and `postinstall` bodies of
an entry: from the extracted store copy for a package, and from the project's own
`netc.json` for a project entry. It is the same selection the gate makes, so what it shows
is what would run — the listing's integrity only proves which tarball was trusted. The
header repeats what the decision is pinned to (the tarball's integrity, or the scripts'
fingerprint for a project entry, or `none recorded` when an approval was not pinned to any
bytes), so the detail view carries both halves of the decision. When a project entry's scripts
changed since its decision was recorded, `show` also prints the edit — the lines that
differ, `-` before and `+` after — so re-approving after a `git pull` is about the change
rather than the whole body. A package upgrade reads the same way: the new version's pending
entry is recorded against the last decision about that package, so `show` names the
`preinstall` the new release added instead of starting from a blank slate. `approve`, `deny`
and `show`
take a list number, an entry key, or a project path; the path is canonicalised before
lookup, so a hand-typed `C:/work/app` finds the entry recorded under `\\?\C:\work\app`.

`netc approve-builds export` writes `netc.approvals.json` next to `netc.json`: every approved
package the lockfile pins, with the tarball integrity, the scripts that were seen, and any
per-event decision. Commit
it like any other file, and the decisions travel with the repository — `netc install` adopts
them on a machine that has not decided anything yet, for the packages the project's lockfile
pins and no others, so a teammate and a CI runner start from what the project already
reviewed, and `--check` passes there without anyone approving by hand. A key outside the
lockfile is ignored: approvals are per device, so one repository must not approve a package
that another project installs. A decision made on the machine wins over the file: it cannot lift a local denial, and an
entry without an integrity in it is ignored rather than trusted. Keys are sorted, so a review
sees only the approvals that actually moved, and `netc install` warns when the file no longer
matches what this machine has approved — that is when `export` needs running again.

`netc approve-builds export --check` answers that question for CI: it compares the committed
file with this machine and exits non-zero when they differ, naming each entry that is missing
from the file or that the file carries but this machine no longer decides. It writes nothing,
so a CI step can gate on it before an install.

## Projects on a removable drive

The store stays on the local disk. A project on a USB stick is linked to packages that were
downloaded and checked on this machine, so the stick never supplies the package code. The
project's own scripts are different: they run from the stick, with your permissions.

* A project's script approval is bound to the drive it was decided on, not only to the path.
  Another stick mounted at `E:` does not inherit the decision, and its scripts stay skipped
  until you approve them on that drive. The same stick keeps its approval when it is mounted
  again, because the drive is named like this:

  | system | the name of a drive |
  | --- | --- |
  | Windows | the disk's hardware serial, then the volume serial number |
  | Linux | the disk's hardware serial from `/dev/disk/by-id`, then the filesystem UUID from `/dev/disk/by-uuid`, then the device number |
  | macOS | the volume UUID, then the device number |

  Linux and Windows try the hardware serial first because two sticks written from one image
  share a filesystem UUID or a volume serial; the serial is burned into the hardware, so it
  tells them apart. When the system keeps none of these names, the device number is used.

  Windows reads the hardware serial by opening the physical disk behind the volume. When that
  is refused — a normal user often cannot open `\\.\PhysicalDriveN` — or the disk keeps no
  serial, netc falls back to the volume serial number. Two sticks written from one image then
  look alike, so a decision made on one of them covers the other too.

  A drive that cannot be read matches nothing: its scripts stay skipped,
  `approve-builds --check` fails, and `approve` refuses until the drive can be read. An
  approval recorded before netc 0.4.0 carries no drive and no longer counts, so those projects
  ask once more.
* A committed `netc.approvals.json` on removable media is not adopted for the project's own
  scripts. The file is code from that drive, so this device decides.
* Before any project script runs, netc checks that each `node_modules/<name>` still resolves
  into the store copy and relinks it if it does not, naming the one it rebuilt. A `--copy`
  project holds copies by design and is left alone.
* `netc doctor` says when the current project is on removable media.
* The project's own `node_modules/.bin` stays on the `PATH` of its scripts, because that is
  where the project's tools live. Those scripts are bound to the drive, so the decision covers
  it.

Every test of this reads a drive name that the test wrote itself. `DRIVE_CHECK.md` is the
short check that reads a real stick on Windows, Linux and macOS, and compares the name netc
records with the name the system reports.

That is the part worth being careful about: a committed file makes a build run without anyone
at the keyboard agreeing to it. Treat it like any other code that runs on your machine — read
it in review — and know that installing in a repository that commits one runs the builds it
approves. `netc install --ignore-scripts` is the way out when you would rather nothing run
until you have looked.

`netc approve-builds log` prints what has actually executed on this machine: one line per
lifecycle event, oldest last, with its key (`name@version`, or the project path), the event,
whether it succeeded and with what exit code, and a digest of the scripts it ran. Every event
netc runs appends a line to `executions.log` in the netc home — appended, never rewritten, and
written even when the event fails, so the log answers "did this build run here" rather than
"may it". A failed run keeps the last five lines it wrote, indented under its own line, so
the log says why it stopped. The last 50 lines are shown; the rest stay in the file, and
`netc approve-builds log --prune` keeps only the newest 200 runs.

`netc approve-builds approve --all` and `deny --all` decide every pending entry at once, so a
first install of a tree with several builds takes one command instead of a number each. An
entry that was already decided is left alone.

`netc approve-builds --expire <days>` files every approval older than that many days back to
pending, and says on stderr how many it moved. It runs before the listing is read, so
`--expire 30 --check` fails while an entry it just filed back is pending, and
`--json --expire` prints the entries as they are after the expiry. The packages keep working, but their lifecycle
scripts stay skipped until someone decides again, so an old decision does not stay trusted
for ever. An entry with no recorded date is left alone, and `--check` fails until the entries
are decided again.

`netc approve-builds --json` prints the listing as a JSON array of
`{"number", "key", "status"}` rows and nothing else, so it can go straight into `jq`:

```console
netc approve-builds --json | jq -r '.[] | select(.status == "pending") | .key'
netc approve-builds --json | jq '. | length'   # 0 when nothing is recorded
```

Each row's `number` is the one `approve` and `deny` take, so a script can pick an entry
without parsing the table. A pending decision still exits 1 when `--json` is used with
`--check`, and the count goes to stderr, so the array on stdout stays clean.

`netc approve-builds --check` prints the pending rows and exits 1, so a CI step can refuse a
build that would otherwise skip scripts silently. It reads the same file every other command
does, and writes to that file — a decision or a newly filed pending entry — happen under a
lock and are renamed into place, so two installs running at once cannot drop each other's
entry or read a half-written file.

`netc approve-builds forget <n>` drops one entry, and `forget --stale` drops every entry that
no longer decides anything: a project whose directory is gone, or a version no live project
pins and the store no longer holds. Forgetting is housekeeping rather than revocation — the
next install files the entry again, and its scripts stay skipped until someone approves them
— so the file stops growing with every version ever installed. An unreadable `registry.json`
is reported and only gone projects are forgotten, since it cannot say what is still pinned.

Numbers follow the key order in `approved.json`, so a number keeps naming the same entry
as decisions change and only the status word moves. That is what makes an approval
revocable: `deny` on an approved package keeps its scripts off at the next fresh install,
though a build that already ran inside the store entry stays built. An entry with no recorded
integrity cannot be approved at all: without a pin the decision would cover whatever tarball
that version serves next, so `approve` refuses it and says to reinstall or deny it instead.
The pin is checked against the store copy too, not only against the install record: before
scripts run, the extracted package must match the decision — its lifecycle scripts and a
digest of every file in it — so an entry edited after it was approved goes back to pending
and its scripts are skipped. The tree is only hashed for packages that would run something;
the links to other store entries and netc's own install record are not part of it. When a
package is decided one event at a time, the digest is recorded again after each run, because
the build writes into the entry: the check then covers what changes between one run and the
next, instead of reporting the build's own output as tampering.

That check only runs while a package's scripts have not run yet, so an entry edited after the
build is found with `netc store verify` instead: it lists every entry whose scripts or files
no longer match the decision recorded for it, and changes nothing. It exits non-zero when
anything is missing or changed, so a CI step can gate on it. `netc add --force`
reinstalls the published tarball; otherwise approving the copy that is on disk records the
new one as the decision.

`--pending` hides the entries that were already decided, so the listing stays short on a
long-lived device. Numbers remain positions in the full list, so a number read from
either view works in `approve` and `deny` — the hidden entries leave gaps rather than
shifting everything after them.

Decisions live in `approved.json` in the netc home and are per device, so a build you
approve once is trusted by every project that installs it. A project's own scripts are
approved by its resolved path instead, which unlocks the `preinstall` and `postinstall`
scripts in that checkout's `netc.json` and nothing else; editing those scripts needs a
fresh approval.

## Behaviour notes

* Packages come from the npm registry (`https://registry.npmjs.org` by default), so any
  npm package works. Downloads are verified against the registry's `integrity` hash.
* Transitive dependencies are resolved with semver ranges, then pinned in
  `netc.lock.json`. An install from a lockfile is reproducible and works offline once
  everything is cached (`netc install --offline`).
* Peer dependencies a package needs but does not depend on (React for React plugins,
  ESLint for ESLint configs) are installed and linked into that package's own
  `node_modules`, so Node finds them from the store path. Peers marked optional in
  `peerDependenciesMeta` are left alone, as are peers a regular dependency of the same
  package already provides. A peer that cannot be resolved is a warning, not a failed
  install — relevant for offline installs.
* Dependencies that declare `os`, `cpu` or `libc` constraints are skipped when they do
  not match this machine, so installing `esbuild` fetches only its own platform binary
  and `fsevents` is ignored on Windows. A required dependency that cannot run here is
  skipped with a warning rather than failing the install. On Linux the C library is
  detected from the musl loader unless `NETC_LIBC` says otherwise.
* Lifecycle scripts (`preinstall`, `install`, `postinstall`) run **once per package
  version**, inside that package's directory in the store, so a native build is shared
  by every project like the rest of the package — but only after that version is
  approved (see "Lifecycle scripts run only for approved builds"). They get npm's
  environment (`npm_lifecycle_event`, `npm_package_name`, `npm_package_version`,
  `INIT_CWD`) and a `PATH` that starts with the package's `node_modules/.bin`.
* The project's own `preinstall` and `postinstall` scripts in `netc.json` are gated the
  same way, but keyed by the project path: they run once that checkout is approved, and
  appear in `netc approve-builds` on the first install. Two clones that declare the same
  `name` and `version` approve separately, so approving one never unlocks the other.
  Events are decided one by one: `--event postinstall` can approve one event while
  `--event preinstall` refuses another, and a refused event never runs.
  Editing `preinstall`, `install` or `postinstall` files the approval back to pending, so
  a change that arrives with a `git pull` runs only after you approve it again.
  `--ignore-scripts` skips them, and `netc run <script>` runs any script on request
  without an approval.
* The store is per machine, not per drive: a USB stick moved to a different computer
  will reuse that computer's store, and install anything missing there.
* Every successful install records the project's resolved tree in `registry.json`, keyed
  `name@version` with the project roots that pin it. `netc store prune` deletes cached
  tarballs, drops records whose project directory is gone or whose lockfile no longer
  pins that version, and reports the store entries nothing uses. Store entries are left
  in place: a global tool's dependencies are not listed in `global.json`, so removing one
  on that basis could break an installed tool. If `registry.json` is missing or was
  written by an older version, prune reports nothing: run `netc install` in each project
  once, then prune again.
* Two netc processes can safely install at the same time: each store entry is guarded
  by an OS file lock (`flock` on Unix, `LockFileEx` on Windows) while it is built, and
  the kernel releases that lock when the process dies. The lock files stay in `locks\`;
  deleting them would let two processes lock different files of the same name.
* An entry is extracted, linked and built in `tmp\` and only moved into `packages\`
  once it is complete, so an interrupted install never leaves a half-written package
  behind for another project to link to.

## Where packages come from

netc installs npm packages. It asks an npm-compatible registry (by default
`https://registry.npmjs.org`) for metadata and tarballs, and checks every download
against the registry's `integrity` hash. Any package published on npm works, and
`--registry` or `NETC_REGISTRY` points netc at a mirror or a private registry.

That stays. The plan is to also let a package exist only for netc: a registry can
publish netc packages, and netc treats it as one more source next to npm. The
manifest and lockfile will record the source of each package, so one name can come
from npm or from a netc-only registry without ambiguity. None of this is built yet.
