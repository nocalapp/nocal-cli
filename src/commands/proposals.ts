import { sanitizeBody, stripControl, usageError } from "../errors.js";
import type { components } from "../generated/api.js";
import { listText, type ListOutput } from "../paging.js";
import { request } from "../request.js";
import type { CommandModule } from "./types.js";

type ApiProposal = components["schemas"]["Proposal"];
type ApiProposalItem = components["schemas"]["ProposalItem"];

/** `preview` of a `focus_block` item: a new event that blocks time. */
export interface FocusBlockPreview {
  title: string | null;
  start: string | null;
  end: string | null;
  calendar_id: string | null;
  calendar_name: string | null;
}

/** `preview` of an `event_move` item: a new time for an event. */
export interface EventMovePreview {
  event_id: string | null;
  title: string | null;
  old_start: string | null;
  old_end: string | null;
  new_start: string | null;
  new_end: string | null;
  /** How many other people get the new time, or null when no one else attends. */
  attendee_count: number | null;
  /** True when approving sends the new time to the attendees. */
  notifies_attendees: boolean;
}

/** `preview` of a `decline` item: decline one event. */
export interface DeclinePreview {
  event_id: string | null;
  title: string | null;
  start: string | null;
  end: string | null;
  /** The note the organizer gets with the decline, or "" for none. */
  comment: string | null;
  /** Who gets the decline, or null. */
  organizer: { email: string; name: string | null } | null;
}

/** `preview` of a `weekly_note_section` item: a section added to a weekly note. */
export interface WeeklyNoteSectionPreview {
  week_start: string | null;
  heading: string | null;
  markdown: string | null;
  /** The weekly note, or null when approving creates it. */
  note_id: string | null;
}

export type ProposalPreview = FocusBlockPreview | EventMovePreview | DeclinePreview | WeeklyNoteSectionPreview;

/** One change in a proposal. Public contract: add fields only. */
export interface ProposalItemOutput {
  id: string;
  /** focus_block, event_move, decline or weekly_note_section. More values may be added. */
  kind: string;
  /** pending, approved, rejected, applied, failed or expired. More values may be added. */
  status: string;
  /** Why the agent suggests this change: one sentence of model text, or "". */
  reason: string;
  /** What the change does, one shape per kind. Null for a kind this CLI does not know yet. */
  preview: ProposalPreview | null;
  /** Why the change failed when status is failed, else "". */
  error_code: string;
  /** The event id or note id the change wrote when status is applied, else "". */
  applied_ref: string;
  /** When the person approved or rejected it, or null. */
  decided_at: string | null;
}

/** A proposal in `nocal proposals list` and `get` output. Public contract: add fields only. */
export interface ProposalOutput {
  /** Pass this to `nocal proposals get`. */
  id: string;
  title: string;
  rationale: string;
  /** pending or resolved. More values may be added. */
  status: string;
  /** The assistant that made it, or "" for nocal's own agent. */
  source_client: string;
  run_id: string | null;
  created_at: string;
  expires_at: string;
  /**
   * The link that opens the proposal in nocal, where the person approves or
   * rejects it. Null on a nocal API older than 4.0.0.
   */
  review_url: string | null;
  items: ProposalItemOutput[];
}

/**
 * `nocal proposals list --json` output. Public contract: add fields only.
 *
 * `next` is always null today: the API has no next page.
 */
export interface ProposalsListOutput extends ListOutput<ProposalOutput> {
  /** True when the API returned its cap of 50: older proposals may be missing. */
  truncated: boolean;
}

/** `nocal proposals get --json` output. Public contract: add fields only. */
export type ProposalGetOutput = ProposalOutput;

type Fields = Record<string, unknown>;

const str = (o: Fields, key: string): string | null => (typeof o[key] === "string" ? (o[key] as string) : null);
const num = (o: Fields, key: string): number | null => (typeof o[key] === "number" ? (o[key] as number) : null);

function organizerOf(value: unknown): DeclinePreview["organizer"] {
  if (typeof value !== "object" || value === null) return null;
  const email = str(value as Fields, "email");
  return email === null ? null : { email, name: str(value as Fields, "name") };
}

