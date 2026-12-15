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
        env!("CARGO_PKG_VERSION")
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
        private_hosts: ptr::null(),
        private_host_count: 0,
        write_prefixes: ptr::null(),
        write_prefix_count: 0,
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
        timeout_ms: 3000,
        worker_path: worker.as_ptr(),
        max_stdout_bytes: 0,
        max_stderr_bytes: 0,
        max_body_mb: 0,
        max_write_mb: 0,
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
    assert!(take(err).contains("is not a granted host"));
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
        max_write_mb: 0,
        ..limits
    };
    let engine = unsafe { sugarbun_engine_new(&cfg, &roomy) };
    assert!(!engine.is_null());
    assert_eq!(
        unsafe { sugarbun_eval(engine, big.as_ptr(), &mut json, &mut err) },
        SUGARBUN_ERR_GUEST
    );
    assert!(take(err).contains("is not a granted host"));
    unsafe { sugarbun_engine_free(engine) };
    let too_big = sugarbun_limits {
        max_body_mb: 4096,
        max_write_mb: 0,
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
    let literal = CString::new("10.0.0.1").unwrap();
    let private = [literal.as_ptr()];
    let cfg = sugarbun_config {
        private_hosts: private.as_ptr(),
        private_host_count: 1,
        ..empty_config()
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
    assert!(take(err).contains("IP literals"));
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
        max_write_mb: 0,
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
    assert_eq!(String::from_utf8_lossy(&out.stdout), "abi 6\n42\nerr 1\n");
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
        max_write_mb: 0,
    };
    let engine = unsafe { sugarbun_engine_new(ptr::null(), &limits) };
    assert!(!engine.is_null());
    let (mut json, mut err) = (ptr::null_mut(), ptr::null_mut());
    // A stderr flood: the error message used to hold all of it.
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

#[test]
fn toolkits_and_warm_workers_through_the_abi() {
    if cfg!(target_os = "linux") && std::env::var_os("SUGARBUN_CGROUP").is_none() {
        panic!(
            "SUGARBUN_CGROUP is not set. Run the tests with: scripts/setup-cgroup.sh -- cargo test"
        );
    }
    let src = CString::new(
        "import { tag } from '@host/sdk';\nlet n = 0;\n/** Counts.\n * @allowNet api.example.com */\nexport function count(step: number = 1) { n += step; console.log('n', n); return tag(n); }\nexport function spin() { for (;;) {} }\nexport async function ask(q: string) { return await sugarbun.hostCall('ask', { q }); }\nexport async function probe() { try { await fetch('https://a.sugarbun-test.example/'); return 'fetched'; } catch (e) { return String(e.message); } }\n",
    )
    .unwrap();
    let name = CString::new("kit.ts").unwrap();
    let mod_name = CString::new("@host/sdk").unwrap();
    let mod_src = CString::new("export const tag = (n: number) => n;").unwrap();
    let names = [mod_name.as_ptr()];
    let sources = [mod_src.as_ptr()];
    let modules = sugarbun_modules {
        version: SUGARBUN_ABI_VERSION,
        names: names.as_ptr(),
        sources: sources.as_ptr(),
        count: 1,
    };
    let (mut json, mut err) = (ptr::null_mut(), ptr::null_mut());
    assert_eq!(
        unsafe {
            sugarbun_inspect_source(src.as_ptr(), name.as_ptr(), &modules, &mut json, &mut err)
        },
        SUGARBUN_OK
    );
    let v: serde_json::Value = serde_json::from_str(&take(json)).unwrap();
    assert_eq!(v["tools"][0]["description"], "Counts.");
    assert_eq!(
        v["tools"][0]["jsdoc_tags"][0],
        serde_json::json!({"name": "allowNet", "text": "api.example.com"})
    );
    // Without the module name the import is refused.
    assert_eq!(
        unsafe {
            sugarbun_inspect_source(
                src.as_ptr(),
                name.as_ptr(),
                ptr::null(),
                &mut json,
                &mut err,
            )
        },
        SUGARBUN_ERR_PREPARE
    );
    assert!(take(json).contains("'source' contains disallowed external import '@host/sdk'"));
    take(err);

    let mut art = ptr::null_mut();
    assert_eq!(
        unsafe {
            sugarbun_bundle_source(
                src.as_ptr(),
                name.as_ptr(),
                true,
                &modules,
                &mut art,
                &mut err,
            )
        },
        SUGARBUN_OK
    );
    let (bytes, hash, tools) = unsafe {
        let a = &*art;
        let b = std::slice::from_raw_parts(a.bytes, a.bytes_len).to_vec();
        let h = CStr::from_ptr(a.hash).to_str().unwrap().to_string();
        let t = CStr::from_ptr(a.tools_json).to_str().unwrap().to_string();
        sugarbun_artifact_free(art);
        (b, h, t)
    };
    assert!(tools.contains("\"export_name\":\"count\""));

    let dir = tempfile::tempdir().unwrap();
    let sugar = dir.path().join("kit.sugar");
    std::fs::write(&sugar, &bytes).unwrap();
    let path = CString::new(sugar.to_str().unwrap()).unwrap();
    let export = CString::new("count").unwrap();
    let args = CString::new(r#"{"step":5}"#).unwrap();
    let worker_path = CString::new(cli().to_str().unwrap()).unwrap();
    let limits = sugarbun_limits {
        version: SUGARBUN_ABI_VERSION,
        memory_mb: 0,
        cpus: 0,
        timeout_ms: 0,
        worker_path: worker_path.as_ptr(),
        max_stdout_bytes: 0,
        max_stderr_bytes: 0,
        max_body_mb: 0,
        max_write_mb: 0,
    };
    let cfg = empty_config();
    assert_eq!(
        unsafe {
            sugarbun_run_export(
                path.as_ptr(),
                export.as_ptr(),
                &cfg,
                &limits,
                ptr::null(),
                args.as_ptr(),
                &mut json,
                &mut err,
            )
        },
        SUGARBUN_OK
    );
    assert_eq!(take(json), "5");
    let mode = unsafe { CStr::from_ptr(sugarbun_memory_limit()) }
        .to_str()
        .unwrap();
    assert_eq!(
        mode,
        if cfg!(target_os = "linux") {
            "cgroup"
        } else if cfg!(target_os = "android") {
            "jsc-heap"
        } else {
            "watchdog"
        }
    );

    let w = unsafe { sugarbun_worker_spawn(&limits) };
    assert!(!w.is_null());
    let pid = unsafe { sugarbun_worker_pid(w) };
    assert!(pid > 0);
    let host = CString::new("a.sugarbun-test.example").unwrap();
    let hosts = [host.as_ptr()];
    let with_net = sugarbun_config {
        net_hosts: hosts.as_ptr(),
        net_host_count: 1,
        ..empty_config()
    };
    let mut hash_out = ptr::null_mut();
    assert_eq!(
        unsafe {
            sugarbun_worker_load_sugar(
                w,
                bytes.as_ptr(),
                bytes.len(),
                &with_net,
                &mut hash_out,
                &mut err,
            )
        },
        SUGARBUN_OK
    );
    assert_eq!(take(hash_out), hash);
    let call = |export: &CString,
                args: *const c_char,
                grants: *const sugarbun_config,
                host: sugarbun_host_fn,
                user: *mut std::ffi::c_void,
                timeout_ms: u64|
     -> (i32, String, String) {
        let (mut json, mut stderr, mut err) = (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
        let code = unsafe {
            sugarbun_worker_call(
                w,
                export.as_ptr(),
                args,
                grants,
                timeout_ms,
                host,
                user,
                &mut json,
                &mut stderr,
                &mut err,
            )
        };
        let out = |p: *mut c_char| if p.is_null() { String::new() } else { take(p) };
        let text = if code == SUGARBUN_OK {
            out(json)
        } else {
            out(err)
        };
        (code, text, out(stderr))
    };
    for _ in 0..3 {
        let (code, json, stderr) = call(
            &export,
            args.as_ptr(),
            ptr::null(),
            None,
            ptr::null_mut(),
            0,
        );
        assert_eq!(code, SUGARBUN_OK, "{json}");
        // No module state carries over: every call starts from n = 0.
        assert_eq!(json, "5");
        assert_eq!(stderr, "n 5\n");
    }
    // NULL grants keep the load-time hosts; a config with none means no network.
    let probe = CString::new("probe").unwrap();
    let (_, inherited, _) = call(&probe, ptr::null(), ptr::null(), None, ptr::null_mut(), 0);
    assert!(!inherited.contains("is not a granted host"), "{inherited}");
    let (_, replaced, _) = call(&probe, ptr::null(), &cfg, None, ptr::null_mut(), 0);
    assert!(replaced.contains("is not a granted host"), "{replaced}");

    unsafe extern "C" fn answer(
        user: *mut std::ffi::c_void,
        name: *const c_char,
        payload: *const c_char,
        reply: *mut sugarbun_host_reply,
    ) {
        let seen = unsafe { &mut *(user as *mut Vec<String>) };
        let name = unsafe { CStr::from_ptr(name) }.to_str().unwrap();
        let payload = unsafe { CStr::from_ptr(payload) }.to_str().unwrap();
        seen.push(format!("{name} {payload}"));
        let text = CString::new(r#"{"answered":true}"#).unwrap();
        // Answer from another thread, after the callback has returned.
        let (reply, text) = (reply as usize, text);
        std::thread::spawn(move || unsafe {
            sugarbun_host_reply_send(reply as *mut sugarbun_host_reply, true, text.as_ptr())
        });
    }
    let ask = CString::new("ask").unwrap();
    let ask_args = CString::new(r#"{"q":"why"}"#).unwrap();
    let mut seen: Vec<String> = Vec::new();
    let (code, json, _) = call(
        &ask,
        ask_args.as_ptr(),
        ptr::null(),
        Some(answer),
        (&mut seen as *mut Vec<String>).cast(),
        0,
    );
    assert_eq!((code, json.as_str()), (SUGARBUN_OK, r#"{"answered":true}"#));
    assert_eq!(seen, [r#"ask {"q":"why"}"#]);
    // Without a handler the guest's promise rejects.
    let (code, msg, _) = call(
        &ask,
        ask_args.as_ptr(),
        ptr::null(),
        None,
        ptr::null_mut(),
        0,
    );
    assert_eq!(code, SUGARBUN_ERR_GUEST);
    assert!(msg.contains("no host handler"), "{msg}");

    assert_eq!(unsafe { sugarbun_worker_pid(w) }, pid);
    let other = CString::new("export function other() {}").unwrap();
    let mut other_art = ptr::null_mut();
    unsafe {
        sugarbun_bundle_source(
            other.as_ptr(),
            name.as_ptr(),
            true,
            ptr::null(),
            &mut other_art,
            &mut err,
        )
    };
    let other_bytes = unsafe {
        let a = &*other_art;
        let b = std::slice::from_raw_parts(a.bytes, a.bytes_len).to_vec();
        sugarbun_artifact_free(other_art);
        b
    };
    assert_eq!(
        unsafe {
            sugarbun_worker_load_sugar(
                w,
                other_bytes.as_ptr(),
                other_bytes.len(),
                ptr::null(),
                ptr::null_mut(),
                &mut err,
            )
        },
        SUGARBUN_ERR_USAGE
    );
    assert!(take(err).contains("bound to bundle"));
    let spin = CString::new("spin").unwrap();
    let (code, _, _) = call(&spin, ptr::null(), &cfg, None, ptr::null_mut(), 300);
    assert_eq!(code, SUGARBUN_ERR_LIMIT);
    assert!(!unsafe { sugarbun_worker_alive(w) });
    let (code, msg, _) = call(&export, args.as_ptr(), &cfg, None, ptr::null_mut(), 0);
    assert_eq!(code, SUGARBUN_ERR_SANDBOX);
    assert!(msg.contains("the worker is gone"));
    unsafe { sugarbun_worker_close(w) };
    assert_eq!(unsafe { libc_kill(pid as i32, 0) }, -1);
}

unsafe extern "C" {
    #[link_name = "kill"]
    fn libc_kill(pid: i32, sig: i32) -> i32;
}

#[test]
fn write_grants_through_the_abi() {
    if cfg!(target_os = "linux") && std::env::var_os("SUGARBUN_CGROUP").is_none() {
        panic!(
            "SUGARBUN_CGROUP is not set. Run the tests with: scripts/setup-cgroup.sh -- cargo test"
        );
    }
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let tool = dir.path().join("tool.ts");
    std::fs::write(
        &tool,
        "export default (a: { path: string, size: number }) => { try { sugarbun.writeText(a.path, 'x'.repeat(a.size)); return 'ok'; } catch (e) { return e.name; } }",
    )
    .unwrap();
    let path = CString::new(tool.to_str().unwrap()).unwrap();
    let grant = CString::new(out.to_str().unwrap()).unwrap();
    let grants = [grant.as_ptr()];
    let worker = CString::new(cli().to_str().unwrap()).unwrap();
    let limits = sugarbun_limits {
        version: SUGARBUN_ABI_VERSION,
        memory_mb: 0,
        cpus: 0,
        timeout_ms: 5000,
        worker_path: worker.as_ptr(),
        max_stdout_bytes: 0,
        max_stderr_bytes: 0,
        max_body_mb: 2,
        max_write_mb: 1,
    };
    let run = |cfg: &sugarbun_config, file: &str, size: usize| {
        let args = serde_json::json!({"path": out.join(file), "size": size}).to_string();
        let args = CString::new(args).unwrap();
        let (mut json, mut err) = (ptr::null_mut(), ptr::null_mut());
        let rc = unsafe {
            sugarbun_run(
                path.as_ptr(),
                cfg,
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
        take(json)
    };
    let granted = sugarbun_config {
        write_prefixes: grants.as_ptr(),
        write_prefix_count: 1,
        ..empty_config()
    };
    assert_eq!(run(&granted, "a.txt", 3), r#""ok""#);
    assert_eq!(std::fs::read_to_string(out.join("a.txt")).unwrap(), "xxx");
    assert_eq!(run(&empty_config(), "b.txt", 3), r#""PermissionDenied""#);
    assert_eq!(
        run(&granted, "big.txt", 1024 * 1024 + 1),
        r#""QuotaExceededError""#
    );
    assert!(!out.join("b.txt").exists() && !out.join("big.txt").exists());
    let broad = CString::new("/tmp").unwrap();
    let broad = [broad.as_ptr()];
    let cfg = sugarbun_config {
        write_prefixes: broad.as_ptr(),
        write_prefix_count: 1,
        ..empty_config()
    };
    let (mut json, mut err) = (ptr::null_mut(), ptr::null_mut());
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
    assert_eq!(rc, SUGARBUN_ERR_USAGE);
    assert!(take(err).contains("too broad"));
}
