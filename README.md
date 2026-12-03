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
| `netc store path\|list\|prune\|verify` | inspect or clean the shared store |
| `netc doctor` | store size, link support, PATH status |

Global options: `--offline`, `--force`, `--copy`, `--ignore-scripts`, `--home <dir>`,
`--registry <url>`.
Environment variables: `NETC_HOME`, `NETC_REGISTRY`, `NETC_OFFLINE`, `NETC_IGNORE_SCRIPTS`,
`NETC_LIBC` (`glibc` or `musl`, overrides libc detection on Linux).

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

## Install scripts run package code

`preinstall`, `install` and `postinstall` are **arbitrary shell commands taken from the
package**, executed with your user's permissions and network access — exactly like npm.
Only install packages you trust.

To install without running any package or project script:

```console
netc install --ignore-scripts
```

`NETC_IGNORE_SCRIPTS=1` does the same for a whole session. The store records that the
scripts were skipped, so a later install without the flag runs them then (or pass
`--force` to rebuild the package from scratch).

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
  by every project like the rest of the package. They get npm's environment
  (`npm_lifecycle_event`, `npm_package_name`, `npm_package_version`, `INIT_CWD`) and a
  `PATH` that starts with the package's `node_modules/.bin`. Pass `--ignore-scripts`
  (or set `NETC_IGNORE_SCRIPTS`) to skip them: the store records that the scripts have
  not run, so a later install without the flag runs them then.
* `netc install` also runs the project's own `preinstall` and `postinstall` scripts from
  `netc.json`; `netc add` runs `postinstall` after linking.
* The store is per machine, not per drive: a USB stick moved to a different computer
  will reuse that computer's store, and install anything missing there.
* Two netc processes can safely install at the same time: each store entry is guarded
  by an OS file lock (`flock` on Unix, `LockFileEx` on Windows) while it is built, and
  the kernel releases that lock when the process dies. The lock files stay in `locks\`;
  deleting them would let two processes lock different files of the same name.
* An entry is extracted, linked and built in `tmp\` and only moved into `packages\`
  once it is complete, so an interrupted install never leaves a half-written package
  behind for another project to link to.
