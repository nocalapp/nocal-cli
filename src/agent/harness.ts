/**
 * One place that picks the per-CLI pieces of a run: the flags, the env, the
 * run folder's files and the stream parser. It is the reference for the
 * desktop app's Rust port (Claude Code only today).
 */
import * as claude from "./claude.js";
import * as codex from "./codex.js";
import * as gemini from "./gemini.js";
import type { HarnessId, LocalAgentEvent, StartRequest } from "./types.js";

/** Turns a CLI's stdout lines into events. One per run, so it can keep state. */
export interface StreamParser {
  /** One stdout line as events. Lines that are not JSON give nothing. */
  line(line: string): LocalAgentEvent[];
  /** The last error the stream named without ending the run. Used when the CLI exits without a result. */
  lastError(): string | null;
}

export interface HarnessSpec {
  installFix: string;
  loginFix: string;
  args(req: StartRequest, dir: string): string[];
  /** Env vars the run sets, on top of the user's. */
  env(req: StartRequest, dir: string): Record<string, string>;
  /** Writes the run's files (mode 0600) into its folder. */
  writeFiles(req: StartRequest, dir: string): Promise<void>;
  parser(req: StartRequest): StreamParser;
}

export const HARNESSES: Readonly<Record<HarnessId, HarnessSpec>> = {
  claude_code: {
    installFix: claude.INSTALL_FIX,
    loginFix: claude.LOGIN_FIX,
    args: (req, dir) => claude.claudeArgs(req, dir),
    // `--setting-sources project` does not stop the user's ~/.claude/CLAUDE.md
    // from loading. This does, and keeps the user's Claude login working
    // (unlike `--bare`). `--safe-mode` is not used: it also turns off MCP
    // servers, and the run needs nocal's.
    env: () => ({ CLAUDE_CODE_DISABLE_CLAUDE_MDS: "1" }),
    writeFiles: claude.writeClaudeFiles,
    parser: () => new claude.ClaudeParser(),
  },
  codex: {
    installFix: codex.INSTALL_FIX,
    loginFix: codex.LOGIN_FIX,
    args: (req, dir) => codex.codexArgs(req, dir),
    env: (req) => codex.codexEnv(req),
    writeFiles: codex.writeCodexFiles,
    parser: (req) => new codex.CodexParser(req),
  },
  gemini_cli: {
    installFix: gemini.INSTALL_FIX,
    loginFix: gemini.LOGIN_FIX,
    args: (req) => gemini.geminiArgs(req),
    env: (req, dir) => gemini.geminiEnv(req, dir),
    writeFiles: gemini.writeGeminiFiles,
    parser: (req) => new gemini.GeminiParser(req),
  },
};
