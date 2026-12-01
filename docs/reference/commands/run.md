# run

Usage: sugarbun run FILE [FLAGS]

Invoke a default-export function from .ts, .js, .mjs, .cjs or .sugar. Source is prepared first; artifacts skip resolution. --args passes one JSON value. --export NAME selects a toolkit and expects an object keyed by parameter names.

```sh
sugarbun run hello.ts --args '{"name":"Ada"}'
sugarbun run math.ts --export add --args '{"a":2,"b":3}'
```

See [CLI flags and exit codes](../cli.md), [permissions](../../guides/permissions.md),
and [getting started](../../getting-started.md) for complete files and limits.
