//! JavaScriptCore FFI for sugarbun.
//!
//! Two backends, both hand-trimmed and checked in:
//!
//! * [`glib`] on Linux: the public GLib API (`jsc/jsc.h`) from the distro
//!   `libjavascriptcoregtk-6.0`. `JSEvaluateScript` is never bound here.
//! * [`apple`] on macOS: the C API (`JavaScriptCore/JavaScript.h`) from the
//!   system framework. GLib is never linked here.
//!
//! Only the calls the engine uses are declared. See `BINDINGS.md` for how the
//! allowlist is maintained. All unsafe code in sugarbun that touches the
//! engine goes through this crate.

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

#[cfg(target_os = "linux")]
pub mod glib;

#[cfg(target_os = "macos")]
pub mod apple;
