# Permissions

Grants start empty and come from the host, never toolkit comments or artifact
metadata. The same grants apply to source files and `.sugar` files.

| Grant | Effect | Important limit |
| --- | --- | --- |
| `--allow-net=api.example.com` | allow HTTPS to that exact hostname on port 443 | no wildcard; `HOST:PORT` selects another port |
| `--allow-env=NAME` | expose that host variable through `sugarbun.env.get` | does not populate the worker's OS environment |
| `--allow-read=/absolute/path` | permit readText/readBytes below a path prefix | regular files only, bounded by max_body_mb; no write/delete/list API |
| `--allow-private-host=NAME` | let that already-granted host resolve to private addresses | does not grant the hostname itself |
| `--allow-private-net` | disable private-address restriction for granted hosts | lab/testing use; includes metadata services |
| `--ca-cert=/path/ca.pem` | add a trusted CA to Mozilla roots | does not grant any network destination |

Repeat grants or use comma-separated values. Bare grants are errors. File reads require a supported local filesystem; network/FUSE mounts are rejected
even when the path is granted. File paths and environment names are exact; network redirects are checked again. Only
HTTPS is supported. HTTP URLs fail. Fetch request/response bodies default to
1 MiB each; responses are buffered before they reach guest code.

Allowing a hostname does not make its API read-only. Code can send secrets to
an allowed endpoint, invoke write operations, or follow allowed redirects.
Prefer an [authorized host operation](host-calls.md) for privileged operations.
A token returned to the guest can be returned, logged or retained by that guest.

Warm worker calls inherit load-time grants when an override is omitted. An
explicit empty list removes that grant for the call; replacements do not merge.
Read-grant replacement affects subsequent broker admissions; already admitted
reads retain their earlier grants and can complete later. Stateful memory can
retain previously read data. See [workers](workers.md) and
the [security matrix](../security.md) for kernel restrictions and residual risks.
