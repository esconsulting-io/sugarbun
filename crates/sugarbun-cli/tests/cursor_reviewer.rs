//! The Cursor code reviewer example in `examples/agents/cursor-code-reviewer`:
//! the embedded guidelines stay in step with `instructions.md`, a dry run
//! needs no grants, the bundle carries the guidelines and asks for exactly
//! its two grants, and a review runs end to end against a local mock of the
//! Cloud Agents API. Only `live_cursor_api` talks to Cursor, and only with a
//! key.

mod common;

use std::path::{Path, PathBuf};

use common::*;
use serde_json::{Value, json};

fn example_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/agents/cursor-code-reviewer")
}

fn sample_diff() -> String {
    std::fs::read_to_string(example_dir().join("samples/sample.diff")).unwrap()
}

fn guidelines() -> String {
    std::fs::read_to_string(example_dir().join("instructions.md")).unwrap()
}

fn review(args: Value, extra: &[String], env: &[(&str, &str)]) -> Run {
    let mut argv = vec![
        "run".to_string(),
        "reviewer.ts".into(),
        format!("--args={args}"),
    ];
    argv.extend(extra.iter().cloned());
    let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
    sugarbun(&argv, &example_dir(), env)
}

/// A reply the way an agent tends to write one: a sentence, then the object
/// in a fence.
fn agent_reply() -> String {
    let review = json!({
        "verdict": "request_changes",
        "summary": "Hard-coded mail key and an injectable ORDER BY.",
        "findings": [
            {"file": "src/mail.ts", "line": 1, "severity": "blocker", "title": "Secret in source",
             "detail": "MAIL_API_KEY is committed.", "suggestion": "Read it from the environment."},
            {"file": "src/routes/users.ts", "line": 14, "severity": "blocker", "title": "SQL injection",
             "detail": "sort comes from the query string.", "suggestion": null},
            {"file": "src/routes/users.ts", "line": "19", "severity": "loud", "title": "Logs the body",
             "detail": "Prints the whole request body."}
        ]
    });
    format!("Here is my review.\n```json\n{review:#}\n```")
}

