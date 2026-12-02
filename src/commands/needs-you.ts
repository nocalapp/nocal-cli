import { parseTimeBound } from "../dates.js";
import { stripControl, usageError } from "../errors.js";
import type { components } from "../generated/api.js";
import { collect } from "../options.js";
import { listText, type ListOutput } from "../paging.js";
import { request } from "../request.js";
import { toEventSummary, type EventSummary } from "./events.js";
import { reviewLine } from "./proposals.js";
import type { CommandModule } from "./types.js";

type ApiItem = components["schemas"]["NeedsYouItem"];
type ApiEvent = components["schemas"]["Event"];

/** The item kinds this CLI knows. The API may add more. */
export const NEEDS_YOU_KINDS = [
  "rsvp",
  "held",
  "conflict",
  "proposal",
  "task",
  "ai",
  "org_invite",
] as const satisfies readonly ApiItem["kind"][];

/** `data` of an `rsvp` item (an invite you have not answered) or a `held` item (you said maybe). */
export interface NeedsYouEventData {
  event: EventSummary;
  /** The next start of the event (for a recurring event, the next occurrence). */
  next_occurrence: string;
  /** Your accepted events that overlap it. */
  conflicts: EventSummary[];
}

/** `data` of a `conflict` item: two accepted events that overlap. */
export interface NeedsYouConflictData {
  events: EventSummary[];
  overlap_start: string;
  overlap_end: string;
}

/** `data` of a `proposal` item: an agent proposal waiting for review in nocal. */
export interface NeedsYouProposalData {
  /** Pass this to `nocal proposals get`. */
  proposal_id: string;
  /** The number of changes still pending. */
  item_count: number;
  /** The assistant that made the proposal, or "" for nocal's own agent. */
  source_client: string;
  expires_at: string;
  /** The link that opens the proposal in nocal. Give it to the user. Null on a nocal API older than 4.0.0. */
  review_url: string | null;
}

/** `data` of a `task` item: a task that rolled over to a new week. */
export interface NeedsYouTaskData {
  lineage_id: string;
  task_uuid: string;
  text: string;
  /** The weekly note the task is in. */
  note_id: string;
  week_start: string;
  rolled_over_count: number;
}

/** `data` of an `ai` item: a note with AI content you have not seen. */
export interface NeedsYouAiData {
  note_id: string;
  note_title: string;
  sources: string[];
}

/** `data` of an `org_invite` item. Only the person can accept an invite, in the nocal app. */
export interface NeedsYouOrgInviteData {
  invite_id: string;
  org_id: string;
  org_name: string;
  role: string;
  /** The inviter's name, or null. */
  invited_by: string | null;
  expires_at: string;
}

export type NeedsYouData =
  | NeedsYouEventData
  | NeedsYouConflictData
  | NeedsYouProposalData
  | NeedsYouTaskData
  | NeedsYouAiData
  | NeedsYouOrgInviteData;

/**
 * An item in `nocal needs-you list` output. Public contract: add fields only.
 *
 * `data` has one shape per `kind`. It is null for a kind this CLI does not
 * know yet.
 */
export interface NeedsYouItemOutput {
  /** rsvp, held, conflict, proposal, task, ai or org_invite. More values may be added. */
  kind: string;
  /** The stable item id. Pass it to `nocal needs-you dismiss`. */
  key: string;
  title: string;
  subtitle: string;
  /** When it needs an answer (an event start or an invite expiry), or null. */
  due_at: string | null;
  created_at: string;
  data: NeedsYouData | null;
}

/**
 * `nocal needs-you list --json` output. Public contract: add fields only.
 *
 * `next` is always null today: the API sends the whole feed at once.
 */
export interface NeedsYouListOutput extends ListOutput<NeedsYouItemOutput> {
  /**
   * The server's counts, passed through: `total` plus one entry per kind
   * that has items. Neither `--kind` nor the CLI's own filter changes them.
   */
  counts: Record<string, number>;
}

