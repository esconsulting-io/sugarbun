# SugarBun

<picture>
  <source media="(max-width: 600px) and (prefers-color-scheme: dark)" srcset="docs/assets/brand/hero-mobile-dark.png">
  <source media="(max-width: 600px)" srcset="docs/assets/brand/hero-mobile-light.png">
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/brand/hero-dark.png">
  <img src="docs/assets/brand/hero-light.png" alt="SugarBun by ES Consulting. A function in. JSON out. Run JavaScript and TypeScript with explicit access grants." width="1200">
</picture>

Run a JavaScript or TypeScript function and get JSON back. SugarBun is a Rust
host around JavaScriptCore, the JavaScript engine used by WebKit. It prepares
one module, calls its default export in a worker process on Linux/macOS, and
keeps console logs on stderr. Network, environment and file APIs require
explicit grants. It also supports named tool exports and reusable workers.

```ts
// hello.ts
export default function (args: { name: string }) {
  console.log("running hello");
  return { greeting: `Hello, ${args.name}!` };
}
```

```sh
sugarbun run hello.ts --args '{"name":"Ada"}'
# stdout: {"greeting":"Hello, Ada!"}
# stderr: running hello
sugarbun help getting-started
```

**Prerelease software.** These repository docs describe this source revision.
The existing [v0.1.0-rc.1 release](https://github.com/esconsulting-io/sugarbun/releases/tag/v0.1.0-rc.1)
predates some APIs on main, including stateful Python workers and bundled help.
Use `sugarbun --version` and the documentation shipped with your binary.
See [changes and compatibility](CHANGELOG.md).

## Install and learn

Start with [installation](docs/installation.md) for complete Linux/macOS source
setup, release assets, Python installation, and platform limitations. Then use
the [offline quickstart](docs/getting-started.md). No API key or network request
is needed for the first result. `sugarbun help` and `sugarbun help permissions`
work without internet access or a source checkout.

- [Python guide](docs/guides/python.md) and [API reference](docs/reference/python.md)
- [Toolkits](docs/guides/toolkits.md), [workers](docs/guides/workers.md), [host callbacks](docs/guides/host-calls.md)
- [Security and platform enforcement](docs/security.md) and [deployment](docs/guides/deployment.md)
- [Compatibility and JavaScript APIs](docs/reference/javascript.md)
- [Documentation index](docs/README.md), [examples](examples/README.md), [contributing](CONTRIBUTING.md)
- [Benchmarks with provenance and limits](bench/README.md)

## The boundary

SugarBun resembles Deno's permission flag syntax, but is not a drop-in runtime
replacement. There is no `Deno` namespace, Node built-ins, DOM, package manager,
test runner, or language server. TypeScript types are stripped, not type-checked.
Tools return JSON; logging is separate. Installed npm packages must work with
this [API subset](docs/reference/javascript.md).

Process isolation, API grants, resource limits and kernel restrictions are
different layers. Read the [platform/mode security matrix](docs/security.md)
before running hostile code. Host callbacks are trusted application code and
must authorize operations. Android embedding runs in-process and is a weaker
boundary; see [Android](docs/android.md).

<picture>
  <source media="(max-width: 600px)" srcset="docs/assets/diagrams/overview-mobile.png">
  <img src="docs/assets/diagrams/overview.png" alt="Python, CLI, or C calls SugarBun. A bounded helper prepares JS/TS source; JavaScriptCore runs the function in a separate worker; JSON returns and logs stay on stderr. The parent brokers granted network access and file reads. Linux strict adds kernel confinement; macOS has a different isolation model." width="1200">
</picture>

## Support and license

Report reproducible bugs or propose changes in
[GitHub issues](https://github.com/esconsulting-io/sugarbun/issues). For
vulnerabilities, follow [SECURITY.md](SECURITY.md) instead of posting publicly.
No response time or long-term support period is promised for this prerelease.
SugarBun is a project of [ES Consulting](https://github.com/esconsulting-io),
licensed under [MIT](LICENSE). Linked and bundled dependencies retain their
own licenses; see [licensing](docs/design.md#licensing).

See [visual assets and provenance](docs/assets/README.md) for the project identity
and diagram sources.
