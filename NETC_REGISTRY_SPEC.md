# netc-only Registry Spec

This spec describes how netc handles packages published exclusively for netc, distinct from the npm registry.

## Package Source in Manifest and Lockfile

A netc package is identified by `name@version` in `netc.json` dependencies. The lockfile (`netc-applock.json`) records:

- `integrity`: SHA-512 hash of the downloaded tarball
- `scripts`: BTreeMap of event name → reduced script path
- `provenance`: optional proof of origin

## Source in the Approval Key

When `netc approve-builds export` runs, the committed `netc.approvals.json` stores each decision under `name@version` keys. The entry contains:

- `integrity`: matches the lockfile
- `scripts`: fingerprint of the gated lifecycle scripts
- `events`: per-event decision status

These keys are sorted so two machines that decide the same thing write identical files.

## Name Clash Settlement

If a package name exists on both npm and as a netc-only package:

1. `netc add <name>` checks the lockfile first
2. If the lockfile has a netc-only entry, it is used
3. If the lockfile has an npm entry, netc asks the user to choose: `netc add --force-netc <name>`
4. The choice is recorded in `netc.json` under a `preferred_provenance` field

## Example

```json
// netc.json
{
  "dependencies": {
    "my-tool": "1.0.0"
  }
}
```

```json
// netc-applock.json
{
  "my-tool": {
    "integrity": "sha512-abc123...",
    "scripts": {
      "preinstall": "netc-script preinstall",
      "postinstall": "netc-script postinstall"
    }
  }
}
```

```json
// netc.approvals.json (committed)
{
  "my-tool@1.0.0": {
    "integrity": "sha512-abc123...",
    "scripts": {
      "preinstall": "approved",
      "postinstall": "approved"
    },
    "events": {}
  }
}