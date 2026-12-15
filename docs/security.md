# Security model

SugarBun separates guest JavaScript from a trusted host. On Linux/macOS the
host prepares a module, starts a worker process, passes explicit grants and
terminates it on resource/deadline failures. Preparation, network proxying,
file brokering and application callbacks are separate trust boundaries.
No sandbox is a guarantee against every native-engine, kernel or policy bug.

[View the Linux strict boundary diagram](assets/diagrams/linux-strict.png) for a
visual summary. The platform matrix and policy details below remain authoritative.

## Platform and mode matrix

| Mode | Process boundary | Kernel filesystem/network/syscall policy | Resource enforcement |
| --- | --- | --- | --- |
| Linux strict (default) | separate worker | Landlock ABI >=3, empty network namespace, seccomp BPF | cgroup v2 when delegated; otherwise memory watchdog and one-shot CPU-time rlimit |
| Linux/macOS compatibility (explicit) | separate worker | all worker kernel layers disabled | same resource selection; API grants still checked |
| macOS strict (default) | separate worker | Nono Seatbelt filesystem, network, process and IPC restrictions | memory watchdog, one-shot CPU-time rlimit, wall deadline |
| Android shared library | in host process | no worker confinement; grants not enforced | engine-specific timeout; no verified hard heap cap |

Linux strict needs an enabled Landlock LSM with ABI at least 3 (normally Linux
6.2+), seccomp filters, and permitted user/network namespaces on x86_64/aarch64.
Kernel version alone is insufficient: container policy or disabled LSMs can
prevent setup. Strict setup fails before guest code when a required layer is
unavailable. `sugarbun info` probes capabilities in a disposable child and
reports confinement alongside resource mode; it does not confine your host.
A successful strict probe reports mode=strict, supported=true, available=true
and error=null. Linux reports seccomp/network_namespace/landlock=true and
seatbelt=false. macOS reports seatbelt=true and those Linux-only fields false.
Compatibility mode reports all protection booleans false; Android reports
unsupported. The real-install probe runs in a disposable child with a five-second
deadline; a version check alone is not sufficient evidence.

`SUGARBUN_CONFINEMENT=compat` explicitly disables the selected platform's worker kernel policy.
There is no silent downgrade. Use it only with a deliberate outer isolation
policy or trusted code, and record that choice in deployment configuration.
It does not turn off API permission checks. Do not label a compatibility-mode
run as kernel-confined. macOS strict requires a successful Seatbelt installation.
An already-sandboxed process cannot install this profile and fails closed; there
is no automatic assumption that an outer sandbox provides equivalent protection.

## Linux worker policy

The worker's network namespace has no usable external interface. Seccomp
restricts native syscalls, including direct socket/connect attempts, and
Nono constructs the Landlock filesystem policy. SugarBun uses its prepared raw
apply path so every selected rule must install, rather than accepting partial
enforcement, and requires ABI >=3 for REFER/TRUNCATE protection. Nono's Read
capability also grants Execute: a second empty execute allowlist removes that
authority. The existing seccomp filter and empty network namespace remain in
place; Nono's TCP policy alone would not replace those layers.
Landlock permanently denies arbitrary filesystem reads and writes after startup.
JavaScriptCore/glibc retain exact read-only access to /dev/urandom and the
worker's own /proc/self/maps inode; filesystem metadata operations also remain
available. A native escape can observe these runtime resources, so this is not
a claim of zero filesystem visibility. These layers
apply to one-shot and warm workers and do not wrap the Python/C/Rust host.
JavaScriptCore needs some native operations and executable memory; this is a
specific filter/ruleset, not a claim that native code can do nothing.

File reads and fetches are brokered by the parent. Immutable worker restrictions
therefore stay in place as warm calls replace grants, including in stateful
mode. The host remains a trusted deputy: a bug in request validation can still
expose host resources. Native syscall negative tests exercise the kernel
boundary; merely observing absent JavaScript APIs would not prove it.

## macOS worker policy

