# CLI reference

`--help` is the concise flag reference. `help COMMAND` gives command examples;
`help TOPIC` gives the bundled guides. Both terminal and redirected output are
plain text with no pager, network request, ANSI escape sequence or checkout
lookup. `help topics` lists the exact available names. Unknown topics and extra
arguments fail with exit 2 and leave stdout empty.

Commands: [run](commands/run.md), [eval](commands/eval.md),
[bundle](commands/bundle.md), [inspect](commands/inspect.md),
[check](commands/check.md), [serve](commands/serve.md), [info](commands/info.md).
The canonical [usage and flag defaults](cli-usage.txt) also ship as `--help`.
Flags may precede or follow the file. Use `--flag=value` or `--flag value`, except
grants require `--allow-*=value`; repeat grants or use comma-separated lists.

## Limits and units

Use `--` after options to pass a literal source expression or filename that
starts with a dash: `sugarbun eval -- -1` or `sugarbun run -- -tool.ts`.
Arguments after `--` are positional inputs, so put options before it.

| Option | Default | Accepted values |
| --- | --- | --- |
| `--memory-mb` | 128 | integer MiB, at least 16 |
| `--cpu` | 1 | integer CPUs, at least 1 |
| `--timeout-s` | 30 | positive finite seconds, at most 86400 |
| `--max-body-mb` | 1 | integer MiB, 1–1024 |
| `--max-write-mb` | 16 | integer MiB written through `--allow-write` per run (per call on a warm worker), 1–1024 |
| `--max-stdout-bytes` | 1048576 | integer bytes, at least 16 |
| `--max-stderr-bytes` | 1048576 | integer bytes, at least 16 |

Limits apply to run/eval and serve. Serve's per-call timeout comes from each
call request. `--stateful` applies only to serve. See
[deployment](../guides/deployment.md) for cgroup/watchdog differences.
`--args` applies to run, not eval. `--export` selects a named toolkit function.
`--module` supplies virtual modules for bundle/inspect/run with an export.
`--toolkit`, `--name` and `-o` belong to preparation commands where applicable.

## Output and exits

Run/eval stdout is JSON with no trailing newline; console and errors use stderr.
Inspect/info stdout is JSON plus newline. Check writes diagnostics to stderr.
Bundle writes hash/path on stdout, or artifact bytes when `-o -` (hash on stderr).
Serve reserves stdout for JSON lines; guest logs are in its result messages.

| Exit | Meaning |
| --- | --- |
| 0 | success |
| 1 | guest exception, non-JSON result, or unsettled promise |
| 2 | invalid command, flags, grants or arguments |
| 3 | preparation/compatibility error; inspect may still emit diagnostics JSON |
| 4 | resource/output limit |
| 5 | sandbox setup or worker failure |
| 128 + signal | interrupted CLI (SIGINT 130, SIGTERM 143, SIGHUP 129) |

Signals terminate and reap workers. Guest deadlines differ from callback side
effects and source preparation; see [host calls](../guides/host-calls.md).
