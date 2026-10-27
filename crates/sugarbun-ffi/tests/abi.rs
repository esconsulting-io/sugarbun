use std::ffi::{CStr, CString, c_char};
use std::path::{Path, PathBuf};
use std::ptr;

use sugarbun_ffi::*;

fn target_dir() -> PathBuf {
    // target/<profile>/deps/abi-<hash>
    std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn cli() -> PathBuf {
    let p = target_dir().join("sugarbun");
    assert!(
        p.is_file(),
        "build the CLI first (cargo build -p sugarbun-cli): {}",
        p.display()
    );
    p
}

fn take(s: *mut c_char) -> String {
    assert!(!s.is_null());
    let out = unsafe { CStr::from_ptr(s) }.to_string_lossy().into_owned();
    unsafe { sugarbun_string_free(s) };
    out
}

#[test]
fn header_matches_cbindgen() {
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let config = cbindgen::Config::from_file(crate_dir.join("cbindgen.toml")).unwrap();
    let mut out = Vec::new();
    cbindgen::Builder::new()
        .with_crate(crate_dir)
        .with_config(config)
        .generate()
        .expect("cbindgen")
        .write(&mut out);
    let path = crate_dir.join("include/sugarbun.h");
    if std::env::var_os("UPDATE_HEADER").is_some_and(|v| !v.is_empty()) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &out).unwrap();
    }
    let checked_in = std::fs::read(&path).unwrap_or_default();
    assert!(
        checked_in == out,
        "include/sugarbun.h is stale; regenerate with UPDATE_HEADER=1 cargo test -p sugarbun-ffi header"
    );
}

#[test]
fn versions() {
    assert_eq!(sugarbun_abi_version(), SUGARBUN_ABI_VERSION);
    assert_eq!(
        unsafe { CStr::from_ptr(sugarbun_version()) }
            .to_str()
            .unwrap(),
        "0.0.0"
    );
}

fn empty_config() -> sugarbun_config {
    sugarbun_config {
        version: SUGARBUN_ABI_VERSION,
        net_hosts: ptr::null(),
        net_host_count: 0,
        env_names: ptr::null(),
        env_name_count: 0,
        read_prefixes: ptr::null(),
        read_prefix_count: 0,
        allow_private_net: false,
        ca_cert_paths: ptr::null(),
        ca_cert_count: 0,
    }
}

