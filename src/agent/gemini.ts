/**
 * Gemini CLI: the flags, the private home in the run folder, and the
 * `stream-json` parser. Gemini CLI was not
 * installed where this was built, so the flags, settings keys and stream
 * shape come from the official docs and source (google-gemini/gemini-cli,
 * v0.72.0) and are covered by fake-CLI tests only.
 *
 * Gemini CLI has no flag that turns off the user's settings, GEMINI.md
 * memory or saved chats. So each run gets its own home: `GEMINI_CLI_HOME`
 * points at `<run>/home`, which holds only nocal's settings and a link to
 * the user's `oauth_creds.json`. It is a symlink, else a hard link, else
 * (Windows without symlink rights, or another drive) a 0600 copy. The run's
 * cleanup deletes the run folder, and the copy with it.
 * Admin system settings still apply, as they must.
 */
import { readFileSync, statSync } from "node:fs";
import { link, readFile, symlink } from "node:fs/promises";
import { homedir } from "node:os";
import { join } from "node:path";
import { isRecord } from "../json.js";
import { ensurePrivateDir, writePrivateText } from "../private-file.js";
import type { StreamParser } from "./harness.js";
import { errorCode, type LocalAgentEvent, type StartRequest } from "./types.js";

export const INSTALL_FIX =
  "Install Gemini CLI (https://github.com/google-gemini/gemini-cli), then run `gemini` once and log in.";
export const LOGIN_FIX = "Run `gemini` in a terminal and log in with Google, or set GEMINI_API_KEY.";

export const SYSTEM_FILE = "system.md";
/** The run's home folder, inside the run folder. */
export const HOME_DIR = "home";
const CREDS_FILE = "oauth_creds.json";
/** The MCP server's alias. No `_`: Gemini splits tool names on the first one. */
export const SERVER = "nocal";

/** Every built-in tool, denied as well, in case a version ignores `tools.core`. `tools.exclude` wins over any allow rule. */
export const BUILT_IN_TOOLS = [
  "run_shell_command",
  "glob",
  "grep_search",
  "search_file_content",
  "list_directory",
  "read_file",
  "read_many_files",
  "replace",
  "write_file",
  "ask_user",
  "write_todos",
  "web_fetch",
  "google_web_search",
  "save_memory",
  "activate_skill",
  "get_internal_docs",
  "enter_plan_mode",
  "exit_plan_mode",
  "update_topic",
  "complete_task",
] as const;

/** The auth types Gemini CLI knows (`security.auth.selectedType`). */
const AUTH_TYPES = ["oauth-personal", "gemini-api-key", "vertex-ai", "compute-default-credentials", "cloud-shell", "gateway"];

/** Env vars that carry a login by themselves. */
const AUTH_ENV = ["GEMINI_API_KEY", "GOOGLE_API_KEY", "GOOGLE_GENAI_USE_VERTEXAI", "GOOGLE_GENAI_USE_GCA"];

/** The CLI's arguments. The prompt goes on stdin; a piped stdin makes the run headless. Few flags, since an unknown flag stops the CLI. */
export function geminiArgs(req: Pick<StartRequest, "model">): string[] {
  const args = [
    "--output-format",
    "stream-json",
    // Only nocal's server connects; its tools need no approval.
    "--allowed-mcp-server-names",
    SERVER,
    // No extensions: they bring their own MCP servers, tools and context.
    "--extensions",
    "none",
  ];
  const model = req.model?.trim();
  if (model) args.push("--model", model);
  return args;
}

export function geminiEnv(_req: StartRequest, dir: string): Record<string, string> {
  return {
    // The run's private home: nocal's settings only, no user GEMINI.md,
    // hooks, policies or extensions, and saved chats die with the folder.
    GEMINI_CLI_HOME: join(dir, HOME_DIR),
    // nocal's prompt replaces Gemini's coding prompt.
    GEMINI_SYSTEM_MD: join(dir, SYSTEM_FILE),
    // Without a saved login, fail at once instead of asking on stdin.
    NO_BROWSER: "true",
    // The empty run folder holds nothing to distrust.
    GEMINI_CLI_TRUST_WORKSPACE: "true",
  };
}

const isFile = (path: string): boolean => {
  try {
    return statSync(path).isFile();
  } catch {
    return false;
  }
};

/** The auth type in the user's own settings, when it is one Gemini knows. */
export function userAuthType(home: string): string | null {
  try {
    const v = JSON.parse(readFileSync(join(home, ".gemini", "settings.json"), "utf8")) as Record<string, unknown>;
    const security = v.security as { auth?: { selectedType?: unknown } } | undefined;
    const value = security?.auth?.selectedType ?? v.selectedAuthType;
    return typeof value === "string" && AUTH_TYPES.includes(value) ? value : null;
  } catch {
    return null;
  }
}

/** nocal's settings for the run's home. */
export function geminiSettings(req: Pick<StartRequest, "mcpUrl" | "runToken">, authType: string | null): Record<string, unknown> {
  const security: Record<string, unknown> = { folderTrust: { enabled: false } };
  if (authType) security.auth = { selectedType: authType };
  return {
    mcpServers: {
      [SERVER]: { httpUrl: req.mcpUrl, headers: { Authorization: `Bearer ${req.runToken}` }, trust: true },
    },
    mcp: { allowed: [SERVER] },
    // Built-ins allowed: none. MCP tools of nocal only.
    tools: { core: [`mcp_${SERVER}_*`], exclude: [...BUILT_IN_TOOLS] },
    useWriteTodos: false,
    context: { memoryBoundaryMarkers: [], includeDirectoryTree: false, loadMemoryFromIncludeDirectories: false },
    general: { checkpointing: { enabled: false } },
    privacy: { usageStatisticsEnabled: false },
    telemetry: { enabled: false },
    security,
  };
}

