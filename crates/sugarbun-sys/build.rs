fn main() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    match target_os.as_str() {
        "macos" => {
            println!("cargo:rustc-link-lib=framework=JavaScriptCore");
        }
        "linux" => {
            // The distro package is the pin. Debian 13 and Ubuntu 24.04 both
            // ship javascriptcoregtk-6.0 (soname libjavascriptcoregtk-6.0.so.1).
            if pkg_config::Config::new()
                .atleast_version("2.40")
                .probe("javascriptcoregtk-6.0")
                .is_err()
            {
                println!(
                    "cargo:warning=pkg-config could not find javascriptcoregtk-6.0; linking by name"
                );
                println!("cargo:rustc-link-lib=dylib=javascriptcoregtk-6.0");
                println!("cargo:rustc-link-lib=dylib=gobject-2.0");
                println!("cargo:rustc-link-lib=dylib=glib-2.0");
            }
        }
        "android" => {
            // scripts/build-android.sh points this at the jsc-android
            // prebuild for the target ABI (libjsc.so). Do not build WebKit.
            let dir = std::env::var("SUGARBUN_JSC_LIB_DIR").unwrap_or_else(|_| {
                panic!(
                    "Android builds need SUGARBUN_JSC_LIB_DIR set to the directory \
                     containing libjsc.so (see scripts/build-android.sh)"
                )
            });
            println!("cargo:rerun-if-env-changed=SUGARBUN_JSC_LIB_DIR");
            println!("cargo:rustc-link-search=native={dir}");
            println!("cargo:rustc-link-lib=dylib=jsc");
        }
        other => panic!("sugarbun-sys supports macOS, glibc Linux, and Android, not {other}"),
    }
    println!("cargo:rerun-if-changed=build.rs");
}
