# Design: `--allow-write`

Status: draft, not implemented. Nothing here is decided until it lands in
`docs/decisions.md`.

## Goal

Let a tool write files under a directory the caller names, with the same
default-deny shape as `--allow-read`. Today `sugarbun.readText` and
`sugarbun.readBytes` are the only file APIs, and the docs say "no write flag in
the first cut".

Non-goals: delete, rename, `mkdir`, directory listing, append streams, file
watching, permission/mode changes. Each is a separate grant decision.

## CLI and API surface

```bash
sugarbun run report.ts --allow-read=./data --allow-write=./out
```

- `--allow-write=PATH[,PATH...]`, comma-separated or repeated, before or after
  the file. Same parsing as `--allow-read`.
- Bare `--allow-write` is a usage error. A prefix that does not exist is a
  usage error (it is canonicalized at startup, like read prefixes).
- Write does **not** imply read. A tool that wants to read back what it wrote
  needs `--allow-read` for that path too. This matches Deno and keeps the
  grants independent.
- Deno compatibility: `deno run --allow-write=./out tool.ts` maps to
  `sugarbun run tool.ts --allow-write=./out`. Add a row to the table in
  `docs/getting-started.md`.

Guest API, next to `readText` / `readBytes` in `worker/prelude.js`:

```ts
sugarbun.writeText(path: string, data: string): void
sugarbun.writeBytes(path: string, data: Uint8Array | ArrayBuffer): void
```

- Whole-file, synchronous from the guest's point of view, like the read calls.
- Creates the file or replaces it. No append in the first cut; a tool that
  wants to append reads, concatenates and rewrites (needs both grants).
- Returns `undefined`. Errors throw `PermissionDenied`, `NotFound` (parent
  directory missing), `TypeError` (target is a directory, bad argument type),
  `QuotaExceededError` (size cap), or `Error` (I/O failure), matching the
  existing read error names.

## Grants plumbing

Mirror `read_prefixes` everywhere it appears:

| Place | Change |
|---|---|
| `crates/sugarbun/src/permissions.rs` | `Grants::write_prefixes`, `GrantOverrides::write_prefixes`, `canonical_write_prefixes`, new `check_write` |
| `crates/sugarbun-cli/src/main.rs` | parse `--allow-write`, add to `--help` |
| `crates/sugarbun-cli/src/serve.rs` | `allow_write` in `load` and per-call overrides, with the same unset-versus-empty rule as the other grants |
| `crates/sugarbun/src/worker/mod.rs` | `writeText`, `writeBytes` host functions; carry `write_prefixes` in worker state |
| `crates/sugarbun/src/worker/prelude.js` | expose on the `sugarbun` global |
| `bindings/python` | `allow_write` on `run`, `Worker`, `AsyncWorker`; pass `--allow-write` in `lib.rs` |
| `crates/sugarbun-ffi` | `write_prefixes` in the C grants struct, header, ABI test. This is an ABI change, so bump accordingly |
| `crates/sugarbun/src/embed.rs`, Android | in-process embed does not enforce grants and does not install the read calls; it must not install the write calls either |

## Path check (the hard part)

`check_read` canonicalizes the full path, which needs the file to exist. A
write target usually does not exist yet, so `check_write` works on the parent:

1. Reject empty paths and paths containing NUL.
2. Split into `parent` and `name`. Reject `name` of `.`, `..`, or empty
   (trailing slash). Relative paths resolve against the current directory.
3. Canonicalize `parent` (follows every symlink and `..`). If that fails,
   return `NotFound` when the lexical path is under a grant and
   `PermissionDenied` otherwise, so the error does not reveal whether paths
   outside the grant exist. This is the same rule `check_read` uses.
4. Require the canonical parent to be under a canonical write prefix
   (`starts_with` on components, not string prefix, so `/out` does not match
   `/out-evil`).
5. Inspect the final component with `symlink_metadata`:
   - symlink: refuse, even if it points inside the grant. A guest cannot
     create symlinks, so a symlink there came from outside and refusing is
     the safe default.
   - directory: `TypeError`.
   - anything other than a regular file or nothing (FIFO, device, socket):
     refuse. Opening a FIFO for write can block the worker and a device node
     can do worse.
6. Return `(canonical_parent, name)`.

### Race between check and open

The guest has no way to create symlinks or move directories, so the only
attacker is another process on the machine racing the check. Cheap hardening
that does not need a sandbox:

- Open the canonical parent directory first, then create the file relative to
  that fd with `openat`, `O_NOFOLLOW`, `O_CLOEXEC`. A swapped symlink in the
  last component then fails instead of being followed.
- Write to a temporary file in the same directory (`O_CREAT | O_EXCL`, random
  name, mode `0600` before any permission widening) and `rename` over the
  target. This makes the replace atomic and means a failed or killed run never
  leaves a half-written target.
- After the write, `fstat` the temp file and confirm it is a regular file on
  the same device as the parent before the rename.

