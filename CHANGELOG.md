# Changelog and compatibility

Repository docs describe their source revision. `sugarbun help` embeds the docs
at build time; use its printed version with `sugarbun --version` and `info` when
reporting problems. Main may have unreleased behavior even while its manifest
still contains the previous prerelease version.

## 0.2.0 — unreleased

This is the stable release of the v0.1.0-rc.4 tag (15 December 2026, 6f1b222).
It has not been tagged or published by this change. Behavior matches that
candidate, including host-call bytes and streams, `--allow-write` and C ABI 6.
Consult the release inventory for available artifacts.

- Cargo, the Git tag, Python metadata and Python filenames all use `0.2.0`.
  Deploy the CLI and binding from the same release.

## 0.1.0-rc.4 — tagged 15 December 2026

This version adds bytes and streams for host calls to the 0.1.0-rc.3 tag
(14 December 2026). Its tag is 6f1b222; consult the release inventory for
available artifacts.

- Host calls carry bytes. `sugarbun.hostCall(name, payload, bytes)` attaches
  a `Uint8Array`, `ArrayBuffer` or typed array, and the new
  `sugarbun.hostCallBytes` resolves with `{ value, bytes }` when the host
  answers with bytes; JSON and bytes together fit `--max-body-mb`. The new
  `sugarbun.hostStream(name, payload)` gives a `writable`, a `readable` and a
  `result` for data past the body cap, in 64 KiB chunks with four chunks of
  credit per direction. Python handlers take a third `data` parameter and
  return `HostAnswer(value, data)`; `Worker.call(host_stream=...)` serves
  streams through `HostStream`. Rust adds `HostHandler::call_bytes` and
  `stream`, `HostReply::send_bytes`, `HostStream`, and
  `HostExecutor::with_bytes`/`with_streams`. `serve` carries both as base64
  lines. Existing JSON host calls and handlers are unchanged; hosts that do
  not opt in refuse bytes and streams. The C ABI does not deliver them yet.
  A call may open at most two streams. Stream handlers do not use the eight
  host-call slots: each warm worker has two stream slots of its own, held
  until the handler returns, so a guest that leaves streams open delays only
  its own worker's streams. Cancelling the readable side or aborting the
  writable side ends both directions. The parent refuses an
  oversized body on a message whose body size the protocol fixes (a stream
  chunk, credit or end) before allocating it, and caps the body bytes
  waiting in each warm worker's event queue.
  New example: [onnx-squeezenet](examples/onnx-squeezenet/README.md).

## 0.1.0-rc.3 — tagged 14 December 2026

This version adds file writes to the 0.1.0-rc.2 tag (2 December 2026). Its tag
predates host-call bytes and streams; consult the release inventory for
available artifacts.

- New `--allow-write=PATH[,PATH...]` grant with parent-brokered
  `sugarbun.writeText`, `writeBytes`, `appendText`, `appendBytes`,
  `insertLines` (also needs `--allow-read`), `mkdir`, `remove` and `rename`.
  Grants name a directory or a single file. Broad grants are refused: `/`,
  one-level paths, home, system trees, parents of the working directory, and
  whole disks or other users' trees (`/Volumes/NAME`, `/mnt/NAME`,
  `/home/USER`). Symlinks below a grant are never followed, and the worker's
  kernel confinement is unchanged. New files are 0644 and directories 0755.
  Overwrite needs write access to the file itself and drops setuid/setgid.
  Write paths are capped at 64 levels below their grant, and a recursive
  remove never crosses a mount point. Each run may make 1024 write operations
  (a recursive `mkdir` counts each directory it creates) and write
  `--max-write-mb` MiB (default 16). Available as `allow_write` in `serve`,
  `allow_write`/`max_write_mb` in Python, and `write_prefixes`/`max_write_mb`
  in the C ABI, whose version is now 6.

## 0.1.0-rc.2 — tagged 2 December 2026

This version identifies the open-source readiness candidate. Its tag predates
file writes; consult the release inventory for available artifacts. RC1's tag and bytes are preserved, but its release is now a draft
and is withdrawn from distribution ahead of the public launch.

