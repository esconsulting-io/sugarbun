# eval

Usage: sugarbun eval EXPRESSION [FLAGS]

Evaluate a JavaScript expression in a worker. No --args option. The expression result must be JSON-serializable. Grants and limits work as for run.

```sh
sugarbun eval '1 + 1'
# stdout: 2
```

See [CLI flags and exit codes](../cli.md), [permissions](../../guides/permissions.md),
and [getting started](../../getting-started.md) for complete files and limits.
