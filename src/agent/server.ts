/**
 * The local agent companion: a small HTTP server on 127.0.0.1 that lets the
 * nocal web app run nocal's agent through Claude Code, Codex or Gemini CLI on
 * this computer. A browser cannot start a process, so the page asks this
 * server to.
 *
 * Every request must come from an allowed web origin, name this server in
 * its Host header, and (except status and pair) carry a paired token. See
 * `pairing.ts`. A run takes only the run token, MCP URL, prompts and model
 * from the page; the CLI's flags are fixed here.
 *
 * API (all JSON; errors are `{"error":{"code","message"}}`):
 *
 * | Route | Auth | Answer |
 * | `GET /v1/status[?nonce=][&pairNonce=]` | origin | `{companion, version, paired, proofs?, pairProofs?}` |
 * | `POST /v1/pair` `{code}` (half A) | origin | `{token}` |
 * | `GET /v1/harnesses[?force=1]` | token | `LocalHarness[]` |
 * | `POST /v1/runs` StartRequest | token | NDJSON `LocalAgentEvent`s, `done` last |
 * | `POST /v1/runs/<id>/stop` | token | 204 |
 *
 * Compatibility: /v1 only grows. A change adds a route, a field or a query
 * parameter, and never removes or renames one or changes what one means.
 * The page feature-detects with `version` from `GET /v1/status`. A change
 * that breaks an older page goes to a new prefix, /v2, next to /v1.
 */
import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";
import { originAllowed, hostAllowed, mcpUrlAllowed } from "./origins.js";
import { NONCE_RE, bearer, pairCodeProofs, pairingProofs, redeemPairCode, tokenValid } from "./pairing.js";
import { runLocalAgent, safeRunId } from "./runner.js";
import { HARNESSES } from "./harness.js";
import { isRecord } from "../json.js";
import { CODE_MISSING, HARNESS_IDS, MODEL_RE, HARNESS_NAMES, type HarnessId, type LocalAgentEvent, type LocalHarness, type StartRequest } from "./types.js";
import type { Located } from "./detect.js";

/** How long a detection result is reused before the CLIs are checked again. */
export const DETECT_CACHE_MS = 10 * 60 * 1000;
/** The largest request body. A system prompt plus a week packet fits easily. */
export const MAX_BODY_BYTES = 1024 * 1024;
const MAX_PROMPT_CHARS = 400_000;
/** The longest run budget a page may ask for. The API gives 420 s. */
export const MAX_BUDGET_SECONDS = 1800;
/** Runs at once. The API allows one running run per person anyway. */
export const DEFAULT_MAX_RUNS = 1;

export interface CompanionOptions {
  port: number;
  configDir: string;
  /** Exact web origins that may call the companion. */
  allowedOrigins: ReadonlySet<string>;
  /** API base URLs whose `/mcp` a run may use, beyond the default API. */
  apiUrls: readonly string[];
  /** The folder that holds one private folder per run. */
  runsDir: string;
  version: string;
  detect: () => Promise<LocalHarness[]>;
  /** How to start a CLI. See `locateHarness` in detect.ts. */
  locate: (harness: HarnessId) => Promise<Located>;
  now?: () => number;
  maxRuns?: number;
  killGraceMs?: number;
  log?: (line: string) => void;
}

export interface Companion {
  server: Server;
  port: number;
  /** Stops every run and closes the server. */
  close(): Promise<void>;
}

class HttpError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
  ) {
    super(message);
  }
}

const json = (res: ServerResponse, status: number, body: unknown) => {
  const text = JSON.stringify(body);
  res.writeHead(status, { "Content-Type": "application/json", "Content-Length": Buffer.byteLength(text) });
  res.end(text);
};

async function readJson(req: IncomingMessage): Promise<Record<string, unknown>> {
  const type = (req.headers["content-type"] ?? "").split(";")[0]!.trim().toLowerCase();
  // A JSON content type needs a CORS preflight, so a plain form post from any
  // page never reaches here.
  if (type !== "application/json") throw new HttpError(415, "bad_request", "Send JSON.");
  const chunks: Buffer[] = [];
  let size = 0;
  for await (const chunk of req) {
    size += (chunk as Buffer).length;
    if (size > MAX_BODY_BYTES) throw new HttpError(413, "bad_request", "The request is too large.");
    chunks.push(chunk as Buffer);
  }
  try {
    const value = JSON.parse(Buffer.concat(chunks).toString("utf8")) as unknown;
    if (isRecord(value)) return value;
  } catch {
    // Falls through.
  }
  throw new HttpError(400, "bad_request", "The body is not a JSON object.");
}

// `nocal_run_` is the API's run-token prefix; `nrt_` is the pre-release spelling.
export const RUN_TOKEN_RE = /^(nocal_run_|nrt_)[A-Za-z0-9_-]{16,124}$/;

/**
 * Checks a start request field by field: the web app's (the companion) and
 * the API's start answer (`nocal ask`). Nothing in it reaches the CLI's
 * command line except a plain model name and, for Codex, the MCP URL (only
 * nocal's own `/mcp`, quoted as a TOML string).
 */
