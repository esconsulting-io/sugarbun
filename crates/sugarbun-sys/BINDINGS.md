# sugarbun-sys bindings

These files are hand-trimmed and checked in. A normal build does not run
bindgen and does not need libclang. The linker still needs the shared library
(Linux) or the SDK framework (macOS).

| File | Backend | Source headers | Link |
| --- | --- | --- | --- |
| `src/glib.rs` | Linux, GLib API | `jsc/jsc.h` from `libjavascriptcoregtk-6.0-dev` | `pkg-config javascriptcoregtk-6.0` (`libjavascriptcoregtk-6.0.so.1`, `libgobject-2.0`, `libglib-2.0`) |
| `src/apple.rs` | macOS, C API | `JavaScriptCore/JavaScript.h` from the macOS SDK | `-framework JavaScriptCore` |
| `src/apple.rs` | Android, C API | the same declarations, checked against jsc-android 2026004.0.1 headers (`kJSTypedArrayTypeNone` is 10 there) | `libjsc.so` via `SUGARBUN_JSC_LIB_DIR` |

The Linux backend never declares `JSEvaluateScript` or any other legacy C API
symbol. The macOS backend never links GLib.

## Allowlist

Only what the engine calls: create a context, evaluate, read the exception,
convert values (bool, number, string, JSON), get and set properties, install
a host function, call a function, throw, and create/read a `Uint8Array`.
Microtasks drain when the engine releases its lock at the end of each API
call, so no job-queue function is bound.

## Regenerating (maintainer step)

When the allowlist grows or the pinned image moves:

```bash
# Linux, on the pinned image
bindgen /usr/include/webkitgtk-6.0/jsc/jsc.h \
  --allowlist-function 'jsc_(context|value|exception)_.*' \
  --allowlist-function 'g_(free|object_ref|object_unref)' \
  -- $(pkg-config --cflags javascriptcoregtk-6.0) > /tmp/glib-full.rs
# macOS
bindgen "$(xcrun --show-sdk-path)/System/Library/Frameworks/JavaScriptCore.framework/Headers/JavaScript.h" \
  --allowlist-function 'JS.*' > /tmp/apple-full.rs
```

Copy only the declarations the engine uses into `src/glib.rs` /
`src/apple.rs`, keep the ownership notes, and run the test suite.

Status: the GLib backend is built and tested on Linux (javascriptcoregtk-6.0
2.52.6, and the Debian 13 image in CI). The macOS backend passes the test
suite on GitHub's `macos-14` runner; nobody has run it by hand.
