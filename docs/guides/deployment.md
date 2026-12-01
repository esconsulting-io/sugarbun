# Deployment

Start with `sugarbun --version`, `sugarbun info` and the
[security matrix](../security.md). Exercise both an allowed operation and a
denied one on the target host; a successful build alone does not prove the
kernel permits strict confinement.

Linux strict mode requires namespace, seccomp and Landlock support. Use a
kernel/container policy that permits those mechanisms. Compatibility mode is
an explicit reduction in isolation; it must not be selected silently by a
service launcher. macOS has a process boundary and watchdog, not the Linux
kernel policy. Android is for trusted in-process embedding.

## Linux user-namespace policy

A supported Linux host needs kernel 6.2+ with Landlock ABI >=3 enabled, seccomp
BPF, and permitted user/network namespaces. Ubuntu 24.04 can restrict user
namespace creation through AppArmor even when all kernel features exist.
Install prerequisites alone do not authorize the executable. Configure the
actual binary path and verify `info` before the first evaluation.

For an Ubuntu host whose administrator chooses `/usr/local/bin/sugarbun` as the
managed CLI, the following is a concrete per-executable AppArmor policy. Run
from the repository root after the release build. It changes system policy, so
an administrator should review the fixed path and manage updates to that binary.
Do not substitute a wildcard covering arbitrary user-writable executables.

```sh
sudo install -m 755 target/release/sugarbun /usr/local/bin/sugarbun
sudo tee /etc/apparmor.d/sugarbun-local >/dev/null <<'EOF'
abi <abi/4.0>,
include <tunables/global>
profile sugarbun-local /usr/local/bin/sugarbun flags=(unconfined) {
  userns,
}
EOF
sudo apparmor_parser -r /etc/apparmor.d/sugarbun-local
export PATH="/usr/local/bin:$PATH"
export SUGARBUN_CLI=/usr/local/bin/sugarbun
/usr/local/bin/sugarbun info
```

Require the confinement object to report `mode: "strict"`, `available: true`
and all three protection fields true before running:

```sh
/usr/local/bin/sugarbun eval '1 + 1'
# stdout: 2
```

This AppArmor profile authorizes namespace creation for that path; it is not
itself the worker filesystem/network restriction. SugarBun installs seccomp,
Landlock and its empty network namespace inside the worker. The trusted parent
stays outside those restrictions. A different install path, copied binary or
new deployment needs a corresponding policy decision; a wheel's internal binary
has a different path. Set `SUGARBUN_CLI` to the authorized matching CLI when
embedding. Do not disable a host-wide sysctl or pretend to be a GitHub runner
to invoke the CI-only helper. If `info` still reports unavailable, diagnose its
error and configure the host/container or choose a suitable VM; this quickstart
does not silently select compatibility mode.

## Resource and process ownership

A delegated cgroup v2 provides kernel memory accounting and CPU bandwidth caps
on Linux. `SUGARBUN_CGROUP` unset selects the watchdog fallback; set but invalid
fails setup. The watchdog can overshoot between polls. CPU bandwidth (`--cpu`)
is distinct from total CPU time and per-call wall time (`--timeout-s`). Warm
workers do not accumulate the one-shot CPU-time rlimit.

Keep the host outside each worker's cgroup leaf. The CLI handles SIGINT,
SIGTERM and SIGHUP by terminating and reaping workers. A worker also exits when
its control channel closes. Always close Python/C worker handles. Isolate
stateful workers by authenticated session and destroy them at session end.

## Host obligations

- Bound request arguments, source/artifact sizes, queue depth and concurrent workers before accepting submissions.
- Preparation has separate resource limits from guest execution; do not interpret timeout_s as a total HTTP request SLA.
- Authenticate artifact submitters and verify stored bytes/signatures yourself.
- Authorize host callback operations and enforce their own database/network deadlines.
- Keep Linux JavaScriptCore packages or macOS current with security updates.
- Avoid placing unrelated secrets/source beneath a submission's project root.
- Use an outer container/microVM and independent service limits for defense in depth against native/runtime bugs.

Results may contain sensitive data; log only what your application permits.
Capture version, info output, exit category and redacted diagnostics for bug
reports. Never publish tokens, input payloads or customer artifacts by default.
A release smoke check should execute the installed binary from outside the
checkout, including `help`, an offline result, a denied request and timeout.

## Preparation budget

The preparation helper has a 30-second deadline and 512 MiB RSS watchdog.
Linux additionally limits address space to 2 GiB and CPU time to 30 seconds.
Input source is capped at 8 MiB; artifacts at 32 MiB; module input is capped at
32 MiB aggregate and 1024 modules. At most two helpers run per embedding host.
These limits are separate from worker grants and timeout_s. Standalone Rust/C
bundle/inspect calls need the matching CLI selected with SUGARBUN_CLI; Rust can
use prepare::with_executable for a scoped override. Low-level SWC/artifact
constructors remain trusted-input primitives, not the public isolation boundary.