Nono 0.82.0 builds and installs a Seatbelt deny-default profile before JSC starts.
The worker can read only the exact `/dev/urandom` runtime resource; it cannot
write files, create processes, execute binaries, resolve Mach services, create
named shared memory, or use direct network connections, including DNS. Explicit
rules remove Nono's broader default fork, IPC, TTY and Mach permissions. Specific
shared-memory operations and the runtime-file execute/ioctl grants have explicit
denies; a wildcard deny alone does not override all narrower grants.

Seatbelt can allow allocation of a socket while denying its connect/bind/use.
It is not a seccomp syscall allowlist or a Linux network namespace. Runtime
metadata/sysctl reads, current-process operations and executable JIT memory
remain available. The read-only runtime capability does not grant binary
execution. No sandbox extensions or dynamic OS-level grant expansion are used.

On both platforms startup closes inherited descriptors above the private
protocol channel before installing the policy. Native probes exercise direct
file/network/process/IPC calls and inherited descriptor closure, with JSC,
WebAssembly and threads as positive controls. The trusted parent retains its own
filesystem/network authority and brokers per-call grants. Warm in-flight read
semantics below remain unchanged; an OS policy cannot revoke data already read.

## Network

Guest `fetch` sends a request to the parent; it does not open its own socket.
The parent requires an exact allowed hostname/port, permits HTTPS only, checks
redirect destinations again, and rejects loopback/private/link-local/metadata
addresses unless explicitly permitted. A bare hostname selects port 443.
`--allow-private-host` is a narrow exception for an already-granted hostname;
`--allow-private-net` is a broad lab/testing override. `--ca-cert` adds trust
roots but grants no destination. See [permissions](guides/permissions.md).

Request and response bodies are capped (default 1 MiB each). Responses are
buffered before exposure as a ReadableStream; this is not incremental network
streaming. Cross-origin redirects strip Authorization and Cookie, including a
port change on the same hostname. Hostname allowlists do not authorize HTTP
operations: an allowed service can accept uploads, writes and secret data.

Fetch concurrency is bounded. System DNS lookups may outlive cancellation
because the platform resolver cannot be forcibly interrupted; process-wide
admission bounds outstanding resolver work and fails closed on saturation.
Guest/request cleanup must not wait indefinitely for the resolver. Host
services still need admission limits across calls and their own outbound policy.

## Environment

The worker environment is cleared, then sets fixed HOME=/nonexistent and the
internal SUGARBUN_CONFINEMENT mode. HOME prevents engine discovery of the host
user's home directory; it is not a guest grant.
Granted environment values are delivered explicitly to `sugarbun.env.get`;
there is no Node process.env or Deno.env. An ungranted variable is missing.
A value once returned to stateful code may remain in its memory after a later
grant is removed. Do not use grant revocation as secret erasure.

## Files and preparation

`readText` and `readBytes` are synchronous guest APIs backed by parent-mediated
regular-file reads. Paths must stay under explicit granted prefixes. Symlink
escapes, special files/devices/FIFOs and proc/sys/debug/trace/security filesystem
reads are refused even with grants. Linux accepts ext, tmpfs, ramfs, overlay,
XFS, Btrfs, ZFS, F2FS, EROFS and SquashFS; macOS accepts APFS, HFS and tmpfs.
Network/FUSE and unrecognized filesystems are rejected. On macOS, opening
precedes the file-type check, so granted directories must not be writable by
untrusted actors able to create device nodes. Reads use the body cap (default 1 MiB).
There is no directory listing API.

At most eight file-read tasks are admitted process-wide, with no unbounded
queue. A blocked filesystem read can retain its slot until the OS returns;
the caller can time out, and saturation fails closed. Even a rejected remote
path may stall during path resolution before filesystem validation. This is a
host admission bound, not a claim that arbitrary kernel I/O can be interrupted.

## File writes

`--allow-write` does not change the worker's kernel policy: Landlock and
Seatbelt still deny it every filesystem write. Each write is a request to the
parent, which checks the grant and performs it as its own user, so OS
permissions, read-only mounts and quotas still apply. Overwrite and
`insertLines` replace a file by renaming a temp file over it, which the
kernel allows with only directory write access, so the parent first opens
the existing file for writing (without truncating it): a read-only,
immutable or append-only file is refused as an in-place write would be. Grants are canonicalized
when they are set up; broad grants (`/`, one-level paths, home and its parents,
parents of the working directory, system trees, the executable's directory and
unsupported filesystems, plus whole disks and other users' trees such as
`/Volumes/NAME` and `/home/USER`) are refused. The home check uses both
`$HOME` and the password database, so an unset `$HOME` does not disable it.

