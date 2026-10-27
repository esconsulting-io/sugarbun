// The part of the Cursor Cloud Agents API (v1) a reviewer needs, over plain
// fetch. These are the same routes, headers, and statuses that
// `@cursor/sdk`'s cloud runtime (`CloudApiClient`) uses. The SDK itself can't
// load in sugarbun: it imports node:fs, node:child_process, node:net,
// node:sqlite, and more.
//
// Reference: https://cursor.com/docs/cloud-agent/api/endpoints

export const CURSOR_API = "https://api.cursor.com";

export type RunStatus =
  | "CREATING"
  | "RUNNING"
  | "WAITING_FOR_BACKGROUND_WORK"
  | "FINISHED"
  | "ERROR"
  | "CANCELLED"
  | "EXPIRED";

export const TERMINAL: ReadonlySet<RunStatus> = new Set(["FINISHED", "ERROR", "CANCELLED", "EXPIRED"]);

export type Run = {
  id: string;
  agentId: string;
  status: RunStatus;
  durationMs?: number;
  result?: string;
  error?: unknown;
};

export type Agent = { id: string; url?: string; latestRunId?: string };

export type Repository = { url: string; startingRef?: string; prUrl?: string };

export type CreateAgentRequest = {
  prompt: { text: string };
  model?: { id: string };
  name?: string;
  repos?: Repository[];
  mode?: "agent" | "plan";
};

export class CursorApiError extends Error {
  constructor(
    readonly endpoint: string,
    readonly status: number,
    readonly code: string,
    message: string,
  ) {
    super(`Cursor API ${endpoint}: ${status} [${code}] ${message}`);
  }
}

export class CursorApi {
  constructor(
    private readonly apiKey: string,
    private readonly baseUrl: string = CURSOR_API,
  ) {}

  createAgent(req: CreateAgentRequest): Promise<{ agent: Agent; run: Run }> {
    return this.request("POST", "/v1/agents", req);
  }

  getRun(agentId: string, runId: string): Promise<Run> {
    return this.request("GET", `/v1/agents/${enc(agentId)}/runs/${enc(runId)}`);
  }

  cancelRun(agentId: string, runId: string): Promise<{ id: string }> {
    return this.request("POST", `/v1/agents/${enc(agentId)}/runs/${enc(runId)}/cancel`);
  }

  archiveAgent(agentId: string): Promise<{ id: string }> {
    return this.request("POST", `/v1/agents/${enc(agentId)}/archive`);
  }

  private async request<T>(method: string, path: string, body?: unknown): Promise<T> {
    const endpoint = `${method} ${path}`;
    const headers: Record<string, string> = { Authorization: `Bearer ${this.apiKey}` };
    if (body !== undefined) headers["Content-Type"] = "application/json";
    const res = await fetch(`${this.baseUrl}${path}`, {
      method,
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    const text = await res.text();
    if (!res.ok) {
      let code = "unknown";
      let message = text || res.statusText;
      try {
        const parsed = JSON.parse(text);
        const err = parsed?.error ?? parsed;
        if (typeof err?.code === "string") code = err.code;
        if (typeof err?.message === "string") message = err.message;
      } catch {
        // Not JSON: keep the raw body as the message.
      }
      throw new CursorApiError(endpoint, res.status, code, message.slice(0, 500));
    }
    return (text ? JSON.parse(text) : {}) as T;
  }
}

function enc(s: string): string {
  return encodeURIComponent(s);
}
