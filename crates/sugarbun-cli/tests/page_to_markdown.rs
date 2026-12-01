//! The page-to-markdown example (`examples/page-to-markdown`): linkedom's
//! worker build, Readability, and Turndown's browser build turn a page into
//! Markdown. The article comes from the local HTTPS server; one live run
//! fetches Wikipedia unless `SKIP_NETWORK_TESTS` is set.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Once;

use common::*;

fn example_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/page-to-markdown")
}

/// `npm ci` once per test process: a second one would delete `node_modules`
/// while another test bundles from it.
fn npm_ci() -> PathBuf {
    static ONCE: Once = Once::new();
    let dir = example_dir();
    ONCE.call_once(|| {
        let out = Command::new(std::env::var_os("SUGARBUN_NPM").unwrap_or_else(|| "npm".into()))
            .args(["ci", "--ignore-scripts", "--no-audit", "--no-fund"])
            .current_dir(&dir)
            .output()
            .expect("npm on PATH");
        assert!(
            out.status.success(),
            "npm ci in {} failed:\n{}",
            dir.display(),
            String::from_utf8_lossy(&out.stderr)
        );
    });
    dir
}

fn args(v: serde_json::Value) -> String {
    format!("--args={v}")
}

fn run(dir: &Path, entry: &str, server: &TlsServer, args: &str) -> Run {
    let mut argv = vec!["run".to_string(), entry.into(), args.into()];
    argv.extend(server.lab());
    let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
    sugarbun(&argv, dir, &[])
}

#[test]
fn the_article_becomes_markdown() {
    let dir = npm_ci();
    let server = tls_server();
    let url = server.url("/blog/article");
    let r = run(
        &dir,
        "page-to-markdown.ts",
        &server,
        &args(serde_json::json!({ "url": url })),
    );
    // jsdom would fail here on node:vm and node:fs; nothing may be an error.
    assert!(!r.stderr.contains("  error  "), "{}", r.stderr);
    let md = r.json();
    let md = md.as_str().expect("a Markdown string");
    eprintln!("{md}");

    assert!(md.starts_with("# Proofing Sugar Buns at Home\n\n"), "{md}");
    assert!(md.contains("\n## The first proof\n"), "{md}");
    assert!(md.contains("Sugar buns rise twice."), "{md}");
    for gone in [
        "About the bakery",
        "NAV-SIDEBAR",
        "FOOTER-JUNK",
        "analytics",
        "font-family",
    ] {
        assert!(!md.contains(gone), "{gone} should be dropped:\n{md}");
    }
    let origin = server.url("");
    assert!(
        md.contains(&format!(
            "[basic sugar bun recipe]({origin}/recipes/sugar-buns)"
        )),
        "{md}"
    );
    assert!(
        md.contains("[flour guide](https://flour.example/guide)"),
        "{md}"
    );
    assert!(
        md.contains(&format!(
            "![A tray of proofed buns]({origin}/blog/images/buns.jpg)"
        )),
        "{md}"
    );
    assert!(
        md.contains("Refrigerator: overnight, for more flavour"),
        "{md}"
    );
    assert!(
        md.contains(
            "```\nfor (const stage of [\"bulk\", \"shaped\"]) {\n  console.log(`check the ${stage} dough`);\n}\n```"
        ),
        "{md}"
    );
    assert!(
        md.contains("Fetched by: Mozilla/5.0 (compatible; sugarbun-page-to-markdown/0.1;"),
        "default User-Agent:\n{md}"
    );
}

#[test]
fn a_custom_user_agent_is_sent() {
    let dir = npm_ci();
    let server = tls_server();
    let a = args(serde_json::json!({
        "url": server.url("/blog/article"),
        "userAgent": "test-agent/2.0 (ops@example.com)",
    }));
    let md = run(&dir, "page-to-markdown.ts", &server, &a).json();
    assert!(
        md.as_str()
            .unwrap()
            .contains("Fetched by: test-agent/2.0 (ops@example.com)"),
        "{md}"
    );
}

#[test]
fn the_bundle_runs_without_node_modules() {
    let dir = npm_ci();
    let out = tempfile::tempdir().unwrap();
    let sugar = out.path().join("page-to-markdown.sugar");
    let r = sugarbun(
        &[
            "bundle",
            "page-to-markdown.ts",
            "-o",
            sugar.to_str().unwrap(),
        ],
        &dir,
        &[],
    );
    assert_eq!(r.code, 0, "bundle failed:\n{}", r.stderr);
    let script = std::fs::read_to_string(&sugar).unwrap();
    assert!(
        !script.contains("domino"),
        "Turndown's Node build was bundled"
    );

    let server = tls_server();
    let a = args(serde_json::json!({ "url": server.url("/blog/article") }));
    let md = run(out.path(), sugar.to_str().unwrap(), &server, &a).json();
    assert!(
        md.as_str()
            .unwrap()
            .starts_with("# Proofing Sugar Buns at Home"),
        "{md}"
    );
}

#[test]
fn errors_and_missing_grants() {
    let dir = npm_ci();
    let server = tls_server();
    let a = args(serde_json::json!({ "url": server.url("/missing") }));
    run(&dir, "page-to-markdown.ts", &server, &a).fails_with(1, "answered 404");

    let a = args(serde_json::json!({ "url": server.url("/blog/article") }));
    sugarbun(&["run", "page-to-markdown.ts", &a], &dir, &[]).fails_with(1, "is not a granted host");
}

#[test]
fn live_wikipedia() {
    if std::env::var_os("SKIP_NETWORK_TESTS").is_some() {
        eprintln!("skipping live_wikipedia: SKIP_NETWORK_TESTS is set");
        return;
    }
    let dir = npm_ci();
    let r = sugarbun(
        &[
            "run",
            "page-to-markdown.ts",
            "--allow-net=en.wikipedia.org",
            "--timeout-s=60",
            r#"--args={"url":"https://en.wikipedia.org/wiki/Markdown"}"#,
        ],
        &dir,
        &[],
    );
    if r.code != 0
        && r.stderr.contains("fetch failed")
        && std::env::var_os("REQUIRE_NETWORK_TESTS").is_none()
    {
        eprintln!(
            "skipping live_wikipedia: en.wikipedia.org unreachable\n{}",
            r.stderr
        );
        return;
    }
    let md = r.json();
    let md = md.as_str().unwrap();
    eprintln!("live: {} bytes\n{}", md.len(), &md[..md.len().min(600)]);
    assert!(md.starts_with("# Markdown\n"), "{md}");
    assert!(md.contains("lightweight markup language"), "{md}");
    assert!(md.contains("](https://en.wikipedia.org/wiki/"), "{md}");
}