The parent opens the grant by walking from `/` with `O_NOFOLLOW`, then each
directory below it relative to its open parent, and performs the final
operation with an `*at` call on that pinned directory. `..` and every symlink
below a grant are refused; `remove` deletes a symlink itself, never its target.
A path may reach a grant through a symlink *above* it (macOS `/tmp`), because
only a prefix that resolves exactly to a grant is accepted that way. Paths are
capped at 4096 bytes and 64 levels below their grant, and a recursive `mkdir`
pays one write operation per directory it creates, so one call cannot create
more than the run's 1024-operation budget or a tree too deep to remove. A
recursive remove never crosses into another mount (compared by mount ID where
Linux reports one, otherwise by device), so a bind mount or disk mounted
inside a grant is left alone.
New files are created with `O_EXCL`; overwrite and `insertLines` write a temp
file and rename it over the target, so readers never see a partial file and a
hard link to the old inode (perhaps outside the grant) keeps its contents.
Append writes in place and therefore refuses files with more than one hard
link; another local process could still add a link after that check. On Linux,
existing files are checked through an `O_PATH` descriptor before being opened;
on macOS, as for reads, the non-blocking open precedes the type check.

Residual risks: a write admitted before the call deadline can finish after it
(the reply is dropped); a write already in progress cannot be cancelled. If the
parent is killed during overwrite or `insertLines`, a hidden
`.NAME.sugarbun-*` temp file can remain. Overwrite keeps the read, write and
execute bits but drops setuid, setgid and sticky, and does not keep ownership
when the parent does not own the file. Concurrent writers are
last-writer-wins; there is no locking. A recursive remove that exhausts the
operation budget (1024 per run) can leave a partially removed tree. Writes
share the eight-task file admission bound with reads; each run also has a byte
budget (`--max-write-mb`, default 16 MiB). Warm-call write-grant replacement,
like reads, governs subsequent admissions only.

Warm-call read-grant replacement applies only to subsequent broker admissions.
Already admitted reads retain their admission-time prefix snapshot; previously
delivered bytes cannot be revoked. Successful call completion does not drain or
cancel admitted reads. A native-compromised worker can forge an early result and
receive an earlier read reply during a later call, after grants have changed.
The old deadline suppresses a reply before it takes the writer lock, but a write
already waiting for that lock can finish later. Timeout/error teardown closes
the socket. Synchronous guest-JavaScript grant-replacement tests do not prove
call-lifetime isolation against arbitrary native worker behavior. Close and
respawn workers across untrusted callers instead of relying on grant revocation.

Preparation reads installed JS/TS/JSON sources beneath a project root. The
root is the nearest package.json ancestor below home/root, or the entry's
parent. Symlinks and relative imports must remain inside it. npm installation
is outside this boundary and is performed by the user. Lockfile policy does
not authenticate the installed tree. Use a narrow staging directory, verify
provenance and bound submissions before accepting them.

