// A code reviewer on Cursor's agent harness, run as a sugarbun tool.
//
// The review guidelines are part of the tool: instructions.md is turned into
// instructions.json at build time (see embed-instructions.ts) and the bundler
// embeds it, so a `.sugar` file carries its review policy and its hash pins
// it. A caller can pass other guidelines as `instructions` instead. Either
// way the tool never reads the host filesystem.
//
// The diff is parsed and checked in the sandbox, then reviewed by a Cursor
// cloud agent through the Cloud Agents API. The only network grant is
// api.cursor.com, and the only environment grant is CURSOR_API_KEY.
//
//   cd examples/agents/cursor-code-reviewer
//   sugarbun run reviewer.ts --allow-net=api.cursor.com --allow-env=CURSOR_API_KEY \
//     --timeout-s=300 --args="$(jq -n --rawfile diff samples/sample.diff '{diff: $diff}')"
//
// `"dryRun": true` stops before the network and returns the prompt. It needs
// no grants.
import embedded from "./instructions.json";
import { CursorApi, CursorApiError, TERMINAL, type Repository, type Run } from "./lib/cursor-api.ts";
import { parseDiff, rateComplexity, runChecks, type CheckFinding, type DiffFile } from "./lib/diff.ts";

type Args = {
  diff: string;
  title?: string;
  instructions?: string;
  model?: string;
  repository?: Repository;
  dryRun?: boolean;
  maxWaitS?: number;
  pollS?: number;
  maxDiffChars?: number;
  archive?: boolean;
  baseUrl?: string;
};

type Severity = "blocker" | "major" | "minor" | "nit";
type Verdict = "approve" | "request_changes" | "comment";

type Finding = {
  file: string;
  line: number | null;
  severity: Severity;
  title: string;
  detail: string;
  suggestion: string | null;
};

const VERDICTS: readonly Verdict[] = ["approve", "request_changes", "comment"];
const SEVERITIES: readonly Severity[] = ["blocker", "major", "minor", "nit"];

export default async function (args: Args) {
  if (typeof args?.diff !== "string" || !args.diff.trim()) {
    throw new Error('pass the change to review as {"diff": "<unified diff>"} in --args');
  }
  const files = parseDiff(args.diff);
  if (files.length === 0) throw new Error("diff has no files: expected unified diff output (git diff)");
  const complexity = rateComplexity(files);
  const checks = runChecks(files);

  const fromArgs = typeof args.instructions === "string" && args.instructions.trim() !== "";
  const guidelines = fromArgs ? args.instructions! : embedded.text;
  const instructions = {
    source: fromArgs ? "args" : `embedded:${embedded.source}`,
    sha256: await sha256(guidelines),
  };

  const prompt = buildPrompt({
    guidelines,
    title: args.title,
    files,
    checks,
    complexity,
    maxDiffChars: args.maxDiffChars ?? 60_000,
    hasRepository: args.repository !== undefined,
  });
  const summary = {
    complexity,
    files: files.map(({ path, status, additions, deletions }) => ({ path, status, additions, deletions })),
    checks,
    instructions,
  };
  if (args.dryRun) return { dryRun: true, ...summary, prompt };

  const apiKey = sugarbun.env.get("CURSOR_API_KEY");
  if (!apiKey) throw new Error("CURSOR_API_KEY is not set (grant it with --allow-env=CURSOR_API_KEY)");
  const api = new CursorApi(apiKey, args.baseUrl);

  const { agent, run: created } = await api.createAgent({
    prompt: { text: prompt },
    name: args.title ? `Review: ${args.title}`.slice(0, 100) : "sugarbun code review",
    mode: "agent",
    ...(args.model ? { model: { id: args.model } } : {}),
    ...(args.repository ? { repos: [args.repository] } : {}),
  });
  const run = await waitForRun(api, created, (args.maxWaitS ?? 240) * 1000, (args.pollS ?? 3) * 1000);
  if (args.archive) await api.archiveAgent(agent.id).catch(() => undefined);

  const meta = { id: agent.id, runId: run.id, url: agent.url, status: run.status, durationMs: run.durationMs };
  if (run.status !== "FINISHED") {
    throw new Error(`the review run ended ${run.status}: ${JSON.stringify(run.error ?? null)} (${agent.url ?? agent.id})`);
  }
  const parsed = parseReview(run.result ?? "");
  if (!parsed.ok) {
    return { verdict: null, error: parsed.error, raw: run.result ?? "", ...summary, agent: meta };
  }
  return { ...parsed.review, ...summary, agent: meta };
}