#[test]
fn the_embedded_guidelines_match_instructions_md() {
    let r = sugarbun(
        &[
            "run",
            "embed-instructions.ts",
            "--allow-read=instructions.md",
        ],
        &example_dir(),
        &[],
    );
    let fresh = r.json();
    let committed: Value = serde_json::from_str(
        &std::fs::read_to_string(example_dir().join("instructions.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        fresh, committed,
        "instructions.json is stale: rerun embed-instructions.ts (see examples/README.md)"
    );
    assert_eq!(committed["text"], guidelines());

    // Without the grant the build step can't read the file.
    sugarbun(&["run", "embed-instructions.ts"], &example_dir(), &[])
        .fails_with(1, "instructions.md");
}

#[test]
fn a_dry_run_needs_no_grants() {
    let v = review(json!({"diff": sample_diff(), "dryRun": true}), &[], &[]).json();
    assert_eq!(v["complexity"], "moderate", "{v}");
    assert_eq!(
        v["files"][1],
        json!({"path": "src/mail.ts", "status": "added", "additions": 12, "deletions": 0})
    );
    let checks: Vec<(String, u64)> = v["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["check"].as_str().unwrap().to_string(),
                c["line"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        checks,
        [
            ("string-built-query".to_string(), 14),
            ("debug-logging".into(), 19),
            ("empty-catch".into(), 24),
            ("possible-secret".into(), 1),
        ]
    );
    assert_eq!(v["instructions"]["source"], "embedded:instructions.md");
    let prompt = v["prompt"].as_str().unwrap();
    assert!(prompt.contains(guidelines().trim()), "{prompt}");
    assert!(
        prompt.contains("+  const sort = req.query.sort ?? \"name\";"),
        "{prompt}"
    );
    // The pattern check's own report redacts the value it matched.
    let checks = v["checks"].to_string();
    assert!(!checks.contains("mk_prod_7f3a"), "{checks}");
}

#[test]
fn guidelines_passed_as_input_replace_the_embedded_ones() {
    let mine = "# House rules\n\nOnly flag missing tests.\n";
    let v = review(
        json!({"diff": sample_diff(), "dryRun": true, "instructions": mine}),
        &[],
        &[],
    )
    .json();
    assert_eq!(v["instructions"]["source"], "args");
    let prompt = v["prompt"].as_str().unwrap();
    assert!(prompt.contains("Only flag missing tests."), "{prompt}");
    assert!(!prompt.contains("What blocks a merge"), "{prompt}");
}

#[test]
fn the_bundle_carries_the_guidelines_and_asks_for_two_grants() {
    let out = tempfile::tempdir().unwrap();
    let sugar = out.path().join("reviewer.sugar");
    let r = sugarbun(
        &["bundle", "reviewer.ts", "-o", sugar.to_str().unwrap()],
        &example_dir(),
        &[],
    );
    assert_eq!(r.code, 0, "bundle failed:\n{}", r.stderr);
    let bytes = std::fs::read_to_string(&sugar).unwrap();
    assert!(bytes.contains("What blocks a merge"));

    // The bundle runs from anywhere: nothing is read from the example directory.
    let args = format!("--args={}", json!({"diff": sample_diff()}));
    let sugar = sugar.to_str().unwrap();
    sugarbun(&["run", sugar, &args], out.path(), &[]).fails_with(1, "CURSOR_API_KEY is not set");
    sugarbun(
        &["run", sugar, &args, "--allow-env=CURSOR_API_KEY"],
        out.path(),
        &[("CURSOR_API_KEY", "not-a-real-key")],
    )
    .fails_with(1, "api.cursor.com:443 is not in --allow-net");
}

#[test]
fn a_review_runs_against_a_mock_cursor_api() {
    let server = tls_server();
    server.cursor.lock().unwrap().result = agent_reply();
    let args = json!({
        "diff": sample_diff(),
        "title": "List users, send a welcome mail",
        "model": "composer-2.5",
        "baseUrl": server.url(""),
        "pollS": 0.05,
        "archive": true,
    });
    let mut grants = server.lab();
    grants.push("--allow-env=CURSOR_API_KEY".into());
    let v = review(args, &grants, &[("CURSOR_API_KEY", "test-key")]).json();

    assert_eq!(v["verdict"], "request_changes", "{v}");
    assert_eq!(v["findings"].as_array().unwrap().len(), 3, "{v}");
    assert_eq!(v["findings"][0]["severity"], "blocker");
    // A bad line or severity is normalized, not trusted.
    assert_eq!(v["findings"][2]["line"], Value::Null);
    assert_eq!(v["findings"][2]["severity"], "minor");
    assert_eq!(v["findings"][2]["suggestion"], Value::Null);
    assert_eq!(v["agent"]["id"], "bc-mock");
    assert_eq!(v["agent"]["runId"], "run-mock");
    assert_eq!(v["agent"]["status"], "FINISHED");
    assert_eq!(v["checks"].as_array().unwrap().len(), 4);

    let m = server.cursor.lock().unwrap();
    assert_eq!(m.created.len(), 1);
    let req = &m.created[0];
    assert_eq!(req["model"], json!({"id": "composer-2.5"}));
    assert_eq!(req["name"], "Review: List users, send a welcome mail");
    assert!(req.get("repos").is_none(), "a no-repo agent: {req}");
    let prompt = req["prompt"]["text"].as_str().unwrap();
    assert!(prompt.contains(guidelines().trim()));
    assert!(prompt.contains("diff --git a/src/mail.ts b/src/mail.ts"));
    assert!(prompt.contains("possible-secret at src/mail.ts:1"));
    assert!(m.polls >= 2, "polls: {}", m.polls);
    assert_eq!((m.cancelled, m.archived), (0, 1));
}

#[test]
fn a_reply_without_json_comes_back_raw() {
    let server = tls_server();
    server.cursor.lock().unwrap().result = "Looks fine to me.".into();
    let mut grants = server.lab();
    grants.push("--allow-env=CURSOR_API_KEY".into());
    let args = json!({"diff": sample_diff(), "baseUrl": server.url(""), "pollS": 0.05});
    let v = review(args, &grants, &[("CURSOR_API_KEY", "test-key")]).json();
    assert_eq!(v["verdict"], Value::Null);
    assert_eq!(v["raw"], "Looks fine to me.");
    assert_eq!(v["error"], "the reply has no JSON object");
}

#[test]
fn a_failed_run_and_a_bad_key_fail_the_tool() {
    let server = tls_server();
    server.cursor.lock().unwrap().final_status = "ERROR".into();
    let mut grants = server.lab();
    grants.push("--allow-env=CURSOR_API_KEY".into());
    let args = json!({"diff": sample_diff(), "baseUrl": server.url(""), "pollS": 0.05});
    review(args.clone(), &grants, &[("CURSOR_API_KEY", "test-key")])
        .fails_with(1, "the review run ended ERROR");
    review(args, &grants, &[("CURSOR_API_KEY", "wrong-key")])
        .fails_with(1, "POST /v1/agents: 401 [unauthorized] Invalid API key");
}

#[test]
fn a_run_past_max_wait_is_cancelled() {
    let server = tls_server();
    server.cursor.lock().unwrap().finish_after_polls = usize::MAX;
    let mut grants = server.lab();
    grants.push("--allow-env=CURSOR_API_KEY".into());
    let args =
        json!({"diff": sample_diff(), "baseUrl": server.url(""), "pollS": 0.05, "maxWaitS": 0.5});
    review(args, &grants, &[("CURSOR_API_KEY", "test-key")]).fails_with(
        1,
        "the review did not finish in 1 s; cancelled run run-mock",
    );
    assert_eq!(server.cursor.lock().unwrap().cancelled, 1);
}

/// Live, against api.cursor.com, only when `CURSOR_API_KEY` is set. It
/// starts a no-repo cloud agent, which has to be enabled for the key's
/// account or team, and it is billed like any cloud agent run.
#[test]
fn live_cursor_api() {
    let Some(key) = std::env::var("CURSOR_API_KEY")
        .ok()
        .filter(|v| !v.is_empty())
    else {
        eprintln!("skipping live_cursor_api: CURSOR_API_KEY is not set");
        return;
    };
    let r = review(
        json!({"diff": sample_diff(), "title": "List users, send a welcome mail", "archive": true}),
        &[
            "--allow-net=api.cursor.com".into(),
            "--allow-env=CURSOR_API_KEY".into(),
            "--timeout-s=300".into(),
        ],
        &[("CURSOR_API_KEY", &key)],
    );
    assert!(!r.stdout.contains(&key) && !r.stderr.contains(&key));
    let v = r.json();
    eprintln!("live review: {v:#}");
    assert!(v["verdict"].is_string(), "{v}");
    assert_eq!(v["agent"]["status"], "FINISHED");
}
