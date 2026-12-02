import { createHash, createHmac } from "node:crypto";
import { existsSync, mkdtempSync, readFileSync, readdirSync } from "node:fs";
import { request as httpRequest } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { newPairCode, splitPairCode } from "../src/agent/pairing.js";
import { MAX_BODY_BYTES, startCompanion, type Companion } from "../src/agent/server.js";
import type { LocalAgentEvent } from "../src/agent/types.js";

const FAKE = new URL("./fixtures/fake-claude.mjs", import.meta.url).pathname;
const PORT = 5193;
const ORIGIN = "http://localhost:5175";

interface Reply {
  status: number;
  headers: Record<string, string | string[] | undefined>;
  body: string;
}

/** A raw HTTP call, so the test can set Origin and Host like a browser would. */
function call(
  method: string,
  path: string,
  options: { headers?: Record<string, string>; body?: unknown; onLine?: (line: string) => void } = {},
): Promise<Reply> {
  return new Promise((resolve, reject) => {
    const body = options.body === undefined ? undefined : JSON.stringify(options.body);
    const req = httpRequest(
      {
        host: "127.0.0.1",
        port: PORT,
        method,
        path,
        headers: {
          Origin: ORIGIN,
          ...(body ? { "Content-Type": "application/json" } : {}),
          ...options.headers,
        },
      },
      (res) => {
        let text = "";
        let pending = "";
        res.setEncoding("utf8");
        res.on("data", (chunk: string) => {
          text += chunk;
          pending += chunk;
          const lines = pending.split("\n");
          pending = lines.pop() ?? "";
          for (const line of lines) if (line) options.onLine?.(line);
        });
        res.on("end", () => resolve({ status: res.statusCode ?? 0, headers: res.headers, body: text }));
      },
    );
    req.on("error", reject);
    if (body) req.write(body);
    req.end();
  });
}

const runBody = (runId: string) => ({
  runId,
  harness: "claude_code",
  model: "sonnet",
  systemPrompt: "You are nocal.",
  firstMessage: "What's on tomorrow?",
  mcpUrl: "http://localhost:8000/mcp",
  runToken: "nocal_run_abcdefghijklmnopqrstuvwxyz",
  budgetSeconds: 60,
});

const events = (body: string): LocalAgentEvent[] =>
  body
    .split("\n")
    .filter(Boolean)
    .map((l) => JSON.parse(l) as LocalAgentEvent);

