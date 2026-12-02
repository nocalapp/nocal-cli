import type { Env } from "./config.js";

/**
 * The variables that say an AI agent runs this command, not a person:
 *
 * - `NOCAL_AGENT`: set it yourself for any agent (any value but `0`).
 *   `NOCAL_AGENT=0` says a person runs it, and wins over the others.
 * - `CLAUDECODE`: Claude Code sets it in the shells it runs.
 * - `NOCAL_RUN_TOKEN`: the nocal agent companion sets it for a run.
 * - `NOCAL_AGENT_RUN`: set for every nocal agent run (companion or
 *   `nocal ask`). Only nocal sets it.
 * - `GEMINI_CLI`: Gemini CLI sets it in the shells it runs.
 * - `CODEX_SANDBOX`: Codex sets it in its sandbox.
 */
export const AGENT_MARKERS = ["NOCAL_AGENT", "CLAUDECODE", "NOCAL_RUN_TOKEN", "NOCAL_AGENT_RUN", "GEMINI_CLI", "CODEX_SANDBOX"] as const;

/** The marker that shows an agent runs this command, or undefined for a person. */
export function agentRun(env: Env): string | undefined {
  if (env.NOCAL_AGENT === "0") return undefined;
  return AGENT_MARKERS.find((name) => Boolean(env[name]));
}
