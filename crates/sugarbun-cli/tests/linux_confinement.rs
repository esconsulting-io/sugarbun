//! Linux/macOS strict policies must be positively exercised, never silently skipped.
//! These tests deliberately use the watchdog memory mode, so they can run in a
//! disposable container without a delegated cgroup. Cgroup tests are separate.
#![cfg(any(target_os = "linux", target_os = "macos"))]
use serde_json::Value;
use std::process::Command;
const BIN: &str = env!("CARGO_BIN_EXE_sugarbun");

#[test]
fn strict_probe_and_javascript_require_the_actual_kernel_boundary() {
    let out = Command::new(BIN)
        .arg("info")
        .env("SUGARBUN_CONFINEMENT", "strict")
        .output()
        .unwrap();
    assert!(out.status.success());
    let info: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(info["confinement"]["available"], true, "{info}");
    for key in ["seccomp", "landlock", "network_namespace"] {
        assert_eq!(
            info["confinement"][key],
            cfg!(target_os = "linux"),
            "{info}"
        );
    }
    assert_eq!(
        info["confinement"]["seatbelt"],
        cfg!(target_os = "macos"),
        "{info}"
    );
    let out = Command::new(BIN)
        .args(["eval", "1+1"])
        .env_remove("SUGARBUN_CGROUP")
        .env("SUGARBUN_CONFINEMENT", "strict")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "2");
}

#[test]
fn compatibility_is_explicit_and_does_not_report_kernel_protection() {
    let out = Command::new(BIN)
        .arg("info")
        .env("SUGARBUN_CONFINEMENT", "compat")
        .output()
        .unwrap();
    let info: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(info["confinement"]["mode"], "compat");
    assert_eq!(info["confinement"]["available"], false);
    for key in ["seccomp", "landlock", "network_namespace", "seatbelt"] {
        assert_eq!(info["confinement"][key], false);
    }
    let out = Command::new(BIN)
        .args(["eval", "1+1"])
        .env_remove("SUGARBUN_CGROUP")
        .env("SUGARBUN_CONFINEMENT", "typo")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("must be strict or compat"));
}

#[test]
#[cfg(target_os = "linux")]
fn unavailable_layers_fail_closed_before_guest_code_and_compat_is_explicit() {
    use std::os::unix::process::CommandExt;
    for syscall in [
        libc::SYS_unshare,
        libc::SYS_landlock_create_ruleset,
        libc::SYS_seccomp,
    ] {
        for mode in ["strict", "compat"] {
            // A tiny stderr capture cannot carry the kernel diagnostic; the
            // structured startup frame must preserve it in both modes.
            for arguments in [
                &["eval", "'GUEST_RAN'", "--max-stderr-bytes=16"][..],
                &["serve", "--max-stderr-bytes=16"][..],
            ] {
                let mut command = Command::new(BIN);
                command
                    .args(arguments)
                    .env_remove("SUGARBUN_CGROUP")
                    .env("SUGARBUN_CONFINEMENT", mode);
                // Restrict only this disposable child. No sysctl, host namespace,
                // parent filter, or privilege changes are involved in this test.
                unsafe {
                    command.pre_exec(move || {
                        let mut filter = [
                            libc::sock_filter {
                                code: 0x20,
                                jt: 0,
                                jf: 0,
                                k: 0,
                            },
                            libc::sock_filter {
                                code: 0x15,
                                jt: 0,
                                jf: 1,
                                k: syscall as u32,
                            },
                            libc::sock_filter {
                                code: 0x06,
                                jt: 0,
                                jf: 0,
                                k: 0x00050000 | libc::EPERM as u32,
                            },
                            libc::sock_filter {
                                code: 0x06,
                                jt: 0,
                                jf: 0,
                                k: 0x7fff0000,
                            },
                        ];
                        let program = libc::sock_fprog {
                            len: filter.len() as u16,
                            filter: filter.as_mut_ptr(),
                        };
                        if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
                            || libc::prctl(libc::PR_SET_SECCOMP, 2, &program) != 0
                        {
                            return Err(std::io::Error::last_os_error());
                        }
                        Ok(())
                    });
                }
                let out = command.output().unwrap();
                if mode == "strict" {
                    assert!(!out.status.success(), "syscall {syscall}");
                    assert!(out.stdout.is_empty());
                    assert!(
                        String::from_utf8_lossy(&out.stderr).contains("strict Linux confinement"),
                        "{}",
                        String::from_utf8_lossy(&out.stderr)
                    );
                } else {
                    assert!(
                        out.status.success(),
                        "{}",
                        String::from_utf8_lossy(&out.stderr)
                    );
                    if arguments[0] == "eval" {
                        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "\"GUEST_RAN\"");
                    } else {
                        let first = String::from_utf8_lossy(&out.stdout)
                            .lines()
                            .next()
                            .unwrap()
                            .to_string();
                        assert_eq!(
                            serde_json::from_str::<Value>(&first).unwrap()["ready"],
                            true
                        );
                    }
                }
            }
        }
    }
}