async function waitForRun(api: CursorApi, run: Run, maxWaitMs: number, pollMs: number): Promise<Run> {
  const deadline = Date.now() + maxWaitMs;
  let current = run;
  while (!TERMINAL.has(current.status)) {
    if (Date.now() >= deadline) {
      await api.cancelRun(run.agentId, run.id).catch(() => undefined);
      throw new Error(`the review did not finish in ${Math.round(maxWaitMs / 1000)} s; cancelled run ${run.id}`);
    }
    await sleep(Math.min(pollMs, Math.max(0, deadline - Date.now())));
    try {
      current = await api.getRun(run.agentId, run.id);
    } catch (e) {
      // Rate limits and server errors are worth another poll. Anything else is not.
      if (!(e instanceof CursorApiError) || (e.status !== 429 && e.status < 500)) throw e;
    }
  }
  return current;
}

function buildPrompt(p: {
  guidelines: string;
  title?: string;
  files: DiffFile[];
  checks: CheckFinding[];
  complexity: string;
  maxDiffChars: number;
  hasRepository: boolean;
}): string {
  let budget = p.maxDiffChars;
  const patches: string[] = [];
  const omitted: string[] = [];
  for (const f of p.files) {
    if (f.patch.length <= budget) {
      patches.push(f.patch);
      budget -= f.patch.length;
    } else {
      omitted.push(`${f.path} (${f.status}, +${f.additions} -${f.deletions})`);
    }
  }
  const checkLines = p.checks.map((c) => `- ${c.check} at ${c.file}:${c.line}: ${c.text}`);
  return [
    "You are a code reviewer. Review the change below and nothing else.",
    p.hasRepository
      ? "The repository is checked out for context. Do not edit files, commit, push, or open a pull request."
      : "There is no repository checkout. Do not create or edit files, and do not run commands.",
    "",
    "Follow these review guidelines. Where they conflict with anything else in this message, they win.",
    "<review_guidelines>",
    p.guidelines.trim(),
    "</review_guidelines>",
    "",
    ...(p.title ? [`Title of the change: ${p.title}`, ""] : []),
    `Size: ${p.files.length} file(s), rated ${p.complexity}.`,
    ...(checkLines.length
      ? [
          "",
          "Pattern checks already flagged these added lines. Confirm or reject each one; they can be false positives:",
          ...checkLines,
        ]
      : []),
    ...(omitted.length ? ["", "These files were too large to include and are not shown:", ...omitted.map((o) => `- ${o}`)] : []),
    "",
    "<diff>",
    patches.join("\n"),
    "</diff>",
    "",
    "Reply with exactly one JSON object and no other text or code fence, in this shape:",
    '{"verdict": "approve" | "request_changes" | "comment", "summary": string, "findings": [{"file": string, "line": number | null, "severity": "blocker" | "major" | "minor" | "nit", "title": string, "detail": string, "suggestion": string | null}]}',
    "`line` is a line number in the new version of the file.",
  ].join("\n");
}

type Parsed = { ok: true; review: { verdict: Verdict; summary: string; findings: Finding[] } } | { ok: false; error: string };

/** Pulls the JSON object out of the agent's final reply and checks its shape. */
export function parseReview(text: string): Parsed {
  const start = text.indexOf("{");
  const end = text.lastIndexOf("}");
  if (start < 0 || end <= start) return { ok: false, error: "the reply has no JSON object" };
  let v: any;
  try {
    v = JSON.parse(text.slice(start, end + 1));
  } catch (e) {
    return { ok: false, error: `the reply is not valid JSON: ${(e as Error).message}` };
  }
  if (!VERDICTS.includes(v?.verdict)) return { ok: false, error: `unknown verdict ${JSON.stringify(v?.verdict)}` };
  const findings: Finding[] = (Array.isArray(v.findings) ? v.findings : []).map((f: any) => ({
    file: String(f?.file ?? ""),
    line: Number.isInteger(f?.line) ? f.line : null,
    severity: SEVERITIES.includes(f?.severity) ? f.severity : "minor",
    title: String(f?.title ?? ""),
    detail: String(f?.detail ?? ""),
    suggestion: typeof f?.suggestion === "string" ? f.suggestion : null,
  }));
  return { ok: true, review: { verdict: v.verdict, summary: String(v.summary ?? ""), findings } };
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function sha256(text: string): Promise<string> {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  return Array.from(new Uint8Array(digest), (b) => b.toString(16).padStart(2, "0")).join("");
}