/** `nocal needs-you dismiss --json` output. Public contract: add fields only. */
export interface NeedsYouDismissOutput {
  key: string;
  /** When the item comes back, or null: it stays hidden until its source changes. */
  until: string | null;
}

const events = (list: ApiEvent[] | undefined) => (list ?? []).map(toEventSummary);

const isHighRisk = (event: ApiEvent | undefined) => event?.sender_trust?.level === "high-risk";

// The subtitle the API's agent view gives an org invite with no inviter name.
const INVITE_NO_NAME = "You're invited to join";

/**
 * The agent-safe view of a feed item, or null to drop it. An OAuth token
 * (`nocal login`) gets the agent feed, which the API filters. An app token
 * in NOCAL_TOKEN, or a nocal API older than 4.0.0, gets the
 * first-party feed. On that feed the CLI drops high-risk rsvp and held
 * invites and removes inviter emails. It cannot check the events inside
 * `conflicts` or a conflict pair: the API sends their sender_trust as null.
 */
export function agentSafe(item: ApiItem): ApiItem | null {
  switch (item.kind) {
    case "rsvp":
    case "held":
      return isHighRisk(item.data.event) ? null : item;
    case "org_invite": {
      const by = item.data.invited_by;
      if (!by || !by.includes("@")) return item;
      // The first-party subtitle is "Invited by <email>". Use the agent view's text.
      return { ...item, subtitle: INVITE_NO_NAME, data: { ...item.data, invited_by: null } };
    }
    default:
      return item;
  }
}

export function toNeedsYouData(item: ApiItem): NeedsYouData | null {
  switch (item.kind) {
    case "rsvp":
    case "held":
      return {
        event: toEventSummary(item.data.event),
        next_occurrence: item.data.next_occurrence,
        conflicts: events(item.data.conflicts),
      };
    case "conflict":
      return { events: events(item.data.events), overlap_start: item.data.overlap_start, overlap_end: item.data.overlap_end };
    case "proposal":
      return {
        proposal_id: item.data.proposal_id,
        item_count: item.data.item_count,
        source_client: item.data.source_client,
        expires_at: item.data.expires_at,
        review_url: item.data.review_url ?? null,
      };
    case "task":
      return {
        lineage_id: item.data.lineage_id,
        task_uuid: item.data.task_uuid,
        text: item.data.text,
        note_id: item.data.note_id,
        week_start: item.data.week_start,
        rolled_over_count: item.data.rolled_over_count,
      };
    case "ai":
      return { note_id: item.data.note_id, note_title: item.data.note_title, sources: item.data.sources ?? [] };
    case "org_invite":
      // Never the accept token: only the person accepts, in the nocal app.
      return {
        invite_id: item.data.invite_id,
        org_id: item.data.org_id,
        org_name: item.data.org_name,
        role: item.data.role,
        invited_by: item.data.invited_by ?? null,
        expires_at: item.data.expires_at,
      };
    default:
      return null;
  }
}

export function toNeedsYouItem(item: ApiItem): NeedsYouItemOutput {
  return {
    kind: item.kind,
    key: item.key,
    title: item.title,
    subtitle: item.subtitle,
    due_at: item.due_at ?? null,
    created_at: item.created_at,
    data: toNeedsYouData(item),
  };
}

function toCounts(counts: Record<string, unknown> | undefined): Record<string, number> {
  const result: Record<string, number> = { total: 0 };
  for (const [kind, value] of Object.entries(counts ?? {})) if (typeof value === "number") result[kind] = value;
  return result;
}

function itemText(item: NeedsYouItemOutput): string {
  const subtitle = item.subtitle ? `: ${stripControl(item.subtitle)}` : "";
  const due = item.due_at ? `  due ${stripControl(item.due_at)}` : "";
  const line = `[${stripControl(item.kind)}] ${stripControl(item.title)}${subtitle}${due}  ${stripControl(item.key)}`;
  if (item.kind !== "proposal") return line;
  const url = (item.data as NeedsYouProposalData | null)?.review_url ?? null;
  return `${line}\n  ${reviewLine(url, "Review in nocal")}`;
}

