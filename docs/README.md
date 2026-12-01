# Documentation

These pages describe the checked-out revision. Release users should prefer
`sugarbun help TOPIC`, which embeds the guides at build time and prints the
binary version. Main may include features absent from older releases.

## First run

- [Installation and platforms](installation.md)
- [Getting started](getting-started.md)
- [Permissions](guides/permissions.md)
- [CLI commands, flags and exit codes](reference/cli.md)

## Build an integration

- [Python tutorial](guides/python.md) and [full Python API](reference/python.md)
- [Toolkits and schemas](guides/toolkits.md)
- [Worker lifecycle](guides/workers.md)
- [Authorized host operations](guides/host-calls.md)
- [npm dependencies](guides/npm.md)
- [Deployment](guides/deployment.md)
- [JavaScript APIs and migration](reference/javascript.md)
- [Artifacts](reference/artifacts.md), [C ABI](reference/c-abi.md), [serve protocol](reference/serve-protocol.md)

## Contribute and maintain

- [Contributing](../CONTRIBUTING.md), [architecture](architecture.md), [design rationale](design.md)
- [Security model](security.md), [security reporting](../SECURITY.md), [Android](android.md)
- [Changelog](../CHANGELOG.md), [release runbook](releasing.md)

```text
source + installed dependencies -> preparation -> .sugar artifact
                                                   |
trusted host -> grants + arguments -> worker process -> JSON result
       ^                              |
       +------ validated fetch / authorized host operations
```

The host owns authentication, artifact trust, scheduling and callback policy.
The worker executes guest code. Android's in-process library is an exception.