export function validateStart(body: Record<string, unknown>, apiUrls: readonly string[]): StartRequest {
  const bad = (message: string) => new HttpError(400, "bad_request", message);
  const { runId, harness, model, systemPrompt, firstMessage, mcpUrl, runToken, budgetSeconds } = body;
  if (typeof runId !== "string" || !safeRunId(runId)) throw bad("runId must be a plain id.");
  if (typeof harness !== "string" || !(HARNESS_IDS as readonly string[]).includes(harness)) {
    throw bad("harness must be one of: " + HARNESS_IDS.join(", ") + ".");
  }
  if (model !== undefined && model !== null && (typeof model !== "string" || (model.trim() !== "" && !MODEL_RE.test(model.trim())))) {
    throw bad("model must be a plain model name.");
  }
  if (typeof systemPrompt !== "string" || !systemPrompt.trim() || systemPrompt.length > MAX_PROMPT_CHARS) {
    throw bad("systemPrompt is missing or too long.");
  }
  if (typeof firstMessage !== "string" || !firstMessage.trim() || firstMessage.length > MAX_PROMPT_CHARS) {
    throw bad("firstMessage is missing or too long.");
  }
  if (typeof mcpUrl !== "string" || !mcpUrlAllowed(mcpUrl, apiUrls)) {
    throw bad("mcpUrl must be nocal's /mcp endpoint.");
  }
  if (typeof runToken !== "string" || !RUN_TOKEN_RE.test(runToken)) throw bad("runToken is not a run token.");
  if (typeof budgetSeconds !== "number" || !Number.isInteger(budgetSeconds) || budgetSeconds < 1 || budgetSeconds > MAX_BUDGET_SECONDS) {
    throw bad(`budgetSeconds must be a whole number from 1 to ${MAX_BUDGET_SECONDS}.`);
  }
  return {
    runId,
    harness: harness as HarnessId,
    model: typeof model === "string" && model.trim() ? model.trim() : null,
    systemPrompt,
    firstMessage,
    // The parsed form, so the CLI gets the same URL that was checked.
    mcpUrl: new URL(mcpUrl).href,
    runToken,
    budgetSeconds,
  };
}

