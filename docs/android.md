# Android

**Experimental internal embedding only.** The pinned engine is based on old
WebKitGTK 2.26.4; the Maven version is not its upstream security version.
Public Android binary redistribution is blocked pending maintained engine
provenance, complete notices/corresponding-source obligations and native
validation. `scripts/android-engine.json` records the packaging decision.
This is in-process execution without enforced grants or a verified heap cap;
do not use it as a hostile-code sandbox.

`libsugarbun.so` is the C ABI (`crates/sugarbun-ffi/include/sugarbun.h`) built for Android. It links `libjsc.so`. There is no `sugarbun` CLI in this build, and there is no worker subprocess.

Linux and macOS are unchanged: a worker process, `cgroup` or `watchdog`, and `fetch` through the parent.

## JavaScriptCore

Do not build WebKit for this. The prebuilt is the Maven Central AAR that [jectivex/jsc-android](https://github.com/jectivex/jsc-android) publishes (the same packaging as `react-native-community/jsc-android-buildscripts`).

| | |
| --- | --- |
| Maven | `io.github.react-native-community:jsc-android:2026004.0.1` |
| URL | `https://repo1.maven.org/maven2/io/github/react-native-community/jsc-android/2026004.0.1/jsc-android-2026004.0.1.aar` |
| WebKit | WebKitGTK 2.26.4 (`webkitgtk/2.26` in that repo's build) |
| NDK | r27b, the NDK that produced this `.so` |
| Min API | 24 |
| ABIs in the AAR | `arm64-v8a`, `armeabi-v7a`, `x86`, `x86_64` |
| Page size | 16 KiB (`Align` 0x4000) on the 64-bit libraries |
| License | Mixed upstream JavaScriptCore/WebKit/ICU licensing; the AAR lacks complete notices. Public redistribution is blocked; do not treat a short NOTICE as complete compliance. |

`scripts/build-android.sh` downloads that AAR, checks its SHA-256, and links the `jni/<abi>/libjsc.so` inside it. The `.so` is not committed.

The C API in `crates/sugarbun-sys/src/apple.rs` matches this library (`JSGlobalContextCreate`, `JSEvaluateScript`, typed arrays, and so on). `kJSTypedArrayTypeUint8Array` is 3, the same as macOS. `kJSTypedArrayTypeNone` is 10 here and 11 on current macOS, because this JavaScriptCore has no BigInt typed arrays. The engine only creates and reads `Uint8Array`.

`libjsc.so` needs `libc++_shared.so` (NDK r27b), `libm`, `liblog`, `libdl`, and `libc`. The tarball includes `libc++_shared.so`.

## Memory and time

Android has no cgroup v2 for this library. `sugarbun_memory_limit()` returns `jsc-heap`.

This `libjsc` does **not** export the option objects the heap cap would be written through. `nm -D` has none of:

- `JSC::Options::gcMaxHeapSize` (`_ZN3JSC7Options13gcMaxHeapSizeE` / `Ev`)
- `JSC::Options::forceRAMSize`
- `JSC::Options::maxHeapSize`
- `JSC::Options::maxHeapSizeAsRAMSizeMultiple`

`sugarbun_jsc_heap_symbols()` looks those up with `dlsym` and returns `none` on this build. The strings `JSC_gcMaxHeapSize` and `gcMaxHeapSize` are in the binary. In WebKitGTK 2.26 that option is a size in bytes (`0` means unlimited) and is copied onto the collector's max heap. The library sets it with `setenv("JSC_gcMaxHeapSize", "<bytes>", 1)` before the first `JSGlobalContextCreate`. The first `sugarbun_eval` / `sugarbun_run` / `sugarbun_run_export` in the process wins; a later call cannot change it. `memory_mb` `0` means the default, 128 MiB, same as `Limits`.

Set `SUGARBUN_JSC_HEAP_REPORT=1` to print the byte value and the symbol probe on stderr.

`JSC_dumpOptions=1` confirms the variable is read: the dump lists `gcMaxHeapSize=<bytes> (default: 0)`. On this prebuild that value does not stop allocation. An x86_64 emulator (Android 14), with `JSC_gcMaxHeapSize=1` exported before `dlopen` of `libjsc.so`, still ran a script that kept 100000 objects alive and then allocated 30 further waves of garbage. The process was not killed. `VmRSS` stayed about 30 MiB, and `VmPeak` was about 122 GiB, the same reservation that makes `RLIMIT_AS` useless on Linux. `sugarbun-android-harness --heap` sets 8 MiB through the library (after `libjsc` is already loaded) and prints `allocated 200000 len 200000`.

So `jsc-heap` names the mechanism that was selected. It is not a sandbox on jsc-android 2026004.0.1. A host that needs a real cap has to apply one outside this process.

The wall clock uses `JSContextGroupSetExecutionTimeLimit`, which this library does export, together with `JSContextGetGroup`. The callback returns true, so the script stops. There is no process to `SIGKILL`. A native hang inside JavaScriptCore is not covered.

## What the Android build drops

| Piece | Android |
| --- | --- |
| `sugarbun` CLI, `serve` | Not built. `cargo build -p sugarbun-ffi` is the Android target. |
| cgroup v2 | Not used. `memory_limit` is `jsc-heap`. |
| Worker subprocess | `supervisor::execute` returns `Error::Sandbox`. |
| Warm workers | `sugarbun_worker_spawn` fails the same way. |
| Host globals | `fetch`, `sugarbun.readText`, `sugarbun.readBytes`, `sugarbun.hostCall`, `console`, timers, and the worker prelude are not installed. |
| Grants | Accepted so the C structs stay the same, and not enforced. |
| CPU cap | Not applied. |

`sugarbun_eval`, `sugarbun_run`, and `sugarbun_run_export` still work, in-process, on the calling thread. Each call creates a context, evaluates, and releases it. `sugarbun_run` loads a module and calls its default export. `sugarbun_run_export` bundles a toolkit (rolldown, in-process) and calls one export. A promise is awaited only as far as microtasks drain inside `JSEvaluateScript`. Top-level `await` of a timer or of `fetch` will not complete, because those are not installed.

Call them from one thread at a time. This JavaScriptCore is not something to re-enter from several threads.

`sugarbun_bundle`, `sugarbun_inspect`, and `sugarbun_inspect_source` do not run guest code. They are the same as on Linux.

The ABI version stays 5. `sugarbun_jsc_heap_symbols` is a new function; old callers ignore it.

## Build

Android NDK r27b and a Rust toolchain that can read `rust-toolchain.toml` (1.99.1; the minimum supported Rust version is 1.97). The script downloads the NDK into `$HOME/android-ndk` when `SUGARBUN_ANDROID_NDK` and `ANDROID_NDK_HOME` are unset.

```bash
SUGARBUN_ANDROID_INTERNAL=1 scripts/build-android.sh
# or one triple:
SUGARBUN_ANDROID_INTERNAL=1 scripts/build-android.sh aarch64-linux-android
# optional 32-bit:
SUGARBUN_ANDROID_INTERNAL=1 scripts/build-android.sh armv7-linux-androideabi
```

Defaults are `aarch64-linux-android` and `x86_64-linux-android`. API 24 (`SUGARBUN_ANDROID_API`). Output is `dist/sugarbun-<version>-<target>.tar.gz` and a `.sha256` file.

The link looks for `libjsc.so` through `SUGARBUN_JSC_LIB_DIR`. The script sets that per ABI. The cdylib cargo produces is `libsugarbun_ffi.so`; the script copies it to `libsugarbun.so` with soname `libsugarbun.so`, so an app loads `sugarbun`.

Unpackaged tree, also what the tarball contains:

```
libsugarbun.so
libjsc.so
libc++_shared.so
include/sugarbun.h
sugarbun-android-harness
SYMBOLS.txt
LICENSE
README.md
NOTICE
```

`SYMBOLS.txt` records which heap symbols `libjsc.so` exports. The build fails if `JSEvaluateScript`, `JSGlobalContextCreate`, `JSContextGetGroup`, or `JSContextGroupSetExecutionTimeLimit` is missing. It does not fail when the heap symbols are absent; that is the state of this prebuild.

## Embed with JNI

Put the three libraries in `app/src/main/jniLibs/<abi>/`:

| Rust target | `jniLibs` directory |
| --- | --- |
| `aarch64-linux-android` | `arm64-v8a` |
| `armv7-linux-androideabi` | `armeabi-v7a` |
| `x86_64-linux-android` | `x86_64` |
| `i686-linux-android` | `x86` |

`minSdk` 24 or newer. Load in this order so `libc++_shared` and `libjsc` are already mapped:

```java
static {
    System.loadLibrary("c++_shared");
    System.loadLibrary("jsc");
    System.loadLibrary("sugarbun");
}
```

`include/sugarbun.h` is the contract. A JNI method that evaluates one expression:

```java
private static native int eval(String source, String[] jsonOut, String[] errorOut);
```

```c
#include "sugarbun.h"
#include <jni.h>
#include <string.h>

static sugarbun_engine *engine(void) {
    static sugarbun_engine *e;
    if (e == NULL) {
        sugarbun_config cfg;
        sugarbun_limits lim;
        memset(&cfg, 0, sizeof(cfg));
        memset(&lim, 0, sizeof(lim));
        cfg.version = SUGARBUN_ABI_VERSION;
        lim.version = SUGARBUN_ABI_VERSION;
        lim.memory_mb = 128;
        lim.timeout_ms = 30000;
        e = sugarbun_engine_new(&cfg, &lim);
    }
    return e;
}

JNIEXPORT jint JNICALL
Java_io_esconsulting_sugarbun_Engine_eval(JNIEnv *env, jclass cls,
                                           jstring source,
                                           jobjectArray jsonOut,
                                           jobjectArray errorOut) {
    (void)cls;
    const char *src = (*env)->GetStringUTFChars(env, source, NULL);
    char *json = NULL;
    char *err = NULL;
    int rc = sugarbun_eval(engine(), src, &json, &err);
    (*env)->ReleaseStringUTFChars(env, source, src);
    if (json != NULL) {
        (*env)->SetObjectArrayElement(env, jsonOut, 0, (*env)->NewStringUTF(env, json));
        sugarbun_string_free(json);
    }
    if (err != NULL) {
        (*env)->SetObjectArrayElement(env, errorOut, 0, (*env)->NewStringUTF(env, err));
        sugarbun_string_free(err);
    }
    return rc;
}
```

`sugarbun_run` and `sugarbun_run_export` take a filesystem path. The app has to place the module somewhere it can read (`context.getFilesDir()`), not in assets, unless you copy it out first. `0` is `SUGARBUN_OK`. Anything else is the code in the header; the message is the error string.

The heap cap is process-global. Constructing the engine does not create a JavaScriptCore context; the first eval does, and that is when `JSC_gcMaxHeapSize` is set. If you need the variable visible before `libjsc` initializes, set it in the process environment before `System.loadLibrary("jsc")`.

This is not a sandbox. The process is your app. A script can spin until the time limit, and it can allocate until the heap cap or until the device kills the app. Do not point it at untrusted code unless you accept that.

## Harness

`sugarbun-android-harness` links the two libraries. From the unpacked tarball, on a device or an x86_64 emulator:

```bash
adb push . /data/local/tmp/sugarbun
adb shell 'cd /data/local/tmp/sugarbun && chmod +x sugarbun-android-harness && \
  SUGARBUN_JSC_HEAP_REPORT=1 SUGARBUN_HARNESS_DIR=/data/local/tmp/sugarbun \
  LD_LIBRARY_PATH=/data/local/tmp/sugarbun ./sugarbun-android-harness'
adb shell 'cd /data/local/tmp/sugarbun && \
  SUGARBUN_JSC_HEAP_REPORT=1 LD_LIBRARY_PATH=/data/local/tmp/sugarbun \
  ./sugarbun-android-harness --heap'
```

Checked on an Android 14 x86_64 emulator (`google_apis`, API 34), from the unpacked tarball:

```
sugarbun: JSC_gcMaxHeapSize=67108864 (bytes); exported heap symbols: none
abi 5
version 0.0.0
memory_limit jsc-heap
jsc_heap_symbols none
ok eval "hello from sugarbun"
ok promise "hello from sugarbun"
ok run "hello from sugarbun"
ok run_export "hello from sugarbun"
```

`--heap` (8 MiB through the library) printed `heap "allocated 200000 len 200000"`. A separate probe that set `JSC_gcMaxHeapSize=1` before `dlopen` got the same kind of success, and `JSC_dumpOptions=1` showed `gcMaxHeapSize=1 (default: 0)`.

CI cross-compiles and checks the ELF (`SONAME` `libsugarbun.so`, `NEEDED` `libjsc.so`, the symbols above). It does not boot an emulator.
