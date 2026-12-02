import { sanitizeBody, stripControl, usageError } from "../errors.js";
import type { components } from "../generated/api.js";
import { collect } from "../options.js";
import { request } from "../request.js";
import type { CommandModule } from "./types.js";

type ApiCard = components["schemas"]["WorkingOnCard"];
type ApiThread = components["schemas"]["WorkThread"];
type ApiReporter = components["schemas"]["WorkingOnReporter"];
type ApiUpdateEntry = components["schemas"]["WorkingOnUpdateEntry"];

/** An assistant that reported work in the last 7 days. Public contract: add fields only. */
export interface ReporterOutput {
  /** The assistant's client name, such as "nocal CLI". */
  source_client: string;
  /** Its latest report, an ISO 8601 string from the API. */
  occurred_at: string;
}

/** A thread on your own Working on card. Public contract: add fields only. */
export interface WorkThreadOutput {
  /** Pass this to `nocal working-on update --thread`. */
  id: string;
  title: string;
  /** active, waiting, done or dropped. More values may be added. */
  status: string;
  summary: string;
  last_activity_at: string;
  links: string[];
  pinned: boolean;
  hidden_from_team: boolean;
  /** "nocal" for nocal's own signals, else each assistant's client name. */
  sources: string[];
}

/** `nocal working-on get --json` output. Public contract: add fields only. */
export interface WorkingOnOutput {
  /** The card's summary text. The person writes it in the nocal app; the CLI never sets it. */
  narrative: string;
  /** True when your teammates can see the card. The CLI never sets it. */
  team_visible: boolean;
  /** When the narrative or a thread last changed, or null. */
  updated_at: string | null;
  /** "user", "agent", or an assistant's client name. */
  updated_by: string;
  threads: WorkThreadOutput[];
  reporters: ReporterOutput[];
}

/** `nocal working-on update --json` output. Public contract: add fields only. */
export interface WorkingOnUpdateOutput {
  /** 1 when the update matched a thread you already had, else 0. */
  updated: number;
  /** 1 when the update made a new thread, else 0. */
  created: number;
  /** The thread of each entry, as the API sent them. */
  thread_ids: string[];
  /** The thread this update went to, or null if the API sent none. */
  thread_id: string | null;
}

export function toReporterOutput(r: ApiReporter): ReporterOutput {
  return { source_client: r.source_client, occurred_at: r.occurred_at };
}

function toThreadOutput(t: ApiThread): WorkThreadOutput {
  return {
    id: t.id,
    title: t.title,
    status: t.status,
    summary: t.summary,
    last_activity_at: t.last_activity_at,
    links: t.links ?? [],
    pinned: t.pinned ?? false,
    hidden_from_team: t.hidden_from_team ?? false,
    sources: t.sources ?? [],
  };
}

export function toWorkingOnOutput(card: ApiCard): WorkingOnOutput {
  return {
    narrative: card.narrative,
    team_visible: card.team_visible ?? false,
    updated_at: card.updated_at ?? null,
    updated_by: card.updated_by,
    threads: (card.threads ?? []).map(toThreadOutput),
    reporters: (card.reporters ?? []).map(toReporterOutput),
  };
}

/** "  [active] Title: summary  <id>" for a terminal. */
export function threadLine(t: { id: string; title: string; status: string; summary: string }): string {
  const summary = t.summary ? `: ${stripControl(t.summary)}` : "";
  return `  [${stripControl(t.status)}] ${stripControl(t.title)}${summary}  ${stripControl(t.id)}`;
}

function cardText(card: WorkingOnOutput): string {
  if (!card.narrative && card.threads.length === 0) return "Your Working on card is empty.";
  const lines: string[] = [];
  if (card.narrative) lines.push(sanitizeBody(card.narrative), "");
  if (card.threads.length) {
    lines.push("Threads:", ...card.threads.map(threadLine));
  } else {
    lines.push("No threads.");
  }
  lines.push(`Shared with your team: ${card.team_visible ? "yes" : "no"}`);
  if (card.updated_at) {
    const by = card.updated_by ? ` by ${stripControl(card.updated_by)}` : "";
    lines.push(`Updated ${stripControl(card.updated_at)}${by}`);
  }
  return lines.join("\n");
}

// The statuses an update may set. Removing a thread from the card is the
// person's choice in the nocal app, so the CLI does not offer "dropped".
const UPDATE_STATUSES = ["active", "waiting", "done"] as const;
type UpdateStatus = (typeof UPDATE_STATUSES)[number];

// The API's limits for a thread link. The API drops a bad link from an
// update without saying so, so the CLI refuses it first.
const LINKS_MAX = 5;
const LINK_MAX_CHARS = 2048;