export function startCompanion(options: CompanionOptions): Promise<Companion> {
  const now = options.now ?? (() => Date.now());
  const maxRuns = options.maxRuns ?? DEFAULT_MAX_RUNS;
  const log = options.log ?? (() => undefined);
  const running = new Map<string, AbortController>();
  let detected: { at: number; harnesses: LocalHarness[] } | null = null;
  let detecting: Promise<LocalHarness[]> | null = null;
  // The real port once listening (tests listen on port 0).
  let boundPort = options.port;

  const detect = async (force: boolean): Promise<LocalHarness[]> => {
    if (!force && detected && now() - detected.at < DETECT_CACHE_MS) return detected.harnesses;
    detecting ??= options.detect().finally(() => {
      detecting = null;
    });
    const harnesses = await detecting;
    detected = { at: now(), harnesses };
    return harnesses;
  };

  const corsHeaders = (origin: string): Record<string, string> => ({
    "Access-Control-Allow-Origin": origin,
    Vary: "Origin",
  });

  const handle = async (req: IncomingMessage, res: ServerResponse): Promise<void> => {
    res.setHeader("Cache-Control", "no-store");
    res.setHeader("X-Content-Type-Options", "nosniff");
    const origin = req.headers.origin;
    // Refuse before anything else, without CORS headers, so the page learns nothing.
    if (!hostAllowed(req.headers.host, boundPort)) throw new HttpError(403, "forbidden", "Wrong host.");
    if (!originAllowed(origin, options.allowedOrigins)) throw new HttpError(403, "forbidden", "This page may not use the nocal agent companion.");
    for (const [key, value] of Object.entries(corsHeaders(origin))) res.setHeader(key, value);

    const url = new URL(req.url ?? "/", `http://${req.headers.host}`);
    const path = url.pathname.replace(/\/+$/, "");

    if (req.method === "OPTIONS") {
      res.setHeader("Access-Control-Allow-Methods", "GET, POST");
      res.setHeader("Access-Control-Allow-Headers", "Authorization, Content-Type");
      res.setHeader("Access-Control-Max-Age", "600");
      // Chrome's Private Network Access: an https page calling 127.0.0.1.
      if (req.headers["access-control-request-private-network"] === "true") {
        res.setHeader("Access-Control-Allow-Private-Network", "true");
      }
      res.writeHead(204);
      res.end();
      return;
    }

    const paired = () => tokenValid(options.configDir, bearer(req.headers.authorization), origin);

    if (req.method === "GET" && path === "/v1/status") {
      const body: Record<string, unknown> = { companion: "nocal", version: options.version, paired: await paired() };
      // Proof that this is the companion the page paired with. See pairing.ts.
      const nonce = url.searchParams.get("nonce");
      if (nonce !== null) {
        if (!NONCE_RE.test(nonce)) throw new HttpError(400, "bad_request", "nonce must be 16 to 128 URL-safe characters.");
        body.proofs = await pairingProofs(options.configDir, origin, nonce);
      }
      // Proof that this is the companion that made the open pair code, before the page sends it.
      const pairNonce = url.searchParams.get("pairNonce");
      if (pairNonce !== null) {
        if (!NONCE_RE.test(pairNonce)) throw new HttpError(400, "bad_request", "pairNonce must be 16 to 128 URL-safe characters.");
        body.pairProofs = await pairCodeProofs(options.configDir, pairNonce, now());
      }
      return json(res, 200, body);
    }
    if (req.method === "POST" && path === "/v1/pair") {
      const body = await readJson(req);
      if (typeof body.code !== "string" || body.code.length > 200) throw new HttpError(400, "bad_request", "Send the pair code.");
      const result = await redeemPairCode(options.configDir, body.code, origin, now());
      if (!result.ok) {
        log(`pair refused for ${origin}: ${result.reason}`);
        throw new HttpError(403, "pair_refused", "This pair code is wrong or has expired. Run `nocal agent pair` for a new one.");
      }
      log(`paired ${origin}`);
      return json(res, 200, { token: result.token });
    }

    if (!(await paired())) throw new HttpError(401, "not_paired", "Pair this page first: run `nocal agent pair`.");

    if (req.method === "GET" && path === "/v1/harnesses") {
      return json(res, 200, await detect(url.searchParams.get("force") === "1"));
    }
    if (req.method === "POST" && path === "/v1/runs") {
      return startRun(req, res);
    }
    const stop = /^\/v1\/runs\/([^/]+)\/stop$/.exec(path);
    if (req.method === "POST" && stop) {
      running.get(stop[1]!)?.abort();
      res.writeHead(204);
      res.end();
      return;
    }
    throw new HttpError(404, "not_found", "No such route.");
  };

  const startRun = async (req: IncomingMessage, res: ServerResponse): Promise<void> => {
    const run = validateStart(await readJson(req), options.apiUrls);
    if (running.has(run.runId)) throw new HttpError(409, "run_exists", "This run is already running.");
    if (running.size >= maxRuns) throw new HttpError(409, "busy", "Another local run is still running.");
    // Taken before `locate` waits, so a second request can't slip in, and a
    // page that leaves while it waits stops the run before it starts.
    const controller = new AbortController();
    running.set(run.runId, controller);
    let ended = false;
    res.on("close", () => {
      if (!ended) controller.abort();
    });
    try {
      const located = await options.locate(run.harness);
      const name = HARNESS_NAMES[run.harness];
      if (!located) throw new HttpError(424, CODE_MISSING, `${name} is not installed. ${HARNESSES[run.harness].installFix}`);
      if (!located.ok) {
        throw new HttpError(424, CODE_MISSING, `${name} is installed, but nocal can't start it: ${located.why} ${HARNESSES[run.harness].installFix}`);
      }
      // The page went away while `locate` waited.
      if (controller.signal.aborted || res.destroyed) return;
      log(`start ${run.runId}`);

      res.writeHead(200, { "Content-Type": "application/x-ndjson" });
      res.flushHeaders();
      const send = (event: LocalAgentEvent) => {
        if (event.type === "done") ended = true;
        if (!res.writableEnded && !res.destroyed) res.write(`${JSON.stringify(event)}\n`);
      };
      await runLocalAgent(
        run,
        {
          program: located.program,
          args: located.args,
          pathEnv: located.pathEnv,
          baseDir: options.runsDir,
          ...(options.killGraceMs !== undefined ? { killGraceMs: options.killGraceMs } : {}),
        },
        controller.signal,
        send,
      );
      res.end();
      log(`ended ${run.runId}`);
    } finally {
      ended = true;
      running.delete(run.runId);
    }
  };

  const server = createServer((req, res) => {
    handle(req, res).catch((error: unknown) => {
      if (res.headersSent) {
        res.end();
        return;
      }
      if (error instanceof HttpError) return json(res, error.status, { error: { code: error.code, message: error.message } });
      log(`error: ${(error as Error).message}`);
      json(res, 500, { error: { code: "error", message: "The companion hit an error." } });
    });
  });
  server.maxConnections = 64;

  return new Promise((resolve, reject) => {
    server.once("error", reject);
    // Loopback only: never reachable from the network.
    server.listen(options.port, "127.0.0.1", () => {
      server.off("error", reject);
      const port = (server.address() as AddressInfo).port;
      boundPort = port;
      resolve({
        server,
        port,
        close: async () => {
          for (const controller of running.values()) controller.abort();
          // Give the runs a moment to report and clean up.
          const deadline = Date.now() + (options.killGraceMs ?? 3000) + 1000;
          while (running.size > 0 && Date.now() < deadline) await new Promise((r) => setTimeout(r, 50));
          server.closeAllConnections();
          await new Promise<void>((r) => server.close(() => r()));
        },
      });
    });
  });
}
