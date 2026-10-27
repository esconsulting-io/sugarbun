// Unified diff parsing and the checks that need no model. Everything here is
// plain string work, so it runs in the sandbox with no grants.

export type DiffFile = {
  path: string;
  status: "added" | "deleted" | "modified" | "renamed";
  additions: number;
  deletions: number;
  patch: string;
};

export type Complexity = "trivial" | "moderate" | "large";

export type CheckFinding = {
  check: "possible-secret" | "debug-logging" | "empty-catch" | "string-built-query";
  file: string;
  line: number;
  text: string;
};

export function parseDiff(diff: string): DiffFile[] {
  const files: DiffFile[] = [];
  let current: DiffFile | null = null;
  let lines: string[] = [];
  const flush = () => {
    if (current) {
      current.patch = lines.join("\n");
      files.push(current);
    }
  };
  for (const line of diff.replace(/\r\n/g, "\n").split("\n")) {
    const header = /^diff --git a\/(.+?) b\/(.+)$/.exec(line);
    if (header) {
      flush();
      current = {
        path: header[2],
        status: header[1] === header[2] ? "modified" : "renamed",
        additions: 0,
        deletions: 0,
        patch: "",
      };
      lines = [line];
      continue;
    }
    if (!current) {
      // A bare `---`/`+++` diff without `diff --git` lines.
      const plus = /^\+\+\+ (?:b\/)?(.+)$/.exec(line);
      if (plus && plus[1] !== "/dev/null") {
        current = { path: plus[1], status: "modified", additions: 0, deletions: 0, patch: "" };
        lines = [line];
      }
      continue;
    }
    lines.push(line);
    if (line.startsWith("new file mode")) current.status = "added";
    else if (line.startsWith("deleted file mode")) current.status = "deleted";
    else if (line.startsWith("+++") || line.startsWith("---")) continue;
    else if (line.startsWith("+")) current.additions++;
    else if (line.startsWith("-")) current.deletions++;
  }
  flush();
  return files;
}

// The same thresholds as the Agent SDK quickstart's PR reviewer.
export function rateComplexity(files: DiffFile[]): Complexity {
  const changed = files.reduce((n, f) => n + f.additions + f.deletions, 0);
  if (changed <= 25 && files.length <= 2) return "trivial";
  if (changed <= 400 && files.length <= 15) return "moderate";
  return "large";
}

const CHECKS: Array<{ check: CheckFinding["check"]; pattern: RegExp }> = [
  {
    check: "possible-secret",
    pattern:
      /(-----BEGIN [A-Z ]*PRIVATE KEY-----|AKIA[0-9A-Z]{16}|(?:api[_-]?key|secret|token|password)\w*\s*[:=]\s*["'`][^"'`\s]{12,}["'`])/i,
  },
  { check: "debug-logging", pattern: /\bconsole\.(?:log|debug)\(|\bdebugger;/ },
  { check: "empty-catch", pattern: /catch\s*(?:\([^)]*\))?\s*\{\s*\}/ },
  { check: "string-built-query", pattern: /\b(?:SELECT|INSERT|UPDATE|DELETE)\b[^"'`]*["'`]\s*\+/i },
];

// The result goes to stdout and into logs, so a suspected secret keeps only
// its first four characters.
function redact(text: string): string {
  return text
    .replace(/(["'`])([^"'`\s]{4})[^"'`\s]{4,}\1/g, "$1$2…$1")
    .replace(/(-----BEGIN [A-Z ]*PRIVATE KEY-----).*/, "$1…");
}

/** Runs each check on the added lines only, with new-file line numbers. */
export function runChecks(files: DiffFile[]): CheckFinding[] {
  const out: CheckFinding[] = [];
  for (const file of files) {
    let line = 0;
    for (const raw of file.patch.split("\n")) {
      const hunk = /^@@ -\d+(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(raw);
      if (hunk) {
        line = Number(hunk[1]);
        continue;
      }
      if (line === 0 || raw.startsWith("+++") || raw.startsWith("---")) continue;
      if (raw.startsWith("-") || raw.startsWith("\\")) continue;
      if (raw.startsWith("+")) {
        const text = raw.slice(1);
        for (const { check, pattern } of CHECKS) {
          if (!pattern.test(text)) continue;
          const shown = check === "possible-secret" ? redact(text) : text;
          out.push({ check, file: file.path, line, text: shown.trim().slice(0, 200) });
        }
      }
      line++;
    }
  }
  return out;
}