// An item key is "<kind>:<id>". The API checks the rest.
const ITEM_KEY = /^[a-z_]+:\S+$/;
const KEY_MAX = 200;

export const needsYouCommand: CommandModule = (program, ctx) => {
  const needsYou = program
    .command("needs-you")
    .description("Read what needs you (invites, conflicts, proposals and more) and dismiss items");

  needsYou
    .command("list")
    .description("List the items that need you, most urgent first")
    .option("--kind <kind>", `Only items of this kind: ${NEEDS_YOU_KINDS.join(", ")}. Repeat for more`, collect)
    .addHelpText(
      "after",
      `
Output: {"items":[item...],"counts":{"total":N,"<kind>":N...},"next":null}.
Each item has kind, key, title, subtitle, due_at, created_at and data (one
shape per kind). counts is the server's count for the whole feed, even with
--kind.

A proposal item's data has review_url: give that link to the user. Only the
user can approve or reject a proposal, in nocal. This CLI has no command to
approve or reject, and \`nocal api\` refuses those routes.`,
    )
    .action(async (options: { kind?: string[] }) => {
      const kinds = options.kind ?? [];
      for (const kind of kinds) {
        if (!(NEEDS_YOU_KINDS as readonly string[]).includes(kind)) {
          throw usageError(`--kind must be one of: ${NEEDS_YOU_KINDS.join(", ")}. Got "${stripControl(kind)}".`);
        }
      }
      const feed = await request(ctx.api(), "get", "/agent/needs-you/");
      const items = (feed.items ?? [])
        .map(agentSafe)
        .filter((item): item is ApiItem => item !== null)
        .filter((item) => kinds.length === 0 || kinds.includes(item.kind));
      const result: NeedsYouListOutput = {
        items: items.map(toNeedsYouItem),
        counts: toCounts(feed.counts),
        next: null,
      };
      const empty = kinds.length ? "Nothing of that kind needs you." : "Nothing needs you.";
      ctx.output().result(result, (r) => listText(r, empty, itemText));
    });

  needsYou
    .command("dismiss")
    .description("Hide one item, until its source changes or until a time")
    .argument("<key>", "The item's key from `nocal needs-you list`, such as rsvp:<event-id>")
    .option(
      "--until <when>",
      "Hide it until this time, which must be in the future: a date (YYYY-MM-DD, the start of that local day) or an ISO 8601 date and time",
    )
    .addHelpText(
      "after",
      `
Without --until, the item stays hidden until its source changes (for
example, the invite's time moves). With --until, it comes back at that time.

Dismissing does not answer an invite or decide a proposal. It only hides the
item from the feed.

Output: {"key","until"}. until is null without --until.`,
    )
    .action(async (key: string, options: { until?: string }) => {
      if (key.length > KEY_MAX || !ITEM_KEY.test(key)) {
        throw usageError(`"${stripControl(key)}" is not an item key. Use a key from \`nocal needs-you list\`, such as rsvp:<event-id>.`);
      }
      let until: string | null = null;
      if (options.until !== undefined) {
        const when = parseTimeBound(options.until, "--until", "start");
        // A past time would hide nothing, and it would replace an earlier
        // dismissal that hid the item until it changed.
        if (when.getTime() <= ctx.runtime.now()) {
          throw usageError(
            "--until must be in the future. A date means the start of that local day; use the next day to hide an item through today.",
          );
        }
        until = when.toISOString();
      }
      const body = await request(ctx.api(), "post", "/agent/needs-you/dismiss/", { body: { key, until } });
      const result: NeedsYouDismissOutput = { key: body.key, until: body.until ?? null };
      ctx.output().result(result, (r) =>
        r.until
          ? `Dismissed ${stripControl(r.key)} until ${stripControl(r.until)}.`
          : `Dismissed ${stripControl(r.key)} until it changes.`,
      );
    });
};