- `sugarbun help` now provides version-matched offline command and topic guides.
  The rewritten quickstart, API references and packaged docs have executable
  examples and link checks.
- Linux workers default to strict seccomp, network-namespace and Landlock
  confinement. A host without the required features fails before guest execution.
  Nono now installs the Linux filesystem policy; the existing seccomp and network
  namespace layers remain required. Follow the [setup guide](docs/guides/deployment.md).
- macOS workers now default to strict Nono/Seatbelt confinement. Seatbelt must
  install before guest execution; an already-sandboxed process cannot install this
  policy and fails closed. Use an unsandboxed launcher or explicitly opt out with
  `SUGARBUN_CONFINEMENT=compat` when worker OS confinement is not required.
  Compatibility mode provides no equivalent protection. macOS uses its own Seatbelt
  policy and does not gain Linux's seccomp, network namespace or Landlock layers;
  Android strict confinement remains unsupported.
- Source and artifact preparation still run in the calling process before the
  worker starts, outside worker limits; bound untrusted submissions yourself.
  See [deployment](docs/guides/deployment.md#preparation).
- DNS cancellation no longer waits indefinitely for the system resolver. File
  reads are brokered, bounded regular-file operations. Redirects remove
  authorization and cookies when the origin, including its port, changes.
- Owned Rust and Python host callbacks have bounded admission and discard late
  replies. Python synchronous callbacks run on background threads and must be
  thread-safe. Trusted host effects cannot be rolled back or forcibly preempted;
  borrowed Rust/C dispatch remains cooperative. See the
  [callback contract](docs/guides/host-calls.md).
- Stateful Python workers and default-export warm bundles are available after
  RC1. Keep one trusted session per worker and respawn across trust boundaries.
- Source Python installs now build the bundled CLI; wheels provide `sugarbun`
  and `python -m sugarbun`. Linux wheels honestly use `linux_*` tags and require
  distro JavaScriptCore. Native macOS wheels use the system framework. Install
  artifacts built for the target platform and keep the binding and CLI together.
- Release artifacts carry offline documentation, dependency notices and target
  inventories. Public Android binary promotion is blocked pending the recorded
  engine provenance and maintenance requirements.
- Four dependency advisories are fixed. Recurring advisory scans, bounded fuzz
  campaigns, native sanitizer tests, platform checks and exact-candidate artifact
  gates now support release review. These checks are not a security certification.

## 0.1.0-rc.1 — 2026-11-25

The initial GitHub prerelease contained CLI, Python and Android artifacts.
Its release was returned to draft on 2 December 2026: the original tag and
assets are preserved for maintainers, but are no longer offered for download.
Android engine provenance and redistribution remain unresolved, and the RC1
Linux wheel tags do not reflect the external JavaScriptCore dependency.
It does not include later stateful Python APIs or bundled help. Do not use main's
installation/platform claims as evidence about those original artifacts.

## Upgrade contract

This project is pre-1.0. CLI flags, Python signatures and the C ABI may change
between prereleases; no silent compatibility or backport promise is made.
Release notes must identify behavior changes and migration steps. Deploy the
CLI and binding from the same release, and verify both versions after install.

- Rust/Cargo and the candidate Git tag use `0.1.0-rc.2` / `v0.1.0-rc.2`; Python metadata and filenames normalize this to `0.1.0rc2`. The tag is created only during an approved release.
- C callers compare the generated header's `SUGARBUN_ABI_VERSION` (currently 6) to `sugarbun_abi_version()` and rebuild on mismatch.
- Artifact format 1 rejects unknown formats, but recorded producer version and engine target are not compatibility enforcement. Retest stored artifacts on each target engine.
- The serve JSON-lines protocol is internal and version-coupled. Upgrade clients with the CLI.
- Worker timeouts/crashes require respawn; retries of operations with side effects need application idempotency.

Before rollout, run the new installed CLI's offline help and quickstart, the
Python integration and representative saved artifacts. Preserve the old
artifacts/binaries for rollback. Do not overwrite an already published version;
withdraw a broken package/release and publish a new version with migration notes.