/** Refuse a --link the API would drop: not HTTPS, user info, not ASCII, spaces, or too long. */
function checkLink(value: string): void {
  const bad = (why: string) =>
    usageError(`--link ${JSON.stringify(stripControl(value))} ${why}. Send an https:// URL with a punycode host and a percent-encoded path.`);
  if (!value) throw bad("is empty");
  if (value.length > LINK_MAX_CHARS) throw bad(`is longer than ${LINK_MAX_CHARS} characters`);
  if (!/^[\x21-\x7e]+$/.test(value)) throw bad("has spaces, control characters or characters that are not ASCII");
  // URL() repairs "https:host", "https:/host" and backslashes; the API does not.
  if (!/^https:\/\/[^/\\]/i.test(value)) throw bad("does not start with https:// and a host");
  let url: URL;
  try {
    url = new URL(value);
  } catch {
    throw bad("is not a URL");
  }
  if (url.protocol !== "https:") throw bad("is not an HTTPS link");
  if (!url.hostname) throw bad("has no host");
  if (url.username || url.password || value.split(/[/?#]/, 3)[2]?.includes("@")) throw bad("has a user name or password");
}

export const workingOnCommand: CommandModule = (program, ctx) => {
  const workingOn = program
    .command("working-on")
    .description("Read your Working on card and report what you are working on");

  workingOn
    .command("get")
    .description("Show your own Working on card")
    .addHelpText(
      "after",
      `
Output: {"narrative","team_visible","updated_at","updated_by",
"threads":[thread...],"reporters":[...]}. When team_visible is false, your
teammates cannot see the card. Share it in the nocal app.
Threads are active and waiting work, then work done in the last 7 days.`,
    )
    .action(async () => {
      const card = await request(ctx.api(), "get", "/agent/working-on/");
      const result: WorkingOnOutput = toWorkingOnOutput(card);
      ctx.output().result(result, cardText);
    });

  workingOn
    .command("update")
    .description("Report work on one thread of your Working on card")
    .argument("[title]", "The thread title, one line (at most 120 characters). Needed unless you pass --thread")
    .option("--summary <text>", "One line on where the work stands (at most 280 characters)")
    .option("--status <status>", `The thread status: ${UPDATE_STATUSES.join(", ")}`)
    .option("--thread <id>", "Update this thread: an id from `nocal working-on get` or an earlier update's thread_id")
    .option("--link <url>", `An https:// link for the thread, ASCII only. Repeat for more, at most ${LINKS_MAX}`, collect)
    .addHelpText(
      "after",
      `
Which thread it updates:
  1. --thread with one of your thread ids: that thread. A title then renames
     it, unless you renamed it yourself in the nocal app.
  2. Else your thread with the same title that is not done (case and spaces
     do not matter), even one you removed from the card.
  3. Else a new thread. With --thread and no title, an unknown id is an error
     (thread_not_found).

An update that succeeds may still change less than you sent. Fields you
edited yourself in the nocal app win, and a thread you removed stays removed.
To confirm a change such as --status done, check \`nocal working-on get\`.

nocal shows the update as coming from "nocal CLI".

The CLI never changes your card's summary text or who can see it. Set those in
the nocal app.

Output: {"updated","created","thread_ids","thread_id"}.

Examples:
  nocal working-on update "Ship the CLI team command" --summary "Tests pass, PR in review"
  nocal working-on update --thread <id> --status done`,
    )
    .action(
      async (
        title: string | undefined,
        options: { summary?: string; status?: string; thread?: string; link?: string[] },
      ) => {
        if (title !== undefined && !title.trim()) throw usageError("The title must not be empty.");
        if (title === undefined && options.thread === undefined) {
          throw usageError("Pass a title, or --thread with an id from `nocal working-on get`.");
        }
        if (options.thread !== undefined && !options.thread.trim()) throw usageError("--thread needs a thread id.");
        const links = options.link ?? [];
        if (links.length > LINKS_MAX) throw usageError(`Pass at most ${LINKS_MAX} --link values.`);
        for (const link of links) checkLink(link);
        if (options.status !== undefined && !(UPDATE_STATUSES as readonly string[]).includes(options.status)) {
          throw usageError(`--status must be one of ${UPDATE_STATUSES.join(", ")}.`);
        }
        const entry: ApiUpdateEntry = {};
        if (options.thread !== undefined) entry.thread_id = options.thread;
        if (title !== undefined) entry.title = title;
        if (options.status !== undefined) entry.status = options.status as UpdateStatus;
        if (options.summary !== undefined) entry.summary = options.summary;
        if (links.length) entry.links = links;

        // The API names the source from the OAuth app ("nocal CLI"). The body
        // has no source field, and never carries the narrative or team_visible.
        const body = await request(ctx.api(), "post", "/agent/working-on/updates/", { body: { threads: [entry] } });
        const thread_ids = body.thread_ids ?? [];
        const result: WorkingOnUpdateOutput = {
          updated: body.updated ?? 0,
          created: body.created ?? 0,
          thread_ids,
          thread_id: thread_ids[0] ?? null,
        };
        ctx.output().result(result, (r) => {
          const id = r.thread_id === null ? "" : ` ${stripControl(r.thread_id)}`;
          return r.created ? `Created thread${id}.` : `Updated thread${id}.`;
        });
      },
    );
};
