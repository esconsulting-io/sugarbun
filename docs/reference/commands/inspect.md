# inspect

Usage: sugarbun inspect FILE [--name FILE] [--module NAME]

Extract toolkit metadata and diagnostics without execution. FILE may be - for stdin; --name defaults to toolkit.ts. --module names a host-supplied virtual module. Exit 3 can still return diagnostics JSON: inspect the diagnostics field.

```sh
sugarbun inspect math.ts
```

See [CLI flags and exit codes](../cli.md), [permissions](../../guides/permissions.md),
and [getting started](../../getting-started.md) for complete files and limits.