export function toPreview(kind: string, preview: unknown): ProposalPreview | null {
  if (typeof preview !== "object" || preview === null || Array.isArray(preview)) return null;
  const p = preview as Fields;
  switch (kind) {
    case "focus_block":
      return {
        title: str(p, "title"),
        start: str(p, "start"),
        end: str(p, "end"),
        calendar_id: str(p, "calendar_id"),
        calendar_name: str(p, "calendar_name"),
      };
    case "event_move":
      return {
        event_id: str(p, "event_id"),
        title: str(p, "title"),
        old_start: str(p, "old_start"),
        old_end: str(p, "old_end"),
        new_start: str(p, "new_start"),
        new_end: str(p, "new_end"),
        attendee_count: num(p, "attendee_count"),
        notifies_attendees: p.notifies_attendees === true,
      };
    case "decline":
      return {
        event_id: str(p, "event_id"),
        title: str(p, "title"),
        start: str(p, "start"),
        end: str(p, "end"),
        comment: str(p, "comment"),
        organizer: organizerOf(p.organizer),
      };
    case "weekly_note_section":
      return {
        week_start: str(p, "week_start"),
        heading: str(p, "heading"),
        markdown: str(p, "markdown"),
        note_id: str(p, "note_id"),
      };
    default:
      return null;
  }
}

function toItemOutput(item: ApiProposalItem): ProposalItemOutput {
  return {
    id: item.id,
    kind: item.kind,
    status: item.status,
    reason: item.reason ?? "",
    preview: toPreview(item.kind, item.preview),
    error_code: item.error_code ?? "",
    applied_ref: item.applied_ref ?? "",
    decided_at: item.decided_at ?? null,
  };
}

export function toProposalOutput(proposal: ApiProposal): ProposalOutput {
  return {
    id: proposal.id,
    title: proposal.title,
    rationale: proposal.rationale ?? "",
    status: proposal.status,
    source_client: proposal.source_client ?? "",
    run_id: proposal.run_id ?? null,
    created_at: proposal.created_at,
    expires_at: proposal.expires_at,
    review_url: proposal.review_url ?? null,
    items: (proposal.items ?? []).map(toItemOutput),
  };
}

const text = (value: string | null | undefined, fallback = "?") => stripControl(value ?? fallback);

/** One line that says what an item does, for a terminal. */
function itemSummary(item: ProposalItemOutput): string {
  if (item.preview === null) return stripControl(item.kind);
  switch (item.kind) {
    case "focus_block": {
      const p = item.preview as FocusBlockPreview;
      return `Focus block "${text(p.title, "(no title)")}" ${text(p.start)} to ${text(p.end)}`;
    }
    case "event_move": {
      const p = item.preview as EventMovePreview;
      return `Move "${text(p.title, "(no title)")}" from ${text(p.old_start)} to ${text(p.new_start)}`;
    }
    case "decline": {
      const p = item.preview as DeclinePreview;
      return `Decline "${text(p.title, "(no title)")}" at ${text(p.start)}`;
    }
    case "weekly_note_section": {
      const p = item.preview as WeeklyNoteSectionPreview;
      return `Add "${text(p.heading, "")}" to the weekly note for ${text(p.week_start)}`;
    }
    default:
      return stripControl(item.kind);
  }
}

/**
 * The line that sends the person to nocal, shared by `needs-you list` and
 * `proposals`: "<lead>: <review_url>", or a sentence when the API sent no
 * link (an older API).
 */
export function reviewLine(url: string | null, lead: string): string {
  return `${lead}: ${url ? stripControl(url) : "open it in the nocal app."}`;
}

/** True for a pending proposal whose review time is over. */
function isExpired(p: ProposalOutput, now: number): boolean {
  const expires = Date.parse(p.expires_at);
  return p.status === "pending" && !Number.isNaN(expires) && expires <= now;
}

