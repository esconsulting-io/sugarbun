//! JavaScriptCore heap cap for the Android embed.
//!
//! Android has no cgroup v2 for this library. The owner’s fallback is a
//! JavaScriptCore heap limit. `libjsc.so` from jsc-android 2026004.0.1
//! (WebKitGTK 2.26) reads `JSC_gcMaxHeapSize` when it initializes options.
//! In that build the value is a size in bytes (`0` means unlimited).
//! `JSC_dumpOptions=1` prints it back, so the variable is not ignored.
//!
//! It does not enforce the cap. With `JSC_gcMaxHeapSize=1`, set before
//! `libjsc` was loaded, an x86_64 emulator still evaluated a script that
//! kept 100000 objects alive and allocated further garbage. Resident set
//! stayed near 30 MiB. The option objects are also not dynamic exports, so
//! nothing can write them with `dlsym`. [`symbols`] reports that.
//!
//! The variable is still set, before the first context, because it is the
//! only configuration surface this build has. `sugarbun_memory_limit`
//! reports `jsc-heap` so the caller can see which mechanism was selected.

use std::ffi::CString;
use std::os::raw::c_char;
use std::sync::OnceLock;

/// `(display name, mangled data symbol, mangled accessor)`.
const PROBES: &[(&str, &str, &str)] = &[
    (
        "JSC::Options::gcMaxHeapSize",
        "_ZN3JSC7Options13gcMaxHeapSizeE",
        "_ZN3JSC7Options13gcMaxHeapSizeEv",
    ),
    (
        "JSC::Options::forceRAMSize",
        "_ZN3JSC7Options12forceRAMSizeE",
        "_ZN3JSC7Options12forceRAMSizeEv",
    ),
    (
        "JSC::Options::maxHeapSize",
        "_ZN3JSC7Options11maxHeapSizeE",
        "_ZN3JSC7Options11maxHeapSizeEv",
    ),
    (
        "JSC::Options::maxHeapSizeAsRAMSizeMultiple",
        "_ZN3JSC7Options28maxHeapSizeAsRAMSizeMultipleE",
        "_ZN3JSC7Options28maxHeapSizeAsRAMSizeMultipleEv",
    ),
];

static INSTALLED: OnceLock<()> = OnceLock::new();
static SYMBOLS: OnceLock<CString> = OnceLock::new();

fn exported(name: &str) -> bool {
    let Ok(c) = CString::new(name) else {
        return false;
    };
    unsafe { !libc::dlsym(libc::RTLD_DEFAULT, c.as_ptr()).is_null() }
}

/// Comma-separated exported heap-limit symbols, or `"none"`.
pub fn symbols() -> String {
    let mut found = Vec::new();
    for (display, data, accessor) in PROBES {
        if exported(data) || exported(accessor) {
            found.push(*display);
        }
    }
    if found.is_empty() {
        "none".to_string()
    } else {
        found.join(",")
    }
}

/// Static C string of [`symbols`]. Do not free.
pub fn symbols_c() -> *const c_char {
    SYMBOLS
        .get_or_init(|| CString::new(symbols()).unwrap_or_else(|_| CString::new("none").unwrap()))
        .as_ptr()
}

/// Apply `memory_mb` as `JSC_gcMaxHeapSize` in bytes. The first call wins:
/// JavaScriptCore reads the option once per process.
pub fn install(memory_mb: u64) {
    let _ = INSTALLED.get_or_init(|| {
        let bytes = memory_mb.max(1).saturating_mul(1024 * 1024);
        let value = CString::new(bytes.to_string()).expect("a number");
        // SAFETY: setenv copies the bytes. Called before the first context
        // so JavaScriptCore’s option init observes it, when that init is lazy.
        let rc = unsafe { libc::setenv(c"JSC_gcMaxHeapSize".as_ptr(), value.as_ptr(), 1) };
        if rc != 0 {
            eprintln!("sugarbun: setenv(JSC_gcMaxHeapSize) failed");
        }
        if std::env::var_os("SUGARBUN_JSC_HEAP_REPORT").is_some() {
            eprintln!(
                "sugarbun: JSC_gcMaxHeapSize={bytes} (bytes); exported heap symbols: {}",
                symbols()
            );
        }
    });
}

/// 128 MiB, the same default as [`crate::Limits`], if nothing installed a cap yet.
pub fn install_default() {
    install(128);
}
