/**
 * Codex CLI: the flags, the files in the run folder, and the `--json` stream
 * parser. It matches the nocal desktop app, so the web app and the desktop
 * app run the CLI the same way. Flags checked
 * against `codex exec --help` and `codex features list` (v0.169.0), and with
 * a probe run against a fake MCP server.
 */
import { join } from "node:path";
import { writePrivateText } from "../private-file.js";
import { errorCode } from "./types.js";
import type { LocalAgentEvent, StartRequest } from "./types.js";
import type { StreamParser } from "./harness.js";

export const INSTALL_FIX = "Install Codex (https://developers.openai.com/codex/cli), then run `codex login`.";
export const LOGIN_FIX = "Run `codex login` in a terminal.";

export const SYSTEM_FILE = "system.md";
/** Carries the run token. Codex reads the MCP bearer token from it, so the token is never on the command line. */
export const TOKEN_ENV = "NOCAL_RUN_TOKEN";

/**
 * Features that give the model a tool other than nocal's MCP server: shell,
 * apps, plugins, browsers, images, hooks, memories, sub-agents and so on.
 * `code_mode_host` stays on: the default model calls MCP tools through it,
 * and with it off no MCP call runs. An unknown name makes Codex exit with a
 * config error before any model call, so a renamed feature fails closed.
 */
export const DISABLED_FEATURES = [
  "shell_tool",
  "unified_exec",
  "shell_snapshot",
  "apps",
  "plugins",
  "remote_plugin",
  "browser_use",
  "browser_use_external",
  "in_app_browser",
  "computer_use",
  "image_generation",
  "view_image",
  "multi_agent",
  "hooks",
  "memories",
  "tool_suggest",
  "goals",
  "skill_search",
  "sleep_tool",
] as const;

/** A path or URL as a TOML string for a `-c key=value` override. A JSON string is a valid TOML basic string. */
const tomlString = (value: string): string => JSON.stringify(value);

/**
 * The CLI's arguments for one run in `dir`. The prompt goes on stdin (`-`).
 * Nothing here comes from the request except the MCP URL, which
 * `validateStart` limits to the nocal API, and the model, which it limits to
 * a plain name.
 */
export function codexArgs(req: Pick<StartRequest, "model" | "mcpUrl">, dir: string): string[] {
  const args = [
    "exec",
    "--json",
    // No session files: no transcript of calendar data on disk.
    "--ephemeral",
    "--skip-git-repo-check",
    // No ~/.codex/config.toml: no user MCP servers, profiles or settings. Login still works (auth.json).
    "--ignore-user-config",
    // No user or project execpolicy rules.
    "--ignore-rules",
    "--sandbox",
    "read-only",
    "--cd",
    dir,
  ];
  const overrides = [
    // Never stop for approval: what is not allowed fails at once.
    'approval_policy="never"',
    // nocal's prompt replaces Codex's coding instructions.
    `model_instructions_file=${tomlString(join(dir, SYSTEM_FILE))}`,
    'web_search="disabled"',
    "project_doc_max_bytes=0",
    'history.persistence="none"',
    "agents.max_depth=0",
    // The only MCP server. Its tools run without asking.
    `mcp_servers.nocal.url=${tomlString(req.mcpUrl)}`,
    `mcp_servers.nocal.bearer_token_env_var="${TOKEN_ENV}"`,
    'mcp_servers.nocal.default_tools_approval_mode="approve"',
  ];
  for (const value of overrides) args.push("-c", value);
  for (const feature of DISABLED_FEATURES) args.push("--disable", feature);
  const model = req.model?.trim();
  if (model) args.push("--model", model);
  args.push("-");
  return args;
}

export function codexEnv(req: Pick<StartRequest, "runToken">): Record<string, string> {
  return { [TOKEN_ENV]: req.runToken };
}

/** Writes `system.md` (mode 0600). The MCP server is set with `-c`. */
export async function writeCodexFiles(req: StartRequest, dir: string): Promise<void> {
  await writePrivateText(join(dir, SYSTEM_FILE), req.systemPrompt);
}

/** `codex login status` prints "Logged in using ..." or "Not logged in" on stderr, and exits 0 only when logged in. */
export function parseCodexLoggedIn(ok: boolean, output: string): boolean | null {
  const text = output.toLowerCase();
  if (text.includes("not logged in")) return false;
  if (ok && text.includes("logged in")) return true;
  return null;
}

type Json = Record<string, unknown>;
const isObject = (v: unknown): v is Json => typeof v === "object" && v !== null && !Array.isArray(v);
const num = (v: unknown): number | null => (typeof v === "number" && Number.isFinite(v) && v >= 0 ? v : null);

/**
 * Reads `codex exec --json` lines. `thread.started` gives `started`; a
 * completed `agent_message` gives `text`; `turn.completed` gives an ok
 * `done` with usage; `turn.failed` gives a failed `done`. Tool calls give
 * nothing: the API emits the tool frames itself. `error` lines are retries
 * ("Reconnecting... 2/5"), so they are only remembered.
 */
export class CodexParser implements StreamParser {
  private lastText: string | null = null;
  private lastErrorText: string | null = null;
  private readonly model: string | null;

  constructor(req: Pick<StartRequest, "model">) {
    this.model = req.model?.trim() || null;
  }

  line(line: string): LocalAgentEvent[] {
    let v: unknown;
    try {
      v = JSON.parse(line);
    } catch {
      return [];
    }
    if (!isObject(v)) return [];
    if (v.type === "thread.started") return [{ type: "started", model: this.model }];
    if (v.type === "item.completed" && isObject(v.item) && v.item.type === "agent_message") {
      const text = typeof v.item.text === "string" ? v.item.text : "";
      if (!text.trim()) return [];
      this.lastText = text;
      return [{ type: "text", text }];
    }
    if (v.type === "error") {
      if (typeof v.message === "string") this.lastErrorText = v.message;
      return [];
    }
    if (v.type === "turn.completed") {
      const usage = isObject(v.usage) ? v.usage : {};
      return [
        {
          type: "done",
          ok: true,
          error: null,
          errorCode: null,
          resultText: this.lastText,
          inputTokens: num(usage.input_tokens),
          outputTokens: num(usage.output_tokens),
        },
      ];
    }
    if (v.type === "turn.failed") {
      const message = isObject(v.error) && typeof v.error.message === "string" ? v.error.message : null;
      const error = message ?? this.lastErrorText ?? "Codex stopped with an error.";
      return [
        { type: "done", ok: false, error, errorCode: errorCode(error), resultText: null, inputTokens: null, outputTokens: null },
      ];
    }
    return [];
  }

  lastError(): string | null {
    return this.lastErrorText;
  }
}
