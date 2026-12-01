# C ABI

The generated [sugarbun.h](../../crates/sugarbun-ffi/include/sugarbun.h) is the
authority for declarations, ownership and thread safety. ABI version is 5 and
is unstable before 1.0. Check `sugarbun_abi_version()` against
`SUGARBUN_ABI_VERSION` at startup and rebuild callers when structs change.

Build from the repository root with CLI prerequisites installed:

```sh
cargo build --locked --release -p sugarbun-cli -p sugarbun-ffi
export SUGARBUN_CLI="$PWD/target/release/sugarbun"
cc examples/docs/embed.c -I crates/sugarbun-ffi/include -L target/release -lsugarbun_ffi -Wl,-rpath,"$PWD/target/release" -o /tmp/sugarbun-embed
/tmp/sugarbun-embed
# stdout: 2
```

The shared library is `libsugarbun_ffi.so` on Linux and `.dylib` on macOS. The
example checks the ABI, zero-initializes structs, sets their version, handles
failure and frees the returned strings and engine. CLI discovery uses explicit
worker_path, then SUGARBUN_CLI, then PATH. Standalone C bundle/inspect also require the matching CLI for bounded preparation;
they no longer execute preparation inside an arbitrary host executable.
JavaScript runs in worker processes
on these platforms; Android is a separate [in-process contract](../android.md).

All input strings must be valid UTF-8 and live for the call. Free owned returned
strings with `sugarbun_string_free`, artifacts with `sugarbun_artifact_free`,
engines with `sugarbun_engine_free` and workers with `sugarbun_worker_close`.
Do not free the static version string or thread-local `sugarbun_last_error()`;
the latter is invalidated by the next SugarBun call on that thread. Copy it
before another call if needed. Zero limit fields choose documented defaults.

Warm workers serialize calls. Do not race handle destruction against a call.
Host callback name/payload pointers are borrowed only during callback dispatch;
copy them before scheduling asynchronous work. Dispatch must return promptly,
and the owned reply must be sent exactly once. Guest timeouts discard late
answers but cannot undo callback effects. See [host calls](../guides/host-calls.md).
The Rust API is a source-embedding surface; generate rustdoc with
`cargo doc --workspace --no-deps` for the matching revision.

## Complete C example

```c
#include "sugarbun.h"
#include <stdio.h>
int main(void) {
    if (sugarbun_abi_version() != SUGARBUN_ABI_VERSION) return 1;
    sugarbun_config config = {0};
    sugarbun_limits limits = {0};
    config.version = limits.version = SUGARBUN_ABI_VERSION;
    sugarbun_engine *engine = sugarbun_engine_new(&config, &limits);
    if (!engine) { fprintf(stderr, "%s\n", sugarbun_last_error()); return 1; }
    char *value = NULL, *error = NULL;
    int status = sugarbun_eval(engine, "1 + 1", &value, &error);
    if (status == SUGARBUN_OK) puts(value);
    else fprintf(stderr, "%s\n", error ? error : "evaluation failed");
    sugarbun_string_free(value);
    sugarbun_string_free(error);
    sugarbun_engine_free(engine);
    return status == SUGARBUN_OK ? 0 : 1;
}
```
