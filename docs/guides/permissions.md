# Permissions

Grants start empty and come from the host, never toolkit comments or artifact
metadata. The same grants apply to source files and `.sugar` files.

| Grant | Effect | Important limit |
| --- | --- | --- |
| `--allow-net=api.example.com` | allow HTTPS to that exact hostname on port 443 | no wildcard; `HOST:PORT` selects another port |
| `--allow-env=NAME` | expose that host variable through `sugarbun.env.get` | does not populate the worker's OS environment |
| `--allow-read=/absolute/path` | permit readText/readBytes below a path prefix | regular files only, bounded by max_body_mb; no list API |
| `--allow-write=/absolute/dir` or `=/absolute/file` | permit writeText/writeBytes/appendText/insertLines/mkdir/remove/rename beneath a directory, or overwrite/append/insertLines on one file | the parent writes as its own user; no symlinks or `..`; broad paths refused; `--max-write-mb` (default 16) and 1024 operations per run |
| `--allow-private-host=NAME` | let that already-granted host resolve to private addresses | does not grant the hostname itself |
| `--allow-private-net` | disable private-address restriction for granted hosts | lab/testing use; includes metadata services |
| `--ca-cert=/path/ca.pem` | add a trusted CA to Mozilla roots | does not grant any network destination |

Repeat grants or use comma-separated values. Bare grants are errors. File reads require a supported local filesystem; network/FUSE mounts are rejected
even when the path is granted. File paths and environment names are exact; network redirects are checked again. Only
HTTPS is supported. HTTP URLs fail. Fetch request/response bodies default to
1 MiB each; responses are buffered before they reach guest code.

Write grants are checked when the run (or warm load/call) starts. The path
must exist and be a directory or a regular file. These are refused, with no
override: `/` and any path one level below it (such as `/tmp` or `/home`),
your home directory and its parents (both `$HOME` and the account's home in
the password database), parents of the working directory, system trees
(`/etc`, `/usr`, `/var/lib`, `/var/log`, `/run`, `/root`, `/System`,
`/Library`, their macOS `/private/...` forms and similar), whole disks and
other users' trees (`/Volumes/NAME`, `/mnt/NAME`, `/media/USER/NAME`,
`/home/USER`, `/Users/USER`, and the top two levels of macOS
`/private/var/folders`), the directory holding the `sugarbun` executable, and
filesystems that reads also reject. Directories further down, such as
`/Volumes/NAME/project` or your own temp directory, can be granted. A write grant does not grant reads; `insertLines` needs both.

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
