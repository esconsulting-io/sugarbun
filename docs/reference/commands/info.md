# info

Usage: sugarbun info

Report version, resource enforcement and available confinement on this host as JSON. This is a diagnostic probe, not a security certification. Cgroup and watchdog modes have different memory/CPU behavior.

```sh
sugarbun info
```

Linux strict reports `landlock`, `seccomp` and `network_namespace` true, with
`seatbelt` false. macOS strict reports `seatbelt` true and those Linux-only fields
false. Both require `available: true`. Explicit `SUGARBUN_CONFINEMENT=compat`
reports all protection flags false; Android reports unsupported. The probe
attempts the actual policy installation in a disposable child and fails after
five seconds, without restricting the calling application.

See [CLI flags and exit codes](../cli.md), [permissions](../../guides/permissions.md),
and [getting started](../../getting-started.md) for complete files and limits.
