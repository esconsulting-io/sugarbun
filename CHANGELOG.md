# Changelog and compatibility

Repository docs describe their source revision. `sugarbun help` embeds the docs
at build time; use its printed version with `sugarbun --version` and `info` when
reporting problems. Main may have unreleased behavior even while its manifest
still contains the previous prerelease version.

## Unreleased

- Version-matched offline command/topic guides, API references and documentation checks.
- Stateful Python workers and default-export warm bundles are present after RC1; use one trusted session per stateful worker.
- Linux kernel confinement, bounded preparation/callback work and distribution fixes are being integrated for the next release; consult the exact candidate's security and installation pages.

## 0.1.0-rc.1 — 2026-11-25

The initial GitHub prerelease contains CLI, Python and Android artifacts. Its
source and assets are recorded on the
[release page](https://github.com/esconsulting-io/sugarbun/releases/tag/v0.1.0-rc.1).
It does not include later stateful Python APIs or bundled help. Do not use main's
installation/platform claims as evidence about those original artifacts.

## Upgrade contract

This project is pre-1.0. CLI flags, Python signatures and the C ABI may change
between prereleases; no silent compatibility or backport promise is made.
Release notes must identify behavior changes and migration steps. Deploy the
CLI and binding from the same release, and verify both versions after install.

- Rust/Cargo and Git tags use `0.1.0-rc.1` / `v0.1.0-rc.1`; Python metadata and filenames normalize this to `0.1.0rc1`.
- C callers compare the generated header's `SUGARBUN_ABI_VERSION` (currently 5) to `sugarbun_abi_version()` and rebuild on mismatch.
- Artifact format 1 rejects unknown formats, but recorded producer version and engine target are not compatibility enforcement. Retest stored artifacts on each target engine.
- The serve JSON-lines protocol is internal and version-coupled. Upgrade clients with the CLI.
- Worker timeouts/crashes require respawn; retries of operations with side effects need application idempotency.

Before rollout, run the new installed CLI's offline help and quickstart, the
Python integration and representative saved artifacts. Preserve the old
artifacts/binaries for rollback. Do not overwrite an already published version;
withdraw a broken package/release and publish a new version with migration notes.