function proposalLine(p: ProposalOutput, now: number): string {
  const count = p.items.length === 1 ? "1 change" : `${p.items.length} changes`;
  const status = isExpired(p, now) ? "expired" : stripControl(p.status);
  return `${stripControl(`${p.id}`)}  ${status}  ${stripControl(p.title)} (${count})\n  ${reviewLine(p.review_url, "Review in nocal")}`;
}

function proposalText(p: ProposalOutput, now: number): string {
  const lines = [stripControl(p.title)];
  // Indent the agent's text, so no line of it can pass for a CLI line.
  if (p.rationale) lines.push(...sanitizeBody(p.rationale).split(/\r\n|\r|\n/).map((line) => `  ${line}`));
  const expired = isExpired(p, now);
  lines.push(`Status: ${expired ? "expired" : stripControl(p.status)}`, `Expires: ${stripControl(p.expires_at)}`);
  if (p.source_client) lines.push(`From: ${stripControl(p.source_client)}`);
  lines.push(`Id: ${stripControl(`${p.id}`)}`, "Changes:");
  for (const item of p.items) {
    const reason = item.reason ? `  (${stripControl(item.reason)})` : "";
    lines.push(`  [${stripControl(item.status)}] ${itemSummary(item)}${reason}`);
  }
  lines.push(
    "",
    expired
      ? reviewLine(p.review_url, "This proposal expired. It can no longer be approved. See it in nocal")
      : reviewLine(p.review_url, "Approve or reject it in nocal"),
  );
  return lines.join("\n");
}

// The API returns at most this many proposals, newest first.
const LIST_MAX = 50;
const STATUSES = ["pending", "resolved", "all"] as const;
type Status = (typeof STATUSES)[number];
const PROPOSAL_ID = /^[0-9a-f]{32}$/;

export const proposalsCommand: CommandModule = (program, ctx) => {
  const proposals = program
    .command("proposals")
    .description("Read agent proposals (read only; the person approves or rejects them in nocal)");

  proposals
    .command("list")
    .description(`List agent proposals, newest first (at most ${LIST_MAX})`)
    .option("--status <status>", "pending, resolved or all", "pending")
    .addHelpText(
      "after",
      `
Output: {"items":[proposal...],"next":null,"truncated":<bool>}. truncated is
true when the API returned its cap of ${LIST_MAX}. Each proposal has
review_url: give that link to the user. Only the user can approve or reject a
proposal, in nocal. This CLI has no command to approve or reject, and
\`nocal api\` refuses those routes.`,
    )
    .action(async (options: { status: string }) => {
      if (!(STATUSES as readonly string[]).includes(options.status)) {
        throw usageError(`--status must be one of: ${STATUSES.join(", ")}.`);
      }
      const body = await request(ctx.api(), "get", "/agent/proposals/", {
        query: { status: options.status as Status, limit: LIST_MAX },
      });
      const proposals = body.proposals ?? [];
      const result: ProposalsListOutput = {
        items: proposals.map(toProposalOutput),
        next: null,
        truncated: proposals.length >= LIST_MAX,
      };
      const now = ctx.runtime.now();
      const empty = options.status === "pending" ? "No proposals wait for review." : "No proposals.";
      ctx.output().result(result, (r) => {
        const list = listText(r, empty, (p) => proposalLine(p, now));
        return r.truncated ? `${list}\nShowing the ${LIST_MAX} newest. Older proposals are not listed.` : list;
      });
    });

  proposals
    .command("get")
    .description("Show one proposal and its changes")
    .argument("<id>", "A proposal id from `nocal proposals list` or a needs-you proposal item")
    .action(async (id: string) => {
      if (!PROPOSAL_ID.test(id)) {
        throw usageError(`"${stripControl(id)}" is not a proposal id. Use an id from \`nocal proposals list\`.`);
      }
      const proposal = await request(ctx.api(), "get", "/agent/proposals/{proposal_id}/", { path: { proposal_id: id } });
      const result: ProposalGetOutput = toProposalOutput(proposal);
      const now = ctx.runtime.now();
      ctx.output().result(result, (p) => proposalText(p, now));
    });
};
