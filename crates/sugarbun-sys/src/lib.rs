//! JavaScriptCore FFI for sugarbun.
//!
//! Two backends, both hand-trimmed and checked in:
//!
//! * [`glib`] on Linux: the public GLib API (`jsc/jsc.h`) from the distro
//!   `libjavascriptcoregtk-6.0`. `JSEvaluateScript` is never bound here.
//! * [`apple`] on macOS and Android: the C API (`JavaScriptCore/JavaScript.h`).
//!   macOS links the system framework. Android links `libjsc.so` from the
//!   jsc-android prebuild (see `docs/android.md`). GLib is never linked here.
//!
//! Only the calls the engine uses are declared. See `BINDINGS.md` for how the
//! allowlist is maintained. All unsafe code in sugarbun that touches the
//! engine goes through this crate.

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

#[cfg(target_os = "linux")]
pub mod glib;

#[cfg(any(target_os = "macos", target_os = "android"))]
pub mod apple;
