import { conversationOf, conversationRuns, listRuns, MAX_RUN_PAGES, parseRunId, type RunListItemNext, type RunNext } from "../agent/ask.js";
import { CliError, ExitCode, sanitizeBody, stripControl } from "../errors.js";
import { addPageOptions, beforeQuery, encodeBeforeCursor, listText, type ListOutput, type PageOptions } from "../paging.js";
import { request } from "../request.js";
import type { CommandModule } from "./types.js";

/** One conversation in `nocal chats list --json`. Public contract: add fields only. */
export interface ChatOutput {
  /** Pass it to `nocal ask --chat` or `nocal chats get`. It is the id of the conversation's first ask. */
  conversation_id: string;
  /** The first ask's message (one line, at most 120 characters), or the oldest one listed. */
  title: string;
  /** The CLI of the newest turn (`claude_code`, `codex`, `gemini_cli`), or null. */
  agent: string | null;
  /** The model of the newest turn, or null. */
  model: string | null;
  /** The newest turn's run id. */
  last_run_id: string;
  /** When the newest turn started (ISO 8601). */
  last_started_at: string;
}

/** One turn in `nocal chats get --json`. Public contract: add fields only. */
export interface ChatTurnOutput {
  run_id: string;
  /** The ask's message (one line, at most 120 characters). */
  question: string;
  /** The answer, or "" while it runs or when it failed. */
  answer: string;
  status: string;
  error_code: string | null;
  agent: string | null;
  model: string | null;
  started_at: string;
  finished_at: string | null;
}

/** `nocal chats get --json` output. Public contract: add fields only. */
export interface ChatGetOutput {
  conversation_id: string;
  /** Oldest first. */
  turns: ChatTurnOutput[];
}

const DEFAULT_CHATS = 20;
const MAX_CHATS = 50;

export const chatsCommand: CommandModule = (program, ctx) => {
  const chats = program
    .command("chats")
    .description("Your `nocal ask` conversations: list them, or read one")
    .summary("Your nocal ask conversations");

  addPageOptions(
    chats
      .command("list")
      .description(
        "List your recent `nocal ask` conversations, newest first: the first ask, the CLI and model, and when it last ran. Reads up to 200 runs per page.",
      ),
    "Conversations",
    MAX_CHATS,
  ).action(async (options: PageOptions) => {
    const query = beforeQuery(options, MAX_CHATS);
    const limit = query.limit ?? DEFAULT_CHATS;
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
      if (run.kind !== "ask" || cut !== null) return;
      const id = conversationOf(run);
      if (!groups.has(id)) {
        if (groups.size === limit) {
          // The next page starts at this conversation's newest turn.
          cut = index;
          return;
        }
        groups.set(id, []);
      }
      groups.get(id)!.push(run);
    });
    const items: ChatOutput[] = [...groups.entries()].map(([id, runs]) => {
      const newest = runs[0]!;
      const first = runs.find((r) => r.id === id) ?? runs[runs.length - 1]!;
      return {
        conversation_id: id,
        title: first.title,
        agent: newest.executor ?? null,
        model: newest.model || null,
        last_run_id: newest.id,
        last_started_at: newest.started_at,
      };
    });
    let next: string | null = null;
    if (cut !== null) next = encodeBeforeCursor(scanned[(cut as number) - 1]!.id, query.limit ?? null);
    else if (hasMore && before) next = encodeBeforeCursor(before, query.limit ?? null);
    const list: ListOutput<ChatOutput> = { items, next };
    ctx.output().result(list, (l) =>
      listText(l, "No conversations yet. Start one with `nocal ask \"<question>\"`.", (c) =>
        [stripControl(c.conversation_id), stripControl(c.last_started_at), stripControl(c.agent ?? "-"), stripControl(c.title)].join("  "),
      ),
    );
  });

  chats
    .command("get")
    .description("Show one `nocal ask` conversation: each question and its answer, oldest first")
    .argument("<conversation_id>", "From `nocal chats list` or `nocal ask`")
    .action(async (raw: string) => {
      const id = parseRunId(raw, "conversation_id");
      const runs = await conversationRuns(ctx.api(), id);
      if (runs === null) {
        throw new CliError("This nocal API can't list a conversation yet: it needs a newer nocal API. Read one run with `nocal runs get`.", {
          code: "api_error",
          exitCode: ExitCode.Api,
        });
      }
      if (runs.length === 0) {
        throw new CliError(`No conversation has id ${id}. List them with \`nocal chats list\`.`, { code: "api_error", exitCode: ExitCode.Api, status: 404 });
      }
      const turns: ChatTurnOutput[] = [];
      for (const item of [...runs].reverse()) {
        const run: RunNext = await request(ctx.api(), "get", "/agent/runs/{run_id}/", { path: { run_id: item.id } });
        turns.push({
          run_id: item.id,
          question: item.title,
          answer: run.output_text ?? "",
          status: run.status ?? item.status,
          error_code: run.error_code || null,
          agent: run.executor ?? item.executor ?? null,
          model: run.model || item.model || null,
          started_at: item.started_at,
          finished_at: run.finished_at ?? null,
        });
      }
      const out: ChatGetOutput = { conversation_id: id, turns };
      ctx.output().result(out, (o) =>
        o.turns
          .map((t) => {
            const who = [t.agent, t.model].filter(Boolean).map((v) => stripControl(v!)).join(", ");
            const head = `> ${stripControl(t.question)}\n  ${stripControl(t.started_at)}${who ? `  ${who}` : ""}`;
            const body = t.answer ? sanitizeBody(t.answer) : t.status === "completed" ? "(no answer)" : `(${stripControl(t.status)}${t.error_code ? `: ${stripControl(t.error_code)}` : ""})`;
            return `${head}\n\n${body}`;
          })
          .join("\n\n"),
      );
    });
};
