import {
  conversationNotFound,
  conversationOf,
  conversationRuns,
  listRuns,
  mapLimit,
  MAX_RUN_PAGES,
  newestTurnId,
  parseRunId,
  type RunListItemNext,
  type RunNext,
} from "../agent/ask.js";
import { CliError, ExitCode, sanitizeBody, stripControl } from "../errors.js";
import { addPageOptions, beforeQuery, encodeBeforeCursor, listText, type ListOutput, type PageOptions } from "../paging.js";
import { request } from "../request.js";
import type { CommandModule } from "./types.js";

/*
 * Conversations with nocal's agent: ask runs grouped by `conversation_id`.
 * They hold the asks from `nocal ask` and the asks made in the nocal app
 * (executor `cloud`). `nocal ask --continue` or `--conversation` may follow
 * up either kind; the follow-up runs on this computer.
 */

/** One conversation in `nocal conversations list --json`. Public contract: add fields only. */
export interface ConversationOutput {
  /** Pass it to `nocal ask --conversation` or `nocal conversations get`. It is the id of the conversation's first ask. */
  conversation_id: string;
  /** The first ask's message (one line, at most 120 characters), or the oldest one listed. */
  title: string;
  /** Where the newest turn ran, as the API names it (`claude_code`, `codex`, `gemini_cli`, `cloud`), or null. */
  executor: string | null;
  /** The model of the newest turn, or null. */
  model: string | null;
  /** The newest turn's run id. */
  last_run_id: string;
  /** When the newest turn started (ISO 8601). */
  last_started_at: string;
}

/** One turn in `nocal conversations get --json`. Public contract: add fields only. */
export interface ConversationTurnOutput {
  run_id: string;
  /** The ask's message (one line, at most 120 characters). */
  question: string;
  /** The answer, or "" while it runs or when it failed. */
  answer: string;
  status: string;
  error_code: string | null;
  executor: string | null;
  model: string | null;
  started_at: string;
  finished_at: string | null;
}

/** `nocal conversations get --json` output. Public contract: add fields only. */
export interface ConversationGetOutput {
  conversation_id: string;
  /** Oldest first. */
  turns: ConversationTurnOutput[];
}

const DEFAULT_CONVERSATIONS = 20;
const MAX_CONVERSATIONS = 50;
/** How many requests at once for the per-run reads. */
const CONCURRENCY = 4;

export const conversationsCommand: CommandModule = (program, ctx) => {
  const group = program
    .command("conversations")
    .description("Your conversations with nocal's agent, from `nocal ask` and the nocal app: list them, or read one")
    .summary("Your conversations with nocal's agent");

  addPageOptions(
    group
      .command("list")
      .description(
        "List your recent conversations with nocal's agent, newest first: the first ask, where it ran, the model, and when it last ran. Includes asks made in the nocal app (executor cloud). Reads up to 200 runs per page.",
      ),
    "Conversations",
    MAX_CONVERSATIONS,
  ).action(async (options: PageOptions) => {
    const query = beforeQuery(options, MAX_CONVERSATIONS);
    const limit = query.limit ?? DEFAULT_CONVERSATIONS;
    const scanned: RunListItemNext[] = [];
    let before = query.before;
    let hasMore = true;
    for (let i = 0; i < MAX_RUN_PAGES && hasMore; i++) {
      const page = await listRuns(ctx.api(), before);
      scanned.push(...page.runs);
      hasMore = page.has_more && page.runs.length > 0;
      before = page.runs[page.runs.length - 1]?.id;
      if (new Set(scanned.filter((r) => r.kind === "ask").map(conversationOf)).size > limit) break;
    }
    const groups = new Map<string, RunListItemNext[]>();
    let cut: number | null = null;
    scanned.forEach((run, index) => {
      if (run.kind !== "ask") return;
      const id = conversationOf(run);
      if (!groups.has(id)) {
        if (groups.size === limit) {
          // The next page starts at the first conversation not shown here.
          cut ??= index;
          return;
        }
        groups.set(id, []);
      }
      // Older turns of a shown conversation still join it, past the cut.
      groups.get(id)!.push(run);
    });
    let entries = [...groups.entries()];
    // On a later page, a conversation whose newest turn is newer than the
    // cursor was shown on an earlier page: leave it out.
    const knowsConversations = scanned.some((r) => "conversation_id" in r);
    if (query.before && knowsConversations) {
      const newest = await mapLimit(entries, CONCURRENCY, ([id]) => newestTurnId(ctx.api(), id));
      entries = entries.filter(([, runs], i) => newest[i] === null || newest[i] === runs[0]!.id);
    }
    const items: ConversationOutput[] = entries.map(([id, runs]) => {
      const newest = runs[0]!;
      const first = runs.find((r) => r.id === id) ?? runs[runs.length - 1]!;
      return {
        conversation_id: id,
        title: first.title,
        executor: newest.executor ?? null,
        model: newest.model || null,
        last_run_id: newest.id,
        last_started_at: newest.started_at,
      };
    });
    let next: string | null = null;
    if (cut !== null) next = encodeBeforeCursor(scanned[(cut as number) - 1]!.id, query.limit ?? null);
    else if (hasMore && before) next = encodeBeforeCursor(before, query.limit ?? null);
    const list: ListOutput<ConversationOutput> = { items, next };
    ctx.output().result(list, (l) =>
      listText(l, "No conversations yet. Start one with `nocal ask \"<question>\"`.", (c) =>
        [stripControl(c.conversation_id), stripControl(c.last_started_at), stripControl(c.executor ?? "-"), stripControl(c.title)].join("  "),
      ),
    );
  });

  group
    .command("get")
    .description("Show one conversation with nocal's agent: each question and its answer, oldest first")
    .argument("<conversation_id>", "From `nocal conversations list` or `nocal ask`")
    .action(async (raw: string) => {
      const id = parseRunId(raw, "conversation_id");
      const runs = await conversationRuns(ctx.api(), id);
      if (runs === null) {
        throw new CliError("This nocal API can't list a conversation yet: it needs a newer nocal API. Read one run with `nocal runs get`.", {
          code: "api_error",
          exitCode: ExitCode.Api,
        });
      }
      if (runs.length === 0) throw conversationNotFound(id);
      const oldestFirst = [...runs].reverse();
      const details = await mapLimit(oldestFirst, CONCURRENCY, (item) =>
        request(ctx.api(), "get", "/agent/runs/{run_id}/", { path: { run_id: item.id } }) as Promise<RunNext>,
      );
      const turns: ConversationTurnOutput[] = oldestFirst.map((item, i) => {
        const run = details[i]!;
        return {
          run_id: item.id,
          question: item.title,
          answer: run.output_text ?? "",
          status: run.status ?? item.status,
          error_code: run.error_code || null,
          executor: run.executor ?? item.executor ?? null,
          model: run.model || item.model || null,
          started_at: item.started_at,
          finished_at: run.finished_at ?? null,
        };
      });
      const out: ConversationGetOutput = { conversation_id: id, turns };
      ctx.output().result(out, (o) =>
        o.turns
          .map((t) => {
            const who = [t.executor, t.model].filter(Boolean).map((v) => stripControl(v!)).join(", ");
            const head = `> ${stripControl(t.question)}\n  ${stripControl(t.started_at)}${who ? `  ${who}` : ""}`;
            const body = t.answer ? sanitizeBody(t.answer) : t.status === "completed" ? "(no answer)" : `(${stripControl(t.status)}${t.error_code ? `: ${stripControl(t.error_code)}` : ""})`;
            return `${head}\n\n${body}`;
          })
          .join("\n\n"),
      );
    });
};
