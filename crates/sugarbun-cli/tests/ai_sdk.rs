//! The Vercel AI SDK (`ai` v6 from npm) through sugarbun: the example in
//! `examples/agents/vercel-ai-sdk` bundles, the SDK runs against a local mock of the
//! OpenAI chat completions API, and (only with a key) against OpenRouter.
//!
//! These install real packages from the npm registry with `npm ci`, the way
//! a developer prepares a tool before handing it to sugarbun.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use common::*;

/// Directories already installed by this test process. A second `npm ci`
/// would delete `node_modules` while another test bundles from it.
static NPM: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn example_dir() -> PathBuf {
    repo().join("examples/agents/vercel-ai-sdk")
}

fn npm_ci(dir: &Path) {
    let mut done = NPM.lock().unwrap_or_else(|e| e.into_inner());
    if done.iter().any(|d| d == dir) {
        return;
    }
    let out = Command::new(std::env::var_os("SUGARBUN_NPM").unwrap_or_else(|| "npm".into()))
        .args(["ci", "--ignore-scripts", "--no-audit", "--no-fund"])
        .current_dir(dir)
        .output()
        .expect("npm on PATH");
    assert!(
        out.status.success(),
        "npm ci in {} failed:\n{}",
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    done.push(dir.to_path_buf());
}

#[test]
fn the_example_bundles_and_loads() {
    let dir = example_dir();
    npm_ci(&dir);
    let out = tempfile::tempdir().unwrap();
    let sugar = out.path().join("agent.sugar");
    let r = sugarbun(
        &["bundle", "vercel-ai-sdk.ts", "-o", sugar.to_str().unwrap()],
        &dir,
        &[],
    );
    assert_eq!(r.code, 0, "bundle failed:\n{}", r.stderr);
    // The gateway's bare Buffer is a dependency warning, not an error.
    assert!(
        r.stderr.contains("\"Buffer\" in a dependency"),
        "{}",
        r.stderr
    );
    assert!(!r.stderr.contains("  error  "), "{}", r.stderr);

    // Loading the bundle evaluates all of `ai` and the provider. Without the
    // grant the tool stops at its own check, before any network.
    let r = sugarbun(&["run", sugar.to_str().unwrap()], &dir, &[]);
    r.fails_with(1, "OPENROUTER_API_TOKEN is not set");
    let r = sugarbun(
        &[
            "run",
            sugar.to_str().unwrap(),
            "--allow-env=OPENROUTER_API_TOKEN",
        ],
        &dir,
        &[("OPENROUTER_API_TOKEN", "not-a-real-key")],
    );
    r.fails_with(1, "openrouter.ai:443 is not a granted host");
}

#[test]
fn the_ai_sdk_runs_against_a_mock_server() {
    let dir = fixture("ai-sdk");
    npm_ci(&dir);
    let server = tls_server();
    let args = serde_json::json!({ "baseURL": server.url("/v1") }).to_string();
    let mut argv = vec![
        "run".to_string(),
        "tool.ts".into(),
        format!("--args={args}"),
    ];
    argv.extend(server.lab());
    let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
    let v = sugarbun(&argv, &dir, &[]).json();
    assert_eq!(v["text"], "6912", "{v}");
    assert_eq!(v["steps"], 2, "{v}");
    assert_eq!(v["calls"], serde_json::json!([{ "a": 1234, "b": 5678 }]));
    assert_eq!(
        v["object"],
        serde_json::json!({ "city": "Tokyo", "country": "Japan", "population": 37000000 })
    );
    assert_eq!(v["streamed"], "one, two, three", "{v}");
    assert_eq!(v["deltas"], 3, "{v}");
    assert_eq!(v["usage"]["totalTokens"], 5, "{v}");
}

/// Live, against OpenRouter, only when a key is in the environment. Uses the
/// example's default cheap model and short prompts. The key is passed to the
/// worker through `--allow-env` and never printed.
#[test]
fn live_openrouter() {
    let Some(key) = ["OPENROUTER_API_TOKEN", "OPEROUTER_API_OTKEN"]
        .iter()
        .find_map(|n| std::env::var(n).ok().filter(|v| !v.is_empty()))
    else {
        eprintln!("skipping live_openrouter: OPENROUTER_API_TOKEN is not set");
        return;
    };
    let dir = example_dir();
    npm_ci(&dir);
    for mode in ["text", "object", "stream"] {
        let args = format!(r#"--args={{"mode":"{mode}"}}"#);
        let r = sugarbun(
            &[
                "run",
                "--allow-net=openrouter.ai",
                "--allow-env=OPENROUTER_API_TOKEN",
                "--timeout-s=60",
                "vercel-ai-sdk.ts",
                &args,
            ],
            &dir,
            &[("OPENROUTER_API_TOKEN", &key)],
        );
        assert!(!r.stdout.contains(&key) && !r.stderr.contains(&key));
        let v = r.json();
        eprintln!("live {mode}: {v}");
        assert_eq!(v["mode"], mode);
        match mode {
            "text" => {
                assert!(v["text"].as_str().unwrap().contains("6912"), "{v}");
                assert_eq!(v["toolCalls"][0]["a"], 1234, "{v}");
            }
            "object" => assert!(v["object"]["city"].is_string(), "{v}"),
            _ => assert!(v["chunks"].as_u64().unwrap() >= 1, "{v}"),
        }
    }
}
