# serve

Usage: sugarbun serve [LIMITS] [--stateful]

Start a worker controlled by JSON lines on stdin/stdout. Grants and arguments come with load/call requests. The default is a fresh context per call; --stateful retains module state. Use the Python worker API unless maintaining a version-pinned protocol integration. Close stdin to clean up.

```sh
sugarbun serve --memory-mb=128
```

See [CLI flags and exit codes](../cli.md), [permissions](../../guides/permissions.md),
and [getting started](../../getting-started.md) for complete files and limits.
