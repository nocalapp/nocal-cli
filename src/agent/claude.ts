/**
 * Claude Code: the flags, the files in the run folder, and the stream-json
 * parser. It matches the nocal desktop app, so the web app and the desktop
 * app run the CLI the same way.
 */
import { join } from "node:path";
import { errorCode, type LocalAgentEvent, type StartRequest } from "./types.js";
import { writePrivateText } from "../private-file.js";

export const INSTALL_FIX = "Install Claude Code (https://claude.com/claude-code), then run `claude` once and log in.";
export const LOGIN_FIX = "Run `claude auth login` in a terminal.";

export const SYSTEM_FILE = "system.md";
export const MCP_FILE = "mcp.json";

/**
 * The CLI's arguments for one run in `dir`. Nothing here comes from the
 * request except the model, which `validateStart` limits to a plain name.
 */
export function claudeArgs(req: Pick<StartRequest, "model">, dir: string): string[] {
  const args = [
    "-p",
    "--output-format",
    "stream-json",
    "--verbose",
    // No built-in tools: no Bash, files, web, Task or Skill.
    "--tools",
    "",
    // Only nocal's MCP server; the user's own servers are ignored.
    "--strict-mcp-config",
    "--mcp-config",
    join(dir, MCP_FILE),
    "--allowedTools",
    "mcp__nocal",
    // Anything not allowed is denied, never prompted.
    "--permission-mode",
    "dontAsk",
    // Only `<cwd>/.claude`, which does not exist: no user hooks or settings.
    "--setting-sources",
    "project",
    // No transcript of calendar data left in ~/.claude/projects.
    "--no-session-persistence",
    // nocal's prompt replaces the coding prompt.
    "--system-prompt-file",
    join(dir, SYSTEM_FILE),
  ];
  const model = req.model?.trim();
  if (model) args.push("--model", model);
  return args;
}

/** Writes `system.md` and `mcp.json` (mode 0600) into the run folder. */
export async function writeClaudeFiles(req: StartRequest, dir: string): Promise<void> {
  await writePrivateText(join(dir, SYSTEM_FILE), req.systemPrompt);
  const config = {
    mcpServers: {
      nocal: {
        type: "http",
        url: req.mcpUrl,
        headers: { Authorization: `Bearer ${req.runToken}` },
      },
    },
  };
  await writePrivateText(join(dir, MCP_FILE), JSON.stringify(config));
}

/** `harness_not_logged_in` when an error reads like a login problem. */
export { errorCode };

type Json = Record<string, unknown>;
const isObject = (v: unknown): v is Json => typeof v === "object" && v !== null && !Array.isArray(v);
const num = (v: unknown): number | null => (typeof v === "number" && Number.isFinite(v) && v >= 0 ? v : null);

/**
 * One stdout line as events. Assistant text blocks become `text`; tool use is
 * skipped (the API emits the tool frames itself); the `result` line becomes
 * `done`. Lines that are not JSON, or of other types, give nothing.
 */
export function parseLine(line: string): LocalAgentEvent[] {
  let v: unknown;
  try {
    v = JSON.parse(line);
  } catch {
    return [];
  }
  if (!isObject(v)) return [];
  if (v.type === "system" && v.subtype === "init") {
    return [{ type: "started", model: typeof v.model === "string" ? v.model : null }];
  }
  if (v.type === "assistant") {
    const content = isObject(v.message) && Array.isArray(v.message.content) ? v.message.content : [];
    return content
      .filter((block): block is Json => isObject(block) && block.type === "text")
      .map((block) => (typeof block.text === "string" ? block.text : ""))
      .filter((text) => text.trim() !== "")
      .map((text) => ({ type: "text", text }));
  }
  if (v.type === "result") {
    const ok = v.subtype === "success" && v.is_error !== true;
    const result = typeof v.result === "string" ? v.result : null;
    let error: string | null = null;
    if (!ok) {
      error = result ?? "";
      if (!error.trim() && Array.isArray(v.errors)) {
        error = v.errors.filter((e): e is string => typeof e === "string").join("\n");
      }
      if (!error.trim()) {
        error = `Claude Code stopped with an error (${typeof v.subtype === "string" ? v.subtype : "unknown"}).`;
      }
    }
    const usage = isObject(v.usage) ? v.usage : {};
    return [
      {
        type: "done",
        ok,
        error,
        errorCode: error === null ? null : errorCode(error),
        resultText: ok ? result : null,
        inputTokens: num(usage.input_tokens),
        outputTokens: num(usage.output_tokens),
      },
    ];
  }
  return [];
}

/** The stream-json parser. It keeps no state: the `result` line has it all. */
export class ClaudeParser {
  line(line: string): LocalAgentEvent[] {
    return parseLine(line);
  }

  lastError(): string | null {
    return null;
  }
}