describe("companion server", () => {
  let companion: Companion;
  let config: string;
  let runsDir: string;
  let token: string;
  let out: string;
  let logLines: string[];
  let pairCode: string;

  let located: Awaited<ReturnType<Parameters<typeof startCompanion>[0]["locate"]>>;
  let locate: () => Promise<typeof located>;

  beforeEach(async () => {
    located = { ok: true, program: FAKE, args: [], pathEnv: process.env.PATH ?? "" };
    locate = async () => located;
    config = mkdtempSync(join(tmpdir(), "nocal-companion-"));
    runsDir = join(mkdtempSync(join(tmpdir(), "nocal-runs-")), "runs");
    out = join(config, "fake-out.json");
    vi.stubEnv("FAKE_CLAUDE_OUT", out);
    vi.stubEnv("FAKE_CLAUDE_MODE", "ok");
    logLines = [];
    companion = await startCompanion({
      port: PORT,
      configDir: config,
      allowedOrigins: new Set([ORIGIN, "https://go.nocal.app"]),
      apiUrls: ["http://localhost:8000"],
      runsDir,
      version: "0.0.0-test",
      detect: async () => [{ id: "claude_code", name: "Claude Code", path: FAKE, version: "2.1.333", loggedIn: true, problems: [] }],
      locate: async () => locate(),
      killGraceMs: 500,
      log: (line) => logLines.push(line),
    });
    pairCode = await newPairCode(config, Date.now());
    const paired = await call("POST", "/v1/pair", { body: { code: splitPairCode(pairCode)!.a } });
    token = (JSON.parse(paired.body) as { token: string }).token;
  });

  afterEach(async () => {
    await companion.close();
  });

  const auth = () => ({ Authorization: `Bearer ${token}` });

  it("answers a Private Network Access preflight for an allowed origin", async () => {
    const res = await call("OPTIONS", "/v1/runs", {
      headers: {
        "Access-Control-Request-Method": "POST",
        "Access-Control-Request-Headers": "authorization, content-type",
        "Access-Control-Request-Private-Network": "true",
      },
    });
    expect(res.status).toBe(204);
    expect(res.headers["access-control-allow-origin"]).toBe(ORIGIN);
    expect(res.headers["access-control-allow-private-network"]).toBe("true");
    expect(res.headers["access-control-allow-headers"]).toMatch(/Authorization/);
  });

  it("refuses another origin, no origin, and a rebound Host", async () => {
    const evil = await call("OPTIONS", "/v1/runs", { headers: { Origin: "https://evil.com", "Access-Control-Request-Private-Network": "true" } });
    expect(evil.status).toBe(403);
    expect(evil.headers["access-control-allow-origin"]).toBeUndefined();
    expect(evil.headers["access-control-allow-private-network"]).toBeUndefined();
    expect((await call("GET", "/v1/status", { headers: { Origin: "" } })).status).toBe(403);
    expect((await call("GET", "/v1/status", { headers: { Host: `evil.com:${PORT}` } })).status).toBe(403);
    expect((await call("POST", "/v1/runs", { headers: { Origin: "https://evil.com", ...auth() }, body: runBody("r0") })).status).toBe(403);
  });

  it("needs a paired token for this origin", async () => {
    expect(JSON.parse((await call("GET", "/v1/status")).body)).toMatchObject({ companion: "nocal", paired: false });
    expect(JSON.parse((await call("GET", "/v1/status", { headers: auth() })).body)).toMatchObject({ paired: true });
    expect((await call("GET", "/v1/harnesses")).status).toBe(401);
    // The token belongs to the dev origin, not to the production one.
    expect((await call("GET", "/v1/harnesses", { headers: { ...auth(), Origin: "https://go.nocal.app" } })).status).toBe(401);
    const list = await call("GET", "/v1/harnesses", { headers: auth() });
    expect(list.status).toBe(200);
    expect(JSON.parse(list.body)).toMatchObject([{ id: "claude_code", loggedIn: true }]);
  });

  it("refuses a wrong pair code and a form post", async () => {
    const wrong = await call("POST", "/v1/pair", { body: { code: "guess" } });
    expect(wrong.status).toBe(403);
    expect(JSON.parse(wrong.body)).toMatchObject({ error: { code: "pair_refused" } });
    const form = await call("POST", "/v1/pair", { headers: { "Content-Type": "text/plain" }, body: { code: "x" } });
    expect(form.status).toBe(415);
  });

  it("starts node with the entry file first, as for an npm shim on Windows", async () => {
    located = { ok: true, program: process.execPath, args: [FAKE], pathEnv: process.env.PATH ?? "" };
    const res = await call("POST", "/v1/runs", { headers: auth(), body: runBody("run-node") });
    expect(events(res.body).at(-1)).toMatchObject({ type: "done", ok: true, resultText: "Second." });
    const seen = JSON.parse(readFileSync(out, "utf8")) as { args: string[] };
    expect(seen.args).toContain("--strict-mcp-config");
  });

  it("refuses a CLI it can't start without a shell, and says why", async () => {
    located = { ok: false, why: "C:\\npm\\claude.cmd is not an npm shim nocal can read, and nocal never starts a CLI through a shell." };
    const res = await call("POST", "/v1/runs", { headers: auth(), body: runBody("run-shim") });
    expect(res.status).toBe(424);
    const message = (JSON.parse(res.body) as { error: { code: string; message: string } }).error;
    expect(message.code).toBe("harness_missing");
    expect(message.message).toMatch(/^Claude Code is installed, but nocal can't start it: .*never starts a CLI through a shell\. Install Claude Code \(https:/);
  });

  it("names the missing CLI and how to install it, with no code prefix", async () => {
    located = null;
    const res = await call("POST", "/v1/runs", { headers: auth(), body: runBody("run-missing") });
    expect(res.status).toBe(424);
    expect(JSON.parse(res.body)).toEqual({
      error: { code: "harness_missing", message: "Claude Code is not installed. Install Claude Code (https://claude.com/claude-code), then run `claude` once and log in." },
    });
  });

  it("does not start a run when the page leaves while the CLI is looked up", async () => {
    let release!: () => void;
    const waiting = new Promise<void>((r) => (release = r));
    let asked!: () => void;
    const lookedUp = new Promise<void>((r) => (asked = r));
    locate = async () => {
      asked();
      await waiting;
      return located;
    };
    const req = httpRequest({
      host: "127.0.0.1",
      port: PORT,
      method: "POST",
      path: "/v1/runs",
      headers: { Origin: ORIGIN, "Content-Type": "application/json", ...auth() },
    });
    req.on("error", () => undefined);
    req.end(JSON.stringify(runBody("run-gone")));
    await lookedUp;
    // The slot is taken while it waits.
    expect((await call("POST", "/v1/runs", { headers: auth(), body: runBody("run-other") })).status).toBe(409);
    req.destroy();
    await new Promise((r) => setTimeout(r, 50));
    release();
    await vi.waitFor(() => expect(logLines.some((l) => l.startsWith("start"))).toBe(false));
    await new Promise((r) => setTimeout(r, 100));
    expect(logLines.some((l) => l.includes("run-gone"))).toBe(false);
    expect(existsSync(out)).toBe(false);
    // The slot is free again.
    locate = async () => located;
    expect((await call("POST", "/v1/runs", { headers: auth(), body: runBody("run-after") })).status).toBe(200);
  });

  it("runs the CLI with the safe flags and streams its events", async () => {
    const res = await call("POST", "/v1/runs", { headers: auth(), body: runBody("run-ok") });
    expect(res.status).toBe(200);
    expect(res.headers["content-type"]).toBe("application/x-ndjson");
    expect(events(res.body)).toEqual([
      { type: "started", model: "claude-test" },
      { type: "text", text: "First." },
      { type: "text", text: "Second." },
      { type: "done", ok: true, error: null, errorCode: null, resultText: "Second.", inputTokens: 10, outputTokens: 5 },
    ]);
    const seen = JSON.parse(readFileSync(out, "utf8")) as { args: string[]; cwd: string; stdin: string; mcp: unknown };
    expect(seen.args).toContain("--strict-mcp-config");
    expect(seen.args.slice(seen.args.indexOf("--tools"), seen.args.indexOf("--tools") + 2)).toEqual(["--tools", ""]);
    expect(seen.args.slice(-2)).toEqual(["--model", "sonnet"]);
    expect(seen.stdin).toBe("What's on tomorrow?");
    // The user's ~/.claude/CLAUDE.md stays out of the run.
    expect((seen as { disableClaudeMds?: string }).disableClaudeMds).toBe("1");
    expect(seen.args).not.toContain("--bare");
    expect(seen.args).not.toContain("--safe-mode");
    expect(seen.mcp).toEqual({
      mcpServers: { nocal: { type: "http", url: "http://localhost:8000/mcp", headers: { Authorization: "Bearer nocal_run_abcdefghijklmnopqrstuvwxyz" } } },
    });
    // The run folder is gone.
    expect(existsSync(seen.cwd)).toBe(false);
    expect(readdirSync(runsDir)).toEqual([]);
  });

  it("reports a CLI failure with the stderr tail", async () => {
    vi.stubEnv("FAKE_CLAUDE_MODE", "fail");
    const res = await call("POST", "/v1/runs", { headers: auth(), body: runBody("run-fail") });
    const all = events(res.body);
    expect(all[0]).toEqual({ type: "stderr", tail: "line 1\nNot logged in. Please run /login" });
    expect(all[1]).toMatchObject({ type: "done", ok: false, errorCode: "harness_not_logged_in" });
  });

  it("stops a run and its whole process group, and limits runs to one", async () => {
    vi.stubEnv("FAKE_CLAUDE_MODE", "hang");
    const childFile = join(config, "child.pid");
    vi.stubEnv("FAKE_CLAUDE_CHILD", childFile);
    let started!: () => void;
    const isStarted = new Promise<void>((r) => (started = r));
    const running = call("POST", "/v1/runs", {
      headers: auth(),
      body: runBody("run-hang"),
      onLine: (line) => {
        if (line.includes('"started"')) started();
      },
    });
    await isStarted;

    const busy = await call("POST", "/v1/runs", { headers: auth(), body: runBody("run-two") });
    expect(busy.status).toBe(409);
    expect(JSON.parse(busy.body)).toMatchObject({ error: { code: "busy" } });

    await vi.waitFor(() => expect(existsSync(childFile)).toBe(true));
    const childPid = Number(readFileSync(childFile, "utf8"));
    expect((await call("POST", "/v1/runs/run-hang/stop", { headers: auth(), body: {} })).status).toBe(204);
    const res = await running;
    expect(events(res.body).at(-1)).toMatchObject({ type: "done", ok: false, errorCode: "stopped", error: "Stopped." });
    await vi.waitFor(() => expect(() => process.kill(childPid, 0)).toThrow());
  });

  it("stops a run at its budget", async () => {
    vi.stubEnv("FAKE_CLAUDE_MODE", "hang");
    const res = await call("POST", "/v1/runs", { headers: auth(), body: { ...runBody("run-budget"), budgetSeconds: 1 } });
    expect(events(res.body).at(-1)).toMatchObject({ type: "done", ok: false, errorCode: "budget_exceeded" });
  });

  it("refuses arbitrary flags and other MCP servers", async () => {
    for (const change of [{ model: "--dangerously-skip-permissions" }, { mcpUrl: "https://evil.com/mcp" }, { harness: "bash" }]) {
      const res = await call("POST", "/v1/runs", { headers: auth(), body: { ...runBody("run-bad"), ...change } });
      expect(res.status).toBe(400);
    }
    expect(existsSync(out)).toBe(false);
  });

  it("proves it holds the pairing before the page sends its token", async () => {
    const nonce = "abcdefghijklmnop0123456789_-";
    const res = await call("GET", `/v1/status?nonce=${nonce}`);
    expect(res.status).toBe(200);
    const body = JSON.parse(res.body) as { paired: boolean; proofs: string[] };
    expect(body.paired).toBe(false);
    const key = createHash("sha256").update(token).digest("hex");
    expect(body.proofs).toContain(createHmac("sha256", key).update(nonce).digest("hex"));
    // Another allowed origin has no pairing, so no proof.
    const other = await call("GET", `/v1/status?nonce=${nonce}`, { headers: { Origin: "https://go.nocal.app" } });
    expect((JSON.parse(other.body) as { proofs: string[] }).proofs).toEqual([]);
    expect((await call("GET", "/v1/status?nonce=short")).status).toBe(400);
  });

  it("proves it made the open pair code before the page sends half A", async () => {
    const code = await newPairCode(config, Date.now());
    const { b } = splitPairCode(code)!;
    const pairNonce = "q".repeat(24);
    const res = await call("GET", `/v1/status?pairNonce=${pairNonce}`);
    expect(res.status).toBe(200);
    const body = JSON.parse(res.body) as { pairProofs: string[]; proofs?: string[] };
    const key = createHash("sha256").update(b).digest("hex");
    expect(body.pairProofs).toEqual([createHmac("sha256", key).update(pairNonce).digest("hex")]);
    // The token proof is separate and only comes with `nonce`.
    expect(body.proofs).toBeUndefined();
    expect((await call("GET", "/v1/status?pairNonce=short")).status).toBe(400);
    // Without the query, no pairProofs field.
    expect(JSON.parse((await call("GET", "/v1/status")).body)).not.toHaveProperty("pairProofs");
  });

  it("refuses a body over 1 MB", async () => {
    const res = await call("POST", "/v1/runs", {
      headers: auth(),
      body: { ...runBody("big"), systemPrompt: "x".repeat(MAX_BODY_BYTES + 10) },
    });
    expect(res.status).toBe(413);
    expect(existsSync(out)).toBe(false);
  });

  it("never writes tokens or codes to the log", async () => {
    await call("POST", "/v1/pair", { body: { code: "wrong-code-value-123" } });
    await call("POST", "/v1/runs", { headers: auth(), body: runBody("run-log") });
    const text = logLines.join("\n");
    expect(text).toContain("paired http://localhost:5175");
    expect(text).toContain("start run-log");
    for (const secret of [token, pairCode, "wrong-code-value-123", "nocal_run_abcdefghijklmnopqrstuvwxyz", "nca_"]) {
      expect(text).not.toContain(secret);
    }
  });
});
