# Getting started

Install the CLI using [installation](installation.md). This tutorial is offline:
it needs no npm package, account, credential or delegated cgroup. Create a new
empty directory and save this as `hello.ts`:

```ts
export default function (args: { name: string }) {
  console.log("running hello");
  return { greeting: `Hello, ${args.name}!` };
}
```

```sh
sugarbun run hello.ts --args '{"name":"Ada"}'
# stdout: {"greeting":"Hello, Ada!"}
# stderr: running hello
```

The default export receives one JSON value. Its return value becomes JSON on
stdout without a trailing newline. Console output goes to stderr. Returning
`undefined` becomes `null`; throwing or returning a non-JSON value fails the run.
Promises are awaited until completion or the deadline.

## Deny by default, then grant

```sh
sugarbun eval 'fetch("https://example.com")'
# fails: example.com was not granted; no HTTP request is authorized
SUGARBUN_DEMO=hello sugarbun eval 'sugarbun.env.get("SUGARBUN_DEMO")' --allow-env=SUGARBUN_DEMO
# stdout: "hello"
```

Without the environment grant, the value is missing (`undefined`, serialized as
`null`). Grants are explicit host policy. They can appear before or after the
file. A bare `--allow-net` or `--allow-env` grants nothing and is rejected. See
[permissions](guides/permissions.md) before granting network or files.

## Prepare once, run again

```sh
sugarbun check hello.ts
# stderr includes: ok: hello.ts
sugarbun bundle hello.ts -o hello.sugar
# prints SHA-256 followed by the output path
sugarbun run hello.sugar --args '{"name":"Ada"}'
# stdout: {"greeting":"Hello, Ada!"}
```

`check` checks bundling and runtime compatibility; it is not TypeScript type
checking. The `.sugar` file contains JavaScript source and metadata, not machine
code. It carries no permissions. Signing, storing and verifying it are the
host's responsibility. See [artifacts](reference/artifacts.md).

## Next steps

Use `sugarbun help run`, `sugarbun help permissions`, or `sugarbun help topics`
without internet access. Continue with [Python](guides/python.md),
[toolkits](guides/toolkits.md), [workers](guides/workers.md),
[host callbacks](guides/host-calls.md), or [npm](guides/npm.md).