/**
 * Writes `system.md`, and the private home: `home/.gemini/settings.json`
 * (mode 0600) and a link to the user's `oauth_creds.json` when there is one.
 */
export async function writeGeminiFiles(req: StartRequest, dir: string, home: string | null = process.env.HOME || homedir() || null): Promise<void> {
  await writePrivateText(join(dir, SYSTEM_FILE), req.systemPrompt);
  const geminiDir = join(dir, HOME_DIR, ".gemini");
  await ensurePrivateDir(join(dir, HOME_DIR));
  await ensurePrivateDir(geminiDir);
  const creds = home ? join(home, ".gemini", CREDS_FILE) : null;
  let auth = home ? userAuthType(home) : null;
  if (creds && isFile(creds)) {
    await linkOrCopy(creds, join(geminiDir, CREDS_FILE));
    auth ??= "oauth-personal";
  }
  await writePrivateText(join(geminiDir, "settings.json"), JSON.stringify(geminiSettings(req, auth)));
}

/** How `linkOrCopy` makes the file. Tests pass ones that fail. */
export interface LinkFs {
  symlink: (target: string, path: string) => Promise<void>;
  link: (existing: string, path: string) => Promise<void>;
}

/**
 * Puts `source` at `target`: a symlink, else a hard link (Windows refuses a
 * symlink without Developer Mode, with EPERM), else a private copy (mode 0600).
 */
export async function linkOrCopy(source: string, target: string, fs: LinkFs = { symlink, link }): Promise<"symlink" | "hardlink" | "copy"> {
  try {
    await fs.symlink(source, target);
    return "symlink";
  } catch {
    // Falls through.
  }
  try {
    await fs.link(source, target);
    return "hardlink";
  } catch {
    // Falls through: another drive, or no rights.
  }
  await writePrivateText(target, await readFile(source));
  return "copy";
}

/**
 * Whether Gemini CLI is logged in. It has no status command, so this reads
 * the env, the user's settings and the saved Google login. Null when it
 * cannot tell (an API key in a `.env` file, Vertex AI, and so on).
 */
export function geminiLoggedIn(home: string | null, env: NodeJS.ProcessEnv): boolean | null {
  const set = (key: string) => {
    const value = env[key];
    return typeof value === "string" && value.trim() !== "" && value !== "false";
  };
  if (AUTH_ENV.some(set)) return true;
  if (!home) return null;
  const hasCreds = isFile(join(home, ".gemini", CREDS_FILE));
  const auth = userAuthType(home);
  if (auth === "oauth-personal") return hasCreds;
  if (auth) return null;
  return hasCreds;
}

type Json = Record<string, unknown>;
const num = (v: unknown): number | null => (typeof v === "number" && Number.isFinite(v) && v >= 0 ? v : null);

/**
 * Reads `--output-format stream-json` lines. `init` gives `started`;
 * assistant `message` chunks (`delta: true`) are gathered and sent as one
 * `text` per turn, when a tool call starts or the result arrives; `result`
 * gives `done`. Tool lines give nothing (the API emits the tool frames
 * itself); `error` lines are warnings and are only remembered.
 */
export class GeminiParser implements StreamParser {
  private pending = "";
  private lastText: string | null = null;
  private lastErrorText: string | null = null;
  private readonly model: string | null;

  constructor(req: Pick<StartRequest, "model">) {
    this.model = req.model?.trim() || null;
  }

  private flush(): LocalAgentEvent[] {
    const text = this.pending;
    this.pending = "";
    if (!text.trim()) return [];
    this.lastText = text;
    return [{ type: "text", text }];
  }

  line(line: string): LocalAgentEvent[] {
    let v: unknown;
    try {
      v = JSON.parse(line);
    } catch {
      return [];
    }
    if (!isRecord(v)) return [];
    if (v.type === "init") return [{ type: "started", model: typeof v.model === "string" ? v.model : this.model }];
    if (v.type === "message" && v.role === "assistant") {
      this.pending += typeof v.content === "string" ? v.content : "";
      return v.delta === true ? [] : this.flush();
    }
    if (v.type === "tool_use") return this.flush();
    if (v.type === "error") {
      if (typeof v.message === "string") this.lastErrorText = v.message;
      return [];
    }
    if (v.type === "result") {
      const events = this.flush();
      const ok = v.status === "success";
      let error: string | null = null;
      if (!ok) {
        const message = isRecord(v.error) && typeof v.error.message === "string" ? v.error.message : null;
        error = message ?? this.lastErrorText ?? "Gemini CLI stopped with an error.";
      }
      const stats = isRecord(v.stats) ? v.stats : {};
      events.push({
        type: "done",
        ok,
        error,
        errorCode: error === null ? null : errorCode(error),
        resultText: ok ? this.lastText : null,
        inputTokens: num(stats.input_tokens),
        outputTokens: num(stats.output_tokens),
      });
      return events;
    }
    return [];
  }

  lastError(): string | null {
    return this.lastErrorText;
  }
}
