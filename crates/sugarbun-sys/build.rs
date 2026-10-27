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
        other => panic!("sugarbun-sys supports macOS and glibc Linux only, not {other}"),
    }
    println!("cargo:rerun-if-changed=build.rs");
}