An intermediate directory swapped for a symlink between step 3 and the
`openat` is only closed by opening the parent fd first and checking *that fd*
(`fcntl(F_GETPATH)` on macOS, `/proc/self/fd/N` on Linux) is still under the
prefix. The follow-up OS sandbox in `docs/security.md` (Landlock,
`sandbox-exec`) closes the rest. This design should ship with the fd-based
check, and note the remainder as a known limitation.

## Limits

Writes are the first guest operation that can fill a disk, so they need caps
that reads never did.

- `--max-write-mb=N`: total bytes one run may write across all calls, default
  small (suggest 16), hard ceiling like `MAX_BODY_MB_LIMIT`. Exceeding it
  throws `QuotaExceededError` before any bytes are written for that call.
- A per-call cap of the same size, so one call cannot exceed it in a single
  allocation.
- Count of distinct files created per run (suggest 256), to stop a tool from
  creating millions of empty files. Overwrites do not count.
- The existing wall clock and CPU caps still apply and kill the worker. The
  temp-file-and-rename approach means a kill mid-write leaves the old target
  intact, and leftover `.sugarbun-tmp-*` files are removed best effort by the
  parent when the worker exits.
- Warm workers: counters reset per call, since each call is a fresh context.

## macOS notes

- No new entitlement. The signed CLI is not App Sandboxed.
- Writes to TCC-protected locations (Desktop, Documents, Downloads, iCloud
  Drive, removable volumes, network shares) need the terminal or host app to
  have Files and Folders or Full Disk Access. When the OS denies it, surface
  the OS error text rather than a generic failure, and document it next to
  the read caveat.
- Case-insensitive APFS: prefix comparison happens on canonical paths, which
  the OS returns with the on-disk casing, so `--allow-write=./OUT` still
  covers `./out`. Add a test.
- `rename` across volumes fails with `EXDEV`; the temp file is always created
  in the target's own directory, so this cannot happen.

## Security properties to document in `docs/security.md`

- Write grant table row: `File write | Denied | --allow-write=<prefix> |
  sugarbun.writeText, sugarbun.writeBytes`.
- Guarantee: a guest can create or replace regular files, and only inside a
  granted prefix. It cannot follow or create symlinks, write outside the
  prefix with `..`, touch non-regular files, or exceed the size and file
  count caps.
- Residual risk: the worker still has the OS user's rights, so a bug in
  `check_write` is a sandbox bug with write impact, which is worse than the
  read equivalent. The OS sandbox follow-up should now be prioritized.
- Granting a prefix that contains executable or config locations
  (`~/.ssh`, `~/Library/LaunchAgents`, a shell rc file's directory, a project
  root with `package.json` scripts, `.git/hooks`) lets a tool plant code that
  runs later. Document this, and refuse a grant that is `/`, `$HOME`, or a
  parent of `$HOME`, the same way the bundler refuses `$HOME` and `/` as a
  root.
- Interaction with the bundler: a granted write prefix that sits inside the
  project root lets a tool rewrite its own source or `node_modules` for the
  next run. Warn when a write prefix overlaps the bundle root, and consider
  rejecting an overlap with `node_modules`.

## Tests

Add to `crates/sugarbun-cli/tests/permissions.rs` and `confinement.rs`:

- default deny: no flag means `PermissionDenied`.
- write inside prefix works; content round-trips with `--allow-read` too.
- write does not imply read.
- `..` escape, absolute path outside prefix, and sibling-prefix name
  (`/out` vs `/out-evil`) all denied.
- symlink as final component (inside and outside the grant) refused.
- symlinked parent directory that leaves the grant refused.
- target is a directory, FIFO: refused.
- missing parent directory: `NotFound`; outside the grant: `PermissionDenied`
  with no existence leak.
- size cap, per-call cap, file-count cap.
- killed mid-write leaves the previous target unchanged.
- bare `--allow-write` and nonexistent prefix are usage errors.
- warm worker: load-time grant, per-call override to `[]` denies, `None` keeps.
- Python `allow_write`, FFI ABI, and in-process embed not exposing the calls.

## Rollout

1. Grants plumbing and `check_write` with unit tests, no guest API yet.
2. `writeText` / `writeBytes`, CLI flag, limits, integration tests.
3. Python and FFI bindings.
4. Docs: `getting-started.md` (replace the "no write flag" line), the Deno
   comparison table, `security.md`, `architecture.md`, `implementation.md`.

## Open questions

- Should `--allow-write` allow a path that is a *file* (exact file grant), or
  only directory prefixes like read? Exact-file grants are the tighter option
  for the common "write one result file" case.
- Append and `mkdir`: are they needed for the agent use cases, or is
  replace-whole-file enough for the first cut?
- Should the default `--max-write-mb` be 16, or smaller until the OS sandbox
  exists?
- Do we refuse the grant that overlaps the bundle root, or only warn?
