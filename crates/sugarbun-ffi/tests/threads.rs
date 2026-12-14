//! H1 for embedding hosts: the parent's fetch threads live inside the
//! caller's process, so none of them may outlive `sugarbun_run`. This is its
//! own test binary so no other test's threads are counted.

#![cfg(target_os = "linux")]

use std::ffi::CString;
use std::io::Write;
use std::ptr;

use sugarbun_ffi::*;

#[test]
fn no_fetch_thread_outlives_the_run() {
    if std::env::var_os("SUGARBUN_CGROUP").is_none() {
        panic!(
            "SUGARBUN_CGROUP is not set. Run the tests with: scripts/setup-cgroup.sh -- cargo test"
        );
    }
    let cli = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("sugarbun");
    assert!(cli.is_file(), "build the CLI first: {}", cli.display());
    // Only the parent's own request threads count: the bundler's pools and
    // the test harness start threads of their own.
    let fetch_threads = || {
        std::fs::read_dir("/proc/self/task")
            .unwrap()
            .flatten()
            .filter(|t| {
                std::fs::read_to_string(t.path().join("comm"))
                    .is_ok_and(|c| c.starts_with("sugarbun-"))
            })
            .count()
    };

    // A tarpit: accepts and never speaks, so every fetch stalls in TLS.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let mut keep = Vec::new();
        for s in listener.incoming().flatten() {
            keep.push(s);
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let tool = dir.path().join("tool.ts");
    let mut f = std::fs::File::create(&tool).unwrap();
    // Leave fetches stalled when the deadline kills the worker, and churn
    // aborted ones before that.
    write!(
        f,
        r#"export default async () => {{
  for (let i = 0; i < 40; i++) {{
    const c = new AbortController();
    fetch("https://127.0.0.1:{port}/", {{ signal: c.signal }}).catch(() => {{}});
    await new Promise(r => setTimeout(r, 10));
    if (i % 2) c.abort();
  }}
  return new Promise(() => {{}});
}}"#
    )
    .unwrap();
    drop(f);

    let host = CString::new(format!("127.0.0.1:{port}")).unwrap();
    let hosts = [host.as_ptr()];
    let cfg = sugarbun_config {
        version: SUGARBUN_ABI_VERSION,
        net_hosts: hosts.as_ptr(),
        net_host_count: 1,
        env_names: ptr::null(),
        env_name_count: 0,
        read_prefixes: ptr::null(),
        read_prefix_count: 0,
        allow_private_net: true,
        ca_cert_paths: ptr::null(),
        ca_cert_count: 0,
        private_hosts: ptr::null(),
        private_host_count: 0,
        write_prefixes: ptr::null(),
        write_prefix_count: 0,
    };
    let worker = CString::new(cli.to_str().unwrap()).unwrap();
    let limits = sugarbun_limits {
        version: SUGARBUN_ABI_VERSION,
        memory_mb: 0,
        cpus: 0,
        timeout_ms: 1500,
        worker_path: worker.as_ptr(),
        max_stdout_bytes: 0,
        max_stderr_bytes: 0,
        max_body_mb: 0,
        max_write_mb: 0,
    };
    let path = CString::new(tool.to_str().unwrap()).unwrap();
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sampler = {
        let done = done.clone();
        std::thread::spawn(move || {
            let mut peak = 0;
            while !done.load(std::sync::atomic::Ordering::SeqCst) {
                peak = peak.max(fetch_threads());
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            peak
        })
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
    assert_eq!(
        rc, SUGARBUN_ERR_LIMIT,
        "the never-settling tool should hit the deadline"
    );
    unsafe { sugarbun_string_free(err) };
    // Every fetch thread (and every DNS helper) has been joined before
    // sugarbun_run returned.
    let after = fetch_threads();
    done.store(true, std::sync::atomic::Ordering::SeqCst);
    let peak = sampler.join().unwrap();
    assert!(peak > 0, "no sugarbun-fetch thread was ever seen");
    assert_eq!(
        after, 0,
        "{after} fetch threads outlived the run (peak {peak})"
    );
}
