# bundle

Usage: sugarbun bundle ENTRY -o OUTPUT [--toolkit] [--name FILE] [--module NAME=FILE]

Prepare source without evaluating it. ENTRY may be - for stdin; --name defaults to toolkit.ts for stdin. OUTPUT may be - for artifact bytes on stdout. --toolkit extracts named tool metadata. No grants apply.

```sh
sugarbun bundle hello.ts -o hello.sugar
sugarbun bundle math.ts --toolkit -o math.sugar
```

See [CLI flags and exit codes](../cli.md), [permissions](../../guides/permissions.md),
and [getting started](../../getting-started.md) for complete files and limits.