#[test]
fn eval_runs_in_a_sandboxed_worker() {
    if cfg!(target_os = "linux") && std::env::var_os("SUGARBUN_CGROUP").is_none() {
        panic!(
            "SUGARBUN_CGROUP is not set. Run the tests with: scripts/setup-cgroup.sh -- cargo test"
        );
    }
    let name = CString::new("FFI_EVAL_TOKEN").unwrap();
    let names = [name.as_ptr()];
    let cfg = sugarbun_config {
        env_names: names.as_ptr(),
        env_name_count: 1,
        ..empty_config()
    };
    let worker = CString::new(cli().to_str().unwrap()).unwrap();
    let limits = sugarbun_limits {
        version: SUGARBUN_ABI_VERSION,
        memory_mb: 0,
        cpus: 0,
        timeout_ms: 500,
        worker_path: worker.as_ptr(),
        max_stdout_bytes: 0,
        max_stderr_bytes: 0,
        max_body_mb: 0,
    };
    unsafe { std::env::set_var("FFI_EVAL_TOKEN", "tok") };
    let engine = unsafe { sugarbun_engine_new(&cfg, &limits) };
    assert!(!engine.is_null());
    let (mut json, mut err) = (ptr::null_mut(), ptr::null_mut());
    let src = CString::new(
        "Promise.resolve([1, 2].map(x => x * 21).concat(sugarbun.env.get('FFI_EVAL_TOKEN')))",
    )
    .unwrap();
    assert_eq!(
        unsafe { sugarbun_eval(engine, src.as_ptr(), &mut json, &mut err) },
        SUGARBUN_OK
    );
    assert_eq!(take(json), r#"[21,42,"tok"]"#);
    // A fresh worker each time.
    let set = CString::new("globalThis.k = 1; 1").unwrap();
    assert_eq!(
        unsafe { sugarbun_eval(engine, set.as_ptr(), &mut json, &mut err) },
        SUGARBUN_OK
    );
    take(json);
    let get = CString::new("typeof k").unwrap();
    assert_eq!(
        unsafe { sugarbun_eval(engine, get.as_ptr(), &mut json, &mut err) },
        SUGARBUN_OK
    );
    assert_eq!(take(json), r#""undefined""#);
    // The caps apply.
    let spin = CString::new("for (;;) {}").unwrap();
    assert_eq!(
        unsafe { sugarbun_eval(engine, spin.as_ptr(), &mut json, &mut err) },
        SUGARBUN_ERR_LIMIT
    );
    assert!(take(err).contains("wall-clock"));
    let bad = CString::new("throw new Error('nope')").unwrap();
    assert_eq!(
        unsafe { sugarbun_eval(engine, bad.as_ptr(), &mut json, &mut err) },
        SUGARBUN_ERR_GUEST
    );
    assert!(json.is_null());
    assert!(take(err).contains("Error: nope"));
    assert!(
        unsafe { CStr::from_ptr(sugarbun_last_error()) }
            .to_str()
            .unwrap()
            .contains("nope")
    );
    // fetch goes to the parent and is refused there: no grant.
    let f = CString::new("fetch('https://example.com/').then(() => 'fetched')").unwrap();
    assert_eq!(
        unsafe { sugarbun_eval(engine, f.as_ptr(), &mut json, &mut err) },
        SUGARBUN_ERR_GUEST
    );
    assert!(take(err).contains("not in --allow-net"));
    // The worker refuses a body over the default 1 MiB cap before it asks the parent.
    let big = CString::new(
        "fetch('https://example.com/', { method: 'POST', body: new Uint8Array(1536 * 1024) }).then(() => 'sent')",
    )
    .unwrap();
    assert_eq!(
        unsafe { sugarbun_eval(engine, big.as_ptr(), &mut json, &mut err) },
        SUGARBUN_ERR_GUEST
    );
    assert!(take(err).contains("the cap is 1048576"));
    unsafe { sugarbun_engine_free(engine) };
    // With max_body_mb = 2 it reaches the parent, which refuses the host instead.
    let roomy = sugarbun_limits {
        max_body_mb: 2,
        ..limits
    };
    let engine = unsafe { sugarbun_engine_new(&cfg, &roomy) };
    assert!(!engine.is_null());
    assert_eq!(
        unsafe { sugarbun_eval(engine, big.as_ptr(), &mut json, &mut err) },
        SUGARBUN_ERR_GUEST
    );
    assert!(take(err).contains("not in --allow-net"));
    unsafe { sugarbun_engine_free(engine) };
    let too_big = sugarbun_limits {
        max_body_mb: 4096,
        ..limits
    };
    let engine = unsafe { sugarbun_engine_new(&cfg, &too_big) };
    assert!(!engine.is_null());
    assert_eq!(
        unsafe { sugarbun_eval(engine, big.as_ptr(), &mut json, &mut err) },
        SUGARBUN_ERR_USAGE
    );
    take(err);
    unsafe { sugarbun_engine_free(engine) };
}

#[test]
fn bad_arguments_are_errors_not_crashes() {
    let (mut json, mut err) = (ptr::null_mut(), ptr::null_mut());
    assert_eq!(
        unsafe {
            sugarbun_run(
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                &mut json,
                &mut err,
            )
        },
        SUGARBUN_ERR_INVALID
    );
    take(err);
    let cfg = sugarbun_config {
        version: 99,
        ..empty_config()
    };
    let p = CString::new("x.js").unwrap();
    assert_eq!(
        unsafe {
            sugarbun_run(
                p.as_ptr(),
                &cfg,
                ptr::null(),
                ptr::null(),
                &mut json,
                &mut err,
            )
        },
        SUGARBUN_ERR_INVALID
    );
    assert!(take(err).contains("version"));
    let host = CString::new("*.example.com").unwrap();
    let hosts = [host.as_ptr()];
    let cfg = sugarbun_config {
        version: SUGARBUN_ABI_VERSION,
        net_hosts: hosts.as_ptr(),
        net_host_count: 1,
        ..cfg
    };
    assert_eq!(
        unsafe {
            sugarbun_run(
                p.as_ptr(),
                &cfg,
                ptr::null(),
                ptr::null(),
                &mut json,
                &mut err,
            )
        },
        SUGARBUN_ERR_USAGE
    );
    take(err);
}

#[test]
fn run_and_bundle_through_the_abi() {
    if cfg!(target_os = "linux") && std::env::var_os("SUGARBUN_CGROUP").is_none() {
        panic!(
            "SUGARBUN_CGROUP is not set. Run the tests with: scripts/setup-cgroup.sh -- cargo test"
        );
    }
    let dir = tempfile::tempdir().unwrap();
    let tool = dir.path().join("tool.ts");
    std::fs::write(&tool, "export default (a: { n: number }) => { console.log('log line'); return { got: a.n, env: sugarbun.env.get('FFI_TEST_TOKEN') }; }").unwrap();
    let path = CString::new(tool.to_str().unwrap()).unwrap();
    let name = CString::new("FFI_TEST_TOKEN").unwrap();
    let names = [name.as_ptr()];
    let cfg = sugarbun_config {
        env_names: names.as_ptr(),
        env_name_count: 1,
        ..empty_config()
    };
    let worker = CString::new(cli().to_str().unwrap()).unwrap();
    let limits = sugarbun_limits {
        version: SUGARBUN_ABI_VERSION,
        memory_mb: 0,
        cpus: 0,
        timeout_ms: 5000,
        worker_path: worker.as_ptr(),
        max_stdout_bytes: 0,
        max_stderr_bytes: 0,
        max_body_mb: 0,
    };
    let args = CString::new(r#"{"n":7}"#).unwrap();
    unsafe { std::env::set_var("FFI_TEST_TOKEN", "t0k") };
    let (mut json, mut err) = (ptr::null_mut(), ptr::null_mut());
    let rc = unsafe {
        sugarbun_run(
            path.as_ptr(),
            &cfg,
            &limits,
            args.as_ptr(),
            &mut json,
            &mut err,
        )
    };
    assert_eq!(
        rc,
        SUGARBUN_OK,
        "{}",
        if err.is_null() {
            String::new()
        } else {
            take(err)
        }
    );
    assert_eq!(take(json), r#"{"got":7,"env":"t0k"}"#);

    std::fs::write(&tool, "export default () => { for (;;) {} }").unwrap();
    let limits = sugarbun_limits {
        timeout_ms: 300,
        ..limits
    };
    let rc = unsafe {
        sugarbun_run(
            path.as_ptr(),
            &cfg,
            &limits,
            ptr::null(),
            &mut json,
            &mut err,
        )
    };
    assert_eq!(rc, SUGARBUN_ERR_LIMIT);
    assert!(take(err).contains("wall-clock"));

    std::fs::write(
        &tool,
        "export default () => { throw new TypeError('guest says no') }",
    )
    .unwrap();
    let rc = unsafe {
        sugarbun_run(
            path.as_ptr(),
            &cfg,
            &limits,
            ptr::null(),
            &mut json,
            &mut err,
        )
    };
    assert_eq!(rc, SUGARBUN_ERR_GUEST);
    assert!(take(err).contains("TypeError: guest says no"));

    std::fs::write(&tool, "export default () => 'bundled'").unwrap();
    let mut art = ptr::null_mut();
    assert_eq!(
        unsafe { sugarbun_bundle(path.as_ptr(), &mut art, &mut err) },
        SUGARBUN_OK
    );
    let a = unsafe { &*art };
    assert_eq!(a.version, SUGARBUN_ABI_VERSION);
    assert_eq!(a.format, 1);
    assert_eq!(
        unsafe { CStr::from_ptr(a.engine_target) }.to_str().unwrap(),
        "javascriptcore"
    );
    assert_eq!(unsafe { CStr::from_ptr(a.hash) }.to_bytes().len(), 64);
    let bytes = unsafe { std::slice::from_raw_parts(a.bytes, a.bytes_len) };
    let sugar = dir.path().join("tool.sugar");
    std::fs::write(&sugar, bytes).unwrap();
    unsafe { sugarbun_artifact_free(art) };
    let spath = CString::new(sugar.to_str().unwrap()).unwrap();
    let rc = unsafe {
        sugarbun_run(
            spath.as_ptr(),
            &cfg,
            &limits,
            ptr::null(),
            &mut json,
            &mut err,
        )
    };
    assert_eq!(rc, SUGARBUN_OK);
    assert_eq!(take(json), "\"bundled\"");
}

#[test]
fn c_program_links_against_the_header() {
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let name = if cfg!(target_os = "macos") {
        "libsugarbun_ffi.dylib"
    } else {
        "libsugarbun_ffi.so"
    };
    let lib_dir = [target_dir(), target_dir().join("deps")]
        .into_iter()
        .find(|d| d.join(name).is_file())
        .unwrap_or_else(target_dir);
    let so = lib_dir.join(name);
    assert!(so.is_file(), "cdylib not built: {}", so.display());
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("smoke");
    let status = std::process::Command::new("cc")
        .arg(crate_dir.join("tests/smoke.c"))
        .arg("-I")
        .arg(crate_dir.join("include"))
        .arg("-L")
        .arg(&lib_dir)
        .arg("-lsugarbun_ffi")
        .arg("-o")
        .arg(&exe)
        .status()
        .expect("cc");
    assert!(status.success());
    let out = std::process::Command::new(&exe)
        .env("SUGARBUN_CLI", cli())
        .env(
            if cfg!(target_os = "macos") {
                "DYLD_LIBRARY_PATH"
            } else {
                "LD_LIBRARY_PATH"
            },
            &lib_dir,
        )
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "abi 3\n42\nerr 1\n");
}

#[test]
fn captured_output_is_capped() {
    if cfg!(target_os = "linux") && std::env::var_os("SUGARBUN_CGROUP").is_none() {
        panic!(
            "SUGARBUN_CGROUP is not set. Run the tests with: scripts/setup-cgroup.sh -- cargo test"
        );
    }
    let worker = CString::new(cli().to_str().unwrap()).unwrap();
    let limits = sugarbun_limits {
        version: SUGARBUN_ABI_VERSION,
        memory_mb: 0,
        cpus: 0,
        timeout_ms: 2000,
        worker_path: worker.as_ptr(),
        max_stdout_bytes: 1000,
        max_stderr_bytes: 4096,
        max_body_mb: 0,
    };
    let engine = unsafe { sugarbun_engine_new(ptr::null(), &limits) };
    assert!(!engine.is_null());
    let (mut json, mut err) = (ptr::null_mut(), ptr::null_mut());
    // The review's flood: the error message used to hold all of it.
    let flood = CString::new(r#"for(;;) console.log("x".repeat(1<<20))"#).unwrap();
    assert_eq!(
        unsafe { sugarbun_eval(engine, flood.as_ptr(), &mut json, &mut err) },
        SUGARBUN_ERR_LIMIT
    );
    let e = take(err);
    assert!(e.len() < 4096 + 512, "error string is {} bytes", e.len());
    // A result over max_stdout_bytes is a limit failure.
    let big = CString::new("'x'.repeat(2000)").unwrap();
    assert_eq!(
        unsafe { sugarbun_eval(engine, big.as_ptr(), &mut json, &mut err) },
        SUGARBUN_ERR_LIMIT
    );
    assert!(take(err).contains("over the 1000-byte cap"));
    let small = CString::new("'x'.repeat(100)").unwrap();
    assert_eq!(
        unsafe { sugarbun_eval(engine, small.as_ptr(), &mut json, &mut err) },
        SUGARBUN_OK
    );
    assert_eq!(take(json).len(), 102);
    // A guest error after a flood keeps its message (the tail).
    let noisy = CString::new("for (let i = 0; i < 5000; i++) console.log('noise ' + i); throw new Error('kept at the end')").unwrap();
    assert_eq!(
        unsafe { sugarbun_eval(engine, noisy.as_ptr(), &mut json, &mut err) },
        SUGARBUN_ERR_GUEST
    );
    let e = take(err);
    assert!(
        e.contains("kept at the end") && e.contains("bytes of stderr truncated]"),
        "{e}"
    );
    unsafe { sugarbun_engine_free(engine) };
}