Preparation runs in the calling process before the worker starts, so worker
caps and guest timeout_s do not cover it, and timeout_s is not a total
end-to-end request deadline. Artifact validation, bundling and source maps
consume host resources. Bound submission sizes and module counts yourself and
prepare untrusted submissions in a process you can limit; see
[deployment](guides/deployment.md#preparation).

## Memory, CPU and time

### Linux worker

When `SUGARBUN_CGROUP` names a delegated cgroup v2 directory, the supervisor
creates a worker leaf, sets memory.max and cpu.max, and removes it after reaping.
The host belongs in a sibling, not the leaf. Set-but-invalid configuration is
an error. When unset, memory uses a polling watchdog; one-shot workers also use
RLIMIT_CPU. The fallback has no CPU bandwidth cap and can overshoot memory
between polls. `info` reports `cgroup` or `watchdog` independently of confinement.

### macOS worker

Memory is a parent watchdog polling the worker's physical footprint. Bursts can
overshoot before termination. CPU time uses an rlimit for one-shot workers;
wall time is a process-group kill. There is no hard cgroup-equivalent memory
claim. JavaScriptCore's large virtual reservations make RLIMIT_AS unsuitable.

### Android shared library

JavaScript runs on the calling thread inside the host. A native crash or tight
loop can affect the host. The historical jsc-android heap option was recorded
without enforcement; no reliable hard heap bound is claimed. See
[Android](android.md) for engine provenance and publication restrictions.

### Both worker platforms

Per-call wall time is enforced outside JavaScriptCore. Warm workers retain
process-lifetime memory/CPU policy and do not accumulate the one-shot CPU-time
rlimit across calls. The supervisor kills/reaps the worker on timeout/crash.
SIGINT, SIGTERM and SIGHUP cause group termination and cleanup. Closing the
control channel ends the worker; Linux also uses a parent-death signal.

Stdout defaults to a 1 MiB result cap; excess fails the run. Stderr retains a
bounded head and tail with a truncation marker. Limits are independent of
process isolation. A timeout cannot undo external effects already initiated.

### Why this is a second process

Putting memory caps or a kill policy on an in-process JavaScript engine would
also cap or kill the embedding application. Linux/macOS keep the engine in a
worker so the host can enforce termination. An outer service/container/microVM
adds another independent boundary around both host and guest.

## Embedding into Python and C

Python run/Context and C run/eval use workers on Linux/macOS. Matching CLI and
binding versions matter. The host owns concurrency: there is no implicit pool,
queue or tenant scheduler. Async cancellation terminates the worker; trusted
host callback work requires its own deadlines and cooperative cancellation.
A synchronous callback may finish after the guest deadline. See
[authorized host operations](guides/host-calls.md) and [C ownership](reference/c-abi.md).

## Warm workers

By default each call creates a fresh JavaScript context. A native escape could
still affect the reused process; fresh context is not fresh OS process.
`stateful=True` / `--stateful` retains the context, module state and globals.
Use one trusted session per worker and respawn across untrusted callers.

A worker binds to one bundle hash. Load grants are defaults; missing call
overrides inherit, present values replace (empty lists revoke). Metadata grants
nothing. State may retain data obtained under previous grants. Immutable kernel
policy does not widen for new grants; file-broker validation uses grants at
admission, with the in-flight read limitations described above.
Timeout/OOM/crash/protocol failures make the worker unusable. Ordinary guest
exceptions generally fail only that call. Always close/reap handles.

## Residual risks and host obligations

- Native engine, Rust unsafe/FFI, kernel and broker bugs remain security-relevant. Linux and macOS use different kernel policies; compatibility mode disables the worker policy.
- Confinement does not authorize callback operations, authenticate submissions, sign artifacts, schedule tenants or sanitize returned data.
- Update Linux JavaScriptCore through distro packages and macOS through OS updates. SugarBun dependency scans do not update the system engine.
- Bound source/artifact/argument sizes, request queues and concurrency at the service boundary. Kernel/guest limits do not cap every host allocation.
- Host-call bytes and host streams deliver guest-chosen data to host code, outside the worker's sandbox and memory cap. Parse it as hostile input: accept only the formats you need and check declared sizes before decoding. A guest can keep a host stream (and its handler) open until the call's deadline; at most two per call. Stream handlers hold two slots per worker in `HostExecutor` and Python, apart from the eight process-wide host-call slots, so one guest's open streams cannot refuse other workers' streams or host calls.
- The parent buffers a bounded number of frames from each warm worker (sixteen full frames' worth of bodies plus stream chunks). A worker that sends more without the parent reading them is killed. That buffer is host memory, so it counts against the host, not the worker, for each worker you keep.
- Minimize grants and retained secrets. Host callbacks can bypass guest permissions and must enforce session/operation/payload policy.
- Use independent outer isolation for hostile workloads and test direct native denial on the actual deployment host.

## Reporting a vulnerability

Follow [SECURITY.md](../SECURITY.md). Private intake must be verified by the
release owner; do not publish exploit details if the form is unavailable.