#[test]
#[cfg(target_os = "macos")]
fn unavailable_seatbelt_fails_closed_before_guest_code() {
    // Apple's sandbox_init refuses an already-sandboxed process. Restrict only
    // this test's child with an otherwise permissive outer profile to exercise
    // the real kernel failure, including warm startup before its ready frame.
    for mode in ["strict", "compat"] {
        for arguments in [
            &["eval", "'GUEST_RAN'", "--max-stderr-bytes=16"][..],
            &["serve"][..],
            &["info"][..],
        ] {
            let out = Command::new("/usr/bin/sandbox-exec")
                .args(["-p", "(version 1)(allow default)", BIN])
                .args(arguments)
                .env("SUGARBUN_CONFINEMENT", mode)
                .env_remove("SUGARBUN_CGROUP")
                .output()
                .unwrap();
            if arguments[0] == "info" {
                let info: Value = serde_json::from_slice(&out.stdout).unwrap();
                assert_eq!(info["confinement"]["available"], false);
                assert_eq!(info["confinement"]["seatbelt"], false);
                if mode == "strict" {
                    assert!(
                        info["confinement"]["error"]
                            .as_str()
                            .unwrap()
                            .contains("macOS confinement")
                    );
                }
            } else if mode == "strict" {
                assert!(!out.status.success());
                assert!(out.stdout.is_empty());
                assert!(String::from_utf8_lossy(&out.stderr).contains("strict macOS confinement"));
            } else {
                assert!(
                    out.status.success(),
                    "{}",
                    String::from_utf8_lossy(&out.stderr)
                );
                if arguments[0] == "eval" {
                    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "\"GUEST_RAN\"");
                } else {
                    let line = String::from_utf8_lossy(&out.stdout)
                        .lines()
                        .next()
                        .unwrap()
                        .to_string();
                    assert_eq!(serde_json::from_str::<Value>(&line).unwrap()["ready"], true);
                }
            }
        }
    }
}

mod common;

#[test]
fn strict_one_shot_and_warm_workers_keep_brokered_io_crypto_timers_and_wasm() {
    use serde_json::json;
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(root.join("a.txt"), "A").unwrap();
    std::fs::write(root.join("b.txt"), "B").unwrap();
    std::fs::write(root.join("run.ts"), r#"
let count = 0;
export default async function(a) {
  count++;
  let read;
  try { read = sugarbun.readText(a.path); } catch(e) { read = e.name; }
  await new Promise(resolve => setTimeout(resolve, 5));
  const wasm = await WebAssembly.compile(new Uint8Array([0,97,115,109,1,0,0,0]));
  const hash = await crypto.subtle.digest('SHA-256', new Uint8Array([1,2,3]));
  const network = await (await fetch(a.url)).json();
  return { count, read, hash: hash.byteLength, wasm: wasm instanceof WebAssembly.Module, network: network.ok };
}
"#).unwrap();
    let server = common::tls_server();
    let args = json!({"path":"a.txt", "url": server.url("/json")});
    let out = Command::new(BIN)
        .current_dir(&root)
        .args(["run", "run.ts", "--args", &args.to_string()])
        .args(server.lab())
        .arg(format!("--allow-read={}", root.join("a.txt").display()))
        .env_remove("SUGARBUN_CGROUP")
        .env("SUGARBUN_CONFINEMENT", "strict")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        json!({"count":1,"read":"A","hash":32,"wasm":true,"network":true})
    );
    for stateful in [false, true] {
        let mut command = Command::new(BIN);
        command
            .current_dir(&root)
            .arg("serve")
            .env_remove("SUGARBUN_CGROUP")
            .env("SUGARBUN_CONFINEMENT", "strict")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        if stateful {
            command.arg("--stateful");
        }
        let mut child = command.spawn().unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        let ready: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(ready["ready"], true, "{ready}");
        let pid = ready["worker_pid"].as_u64().unwrap();
        let mut send = |message: Value| {
            writeln!(input, "{message}").unwrap();
            input.flush().unwrap();
            let mut line = String::new();
            output.read_line(&mut line).unwrap();
            serde_json::from_str::<Value>(&line).unwrap()
        };
        let loaded = send(json!({"op":"load","path":"run.ts","toolkit":false,
            "allow_net":[format!("localhost:{}",server.port)],"allow_private_net":true,"ca_certs":[server.ca_file]}));
        assert_eq!(loaded["ok"], true, "{loaded}");
        for (index, (path, grant, expected)) in [
            ("a.txt", vec![root.join("a.txt")], "A"),
            ("a.txt", vec![], "PermissionDenied"),
            ("b.txt", vec![root.join("b.txt")], "B"),
            ("a.txt", vec![root.join("a.txt")], "A"),
        ]
        .into_iter()
        .enumerate()
        {
            let reply = send(
                json!({"op":"call","args":{"path":path,"url":server.url("/json")},"allow_read":grant}),
            );
            assert_eq!(reply["ok"], true, "{reply}");
            assert_eq!(
                reply["value"],
                json!({"count":if stateful {index+1}else{1},"read":expected,"hash":32,"wasm":true,"network":true})
            );
        }
        #[cfg(target_os = "linux")]
        {
            // Killing the supervisor also kills its confined worker after the
            // namespace/UID mapping changes. No global process cleanup is used.
            child.kill().unwrap();
            child.wait().unwrap();
            let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
            loop {
                let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"));
                if match &stat {
                    Err(_) => true,
                    Ok(text) => text
                        .rsplit_once(") ")
                        .is_some_and(|(_, s)| s.starts_with('Z')),
                } {
                    break;
                }
                assert!(
                    std::time::Instant::now() < until,
                    "worker {pid} survived its supervisor"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        #[cfg(target_os = "macos")]
        {
            drop(input);
            assert!(child.wait().unwrap().success());
            assert_eq!(
                unsafe { libc::kill(pid as i32, 0) },
                -1,
                "worker survived clean supervisor shutdown"
            );
        }
    }
    // The embedding/test host retains its own filesystem/network authority.
    assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "A");
    assert!(std::net::TcpListener::bind("127.0.0.1:0").is_ok());
}
