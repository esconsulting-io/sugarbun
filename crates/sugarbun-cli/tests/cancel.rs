//! Cancelling a run: SIGTERM to the CLI kills the worker's process group
//! and cleans up; even SIGKILL to the CLI takes the worker down.

mod common;
use common::*;

fn children_of(pid: u32) -> Vec<u32> {
    let out = std::process::Command::new("pgrep")
        .args(["-P", &pid.to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .filter_map(|p| p.parse().ok())
        .collect()
}

fn alive(pid: u32) -> bool {
    unsafe { libc::kill(pid as i32, 0) == 0 }
}

fn spinning_cli(t: &Tool) -> (std::process::Child, u32) {
    use std::io::{BufRead, BufReader};
    t.file(
        "loop.js",
        "export default function () { console.log('spinning'); for (;;) {} }",
    );
    require_cgroup();
    let mut cli = std::process::Command::new(BIN)
        .args(["run", "loop.js", "--timeout-s=30"])
        .current_dir(t.dir.path())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut err = BufReader::new(cli.stderr.take().unwrap());
    let mut line = String::new();
    err.read_line(&mut line).unwrap();
    assert!(line.contains("spinning"), "{line}");
    std::thread::spawn(move || {
        let mut rest = String::new();
        let _ = std::io::Read::read_to_string(&mut err, &mut rest);
    });
    let workers = children_of(cli.id());
    assert_eq!(
        workers.len(),
        1,
        "expected one worker under the CLI, got {workers:?}"
    );
    (cli, workers[0])
}

#[test]
fn sigterm_to_the_cli_kills_the_worker_and_cleans_up() {
    let t = Tool::new();
    let (mut cli, worker) = spinning_cli(&t);
    unsafe { libc::kill(cli.id() as i32, libc::SIGTERM) };
    let status = cli.wait().unwrap();
    assert_eq!(status.code(), Some(128 + libc::SIGTERM), "{status:?}");
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(
        !alive(worker),
        "worker {worker} survived SIGTERM to its supervisor"
    );
    #[cfg(target_os = "linux")]
    {
        let root = std::env::var("SUGARBUN_CGROUP").unwrap();
        let prefix = format!("run-{}-", cli.id());
        let left: Vec<_> = std::fs::read_dir(root)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
            .collect();
        assert!(left.is_empty(), "the cancelled run left its cgroup leaf");
    }
}

#[test]
fn sigkill_to_the_cli_still_takes_the_worker_down() {
    let t = Tool::new();
    let (mut cli, worker) = spinning_cli(&t);
    cli.kill().unwrap();
    cli.wait().unwrap();
    let start = std::time::Instant::now();
    while alive(worker) {
        // The worker is reparented and reaped by init once it exits.
        assert!(
            start.elapsed().as_secs() < 3,
            "worker {worker} outlived its killed supervisor"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    // The killed supervisor could not remove its leaf; the next run sweeps it.
    t.run(&["eval", "1"]).ok();
    #[cfg(target_os = "linux")]
    {
        let root = std::env::var("SUGARBUN_CGROUP").unwrap();
        let leaf_prefix = format!("run-{}-", cli.id());
        assert!(
            !std::fs::read_dir(root)
                .unwrap()
                .flatten()
                .any(|e| e.file_name().to_string_lossy().starts_with(&leaf_prefix)),
            "the next run did not sweep the stale leaf"
        );
    }
}
