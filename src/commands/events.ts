import { Option } from "commander";
import { parseTimeBound } from "../dates.js";
import { stripControl, usageError } from "../errors.js";
import type { components } from "../generated/api.js";
import { addPageOptions, listText, pageQuery, toListOutput, type ListOutput, type PageOptions } from "../paging.js";
import { request } from "../request.js";
import type { CommandModule } from "./types.js";

type ApiEvent = components["schemas"]["Event"];
type ApiAttendee = components["schemas"]["Attendee"];

/** An attendee in event output. Public contract: add fields only. */
export interface AttendeeOutput {
  email: string;
  name: string | null;
  /** UNKNOWN, ACCEPTED, DECLINED, TENTATIVE or NEEDS_ACTION. More values may be added. */
  rsvp_status: string;
  is_organizer: boolean;
  is_self: boolean;
  is_optional: boolean;
}

/**
 * An event in `nocal events list` output. Public contract: add fields only.
 *
 * Times are the API's ISO 8601 strings, unchanged. A recurring event is
 * listed once per occurrence; each occurrence has its own `id`.
 */
export interface EventSummary {
  /** Pass this to `nocal events get`. */
  id: string;
  /** The event's iCalendar UID. All occurrences of a recurring event share it. */
  uid: string;
  title: string | null;
  start_time: string;
  end_time: string;
  start_time_zone: string | null;
  end_time_zone: string | null;
  is_all_day: boolean;
  /** TENTATIVE, CONFIRMED or CANCELLED. More values may be added. */
  status: string;
  location: string | null;
  /** The video call link, if the event has one. */
  join_url: string | null;
  organizer: string | null;
  /** The calendar id (see `nocal calendars list`). */
  calendar_id: string;
  /** The id of the recurring series, or null for a one-off event. */
  series_id: string | null;
  recurrence_id: string | null;
  attendees: AttendeeOutput[];
}

/** `nocal events get --json` output. Public contract: add fields only. */
export interface EventOutput extends EventSummary {
  description: string | null;
}

function toAttendee(a: ApiAttendee): AttendeeOutput {
  return {
    email: a.email,
    name: a.name ?? null,
    rsvp_status: a.rsvp_status,
    is_organizer: a.is_organizer,
    is_self: a.is_self,
    is_optional: a.is_optional ?? false,
  };
}

export function toEventSummary(event: ApiEvent): EventSummary {
  return {
    id: event.id,
    uid: event.uid,
    title: event.title ?? null,
    start_time: event.start_time,
    end_time: event.end_time,
    start_time_zone: event.start_time_zone ?? null,
    end_time_zone: event.end_time_zone ?? null,
    is_all_day: event.is_all_day ?? false,
    status: event.status,
    location: event.location ?? null,
    join_url: event.conferencing_details?.join_url ?? null,
    organizer: event.organizer ?? null,
    calendar_id: event.calendar,
    series_id: event.series ?? null,
    recurrence_id: event.recurrence_id ?? null,
    attendees: (event.attendees ?? []).map(toAttendee),
  };
}

export function toEventOutput(event: ApiEvent): EventOutput {
  return { ...toEventSummary(event), description: event.description ?? null };
}

const pad = (n: number) => String(n).padStart(2, "0");

/** "2026-10-09 14:00" in local time, or "2026-10-09 (all day)". */
function localStart(event: EventSummary): string {
  const start = new Date(event.start_time);
  if (Number.isNaN(start.getTime())) return stripControl(`${event.start_time}`);
  if (event.is_all_day) return `${stripControl(event.start_time.slice(0, 10))} (all day)`;
  return `${start.getFullYear()}-${pad(start.getMonth() + 1)}-${pad(start.getDate())} ${pad(start.getHours())}:${pad(start.getMinutes())}`;
}


/** The `--view` values of `nocal events list`. More may be added. */
export const EVENT_VIEWS = ["one-on-ones", "recurring", "internal", "external", "notable", "unanswered"] as const;
export type EventView = (typeof EVENT_VIEWS)[number];

/**
 * What a `--view` adds to each event, under `view_details`. Public contract:
 * add fields only. Each view sends only its own fields:
 *
 * - `one-on-ones`: `participants`, `recurrence_frequency`
 * - `recurring`: `cancellation_rate`, `acceptance_rate`, `user_acceptance_rate`
 * - `notable`: `reasons`, `score`
 * - `unanswered`: `next_occurrence`, `conflicts`
 *
 * `internal` and `external` add nothing, so their events have no `view_details`.
 */
export interface EventViewDetails {
  /** The other people in a one-on-one. */
  participants?: AttendeeOutput[];
  /** How often a one-on-one repeats, such as WEEKLY. More values may be added. */
  recurrence_frequency?: string;
  /** Share of occurrences in the last 90 and next 30 days that were cancelled, 0 to 1. */
  cancellation_rate?: number;
  /** Share of guest answers that were "accepted", 0 to 1. */
  acceptance_rate?: number;
  /** Share of occurrences you accepted, 0 to 1. */
  user_acceptance_rate?: number;
  /** Why nocal thinks the event is notable. */
  reasons?: string[];
  score?: number;
  /** The next time the event happens. */
  next_occurrence?: string;
  /** Accepted events that overlap it. */
  conflicts?: EventSummary[];
}

/** An event in `nocal events list` output. Public contract: add fields only. */
export interface EventListItem extends EventSummary {
  /** Only with `--view`. See `EventViewDetails`. */
  view_details?: EventViewDetails;
}

/** `nocal events list --json` output. Public contract: add fields only. */
export type EventsListOutput = ListOutput<EventListItem>;

/** One id in `nocal events get --many <id>...` output. Public contract: add fields only. */
export interface EventLookupOutput {
  /** The id you passed. */
  id: string;
  /** False when nocal has no such event on your calendars. */
  found: boolean;
  /** The event, or null when `found` is false. */
  event: EventOutput | null;
}

/**
 * `nocal events get --many <id>... --json` output, for one id or more. One
 * item per id, in the order given. `next` is always null. Public contract:
 * add fields only.
 */
export type EventsGetManyOutput = ListOutput<EventLookupOutput>;

const EVENT_ID = /^\w+$/;

interface ListQuery {
  after?: string;
  before?: string;
  include_cancelled?: string;
  per_page?: number;
  page?: number;
}

interface EventsPage {
  results: EventListItem[];
  next?: string | null;
}

/** A page whose items are wrapped, such as `{event, reasons, score}`. */
function wrapped<W extends { event: ApiEvent }>(
  body: { results: W[]; next?: string | null },
  details: (item: W) => EventViewDetails,
): EventsPage {
  return { next: body.next, results: body.results.map((item) => ({ ...toEventSummary(item.event), view_details: details(item) })) };
}

const plain = (body: { results: ApiEvent[]; next?: string | null }): EventsPage => ({
  next: body.next,
  results: body.results.map(toEventSummary),
});

/** Read one page of a calendar's events: the schedule, the raw events or a view. */
async function readEvents(
  api: Parameters<typeof request>[0],
  calendar: string,
  source: EventView | "schedule" | "raw",
  query: ListQuery,
): Promise<EventsPage> {
  const path = { calendar_id: calendar };
  switch (source) {
    case "schedule":
      return plain(await request(api, "get", "/calendars/{calendar_id}/schedule/", { path, query }));
    case "raw":
      return plain(await request(api, "get", "/calendars/{calendar_id}/events/", { path, query }));
    case "internal":
      return plain(await request(api, "get", "/calendars/{calendar_id}/internal/", { path, query }));
    case "external":
      return plain(await request(api, "get", "/calendars/{calendar_id}/external/", { path, query }));
    case "one-on-ones":
      return wrapped(await request(api, "get", "/calendars/{calendar_id}/one-on-ones/", { path, query }), (w) => ({
        participants: (w.participants ?? []).map(toAttendee),
        recurrence_frequency: w.recurrence_frequency,
      }));
    case "notable":
      return wrapped(await request(api, "get", "/calendars/{calendar_id}/notable/", { path, query }), (w) => ({
        reasons: w.reasons,
        score: w.score,
      }));
    case "unanswered": {
      const { include_cancelled: _unused, ...rest } = query;
      return wrapped(await request(api, "get", "/calendars/{calendar_id}/unresponded-rsvps/", { path, query: rest }), (w) => ({
        next_occurrence: w.next_occurrence,
        conflicts: (w.conflicts ?? []).map(toEventSummary),
      }));
    }
    case "recurring": {
      // The schema says a page, but the API sends a bare array. Read both.
      const body: unknown = await request(api, "get", "/calendars/{calendar_id}/recurring/", { path, query });
      type Row = components["schemas"]["RecurringMeeting"];
      const page = Array.isArray(body) ? { results: body as Row[], next: null } : (body as { results: Row[]; next?: string | null });
      return wrapped(page, (w) => ({
        cancellation_rate: w.cancellation_rate,
        acceptance_rate: w.acceptance_rate,
        user_acceptance_rate: w.user_acceptance_rate,
      }));
    }
  }
}

/** The text after an event's title for a view, such as "(external, new guests)". */
function viewSuffix(e: EventListItem): string {
  const d = e.view_details;
  if (!d) return "";
  if (d.reasons && d.reasons.length > 0) return `  (${d.reasons.map((r) => stripControl(r)).join(", ")})`;
  if (d.conflicts && d.conflicts.length > 0) return `  (${d.conflicts.length} conflict${d.conflicts.length === 1 ? "" : "s"})`;
  return "";
}

function eventText(e: EventOutput): string {
  const lines = [
    stripControl(e.title ?? "(no title)"),
    `When: ${e.is_all_day ? `${stripControl(e.start_time.slice(0, 10))} (all day)` : `${stripControl(`${e.start_time}`)} to ${stripControl(`${e.end_time}`)}`}`,
  ];
  if (e.location) lines.push(`Where: ${stripControl(e.location)}`);
  if (e.join_url) lines.push(`Join: ${stripControl(e.join_url)}`);
  if (e.organizer) lines.push(`Organizer: ${stripControl(e.organizer)}`);
  if (e.attendees.length) {
    lines.push("Attendees:");
    for (const a of e.attendees) lines.push(`  ${stripControl(a.name ?? a.email)} <${stripControl(a.email)}> ${stripControl(`${a.rsvp_status}`)}`);
  }
  lines.push(`Id: ${stripControl(`${e.id}`)}`);
  // Keep the description's line breaks; clean each line.
  if (e.description) lines.push("", ...e.description.split(/\r\n|\r|\n/).map((line) => stripControl(line)));
  return lines.join("\n");
}

interface ListOptions extends PageOptions {
  from?: string;
  to?: string;
  calendar?: string;
  includeCancelled?: boolean;
  view?: EventView;
  /** False with `--no-expand`. */
  expand?: boolean;
}

/** Check `--from`, `--to`, `--view` and `--no-expand`. Returns the API's after and before. */
function listBounds(options: ListOptions): { after?: string; before?: string } {
  if (options.view && options.expand === false) throw usageError("Pass --view or --no-expand, not both.");
  if (options.view === "recurring") {
    if (options.from !== undefined || options.to !== undefined) {
      throw usageError("--view recurring takes no --from or --to: it lists the recurring events you have now.");
    }
    return {};
  }
  const optional = options.view === "unanswered";
  if (!optional) {
    if (options.from === undefined) throw usageError("--from is required.");
    if (options.to === undefined) throw usageError("--to is required.");
  }
  const from = options.from === undefined ? undefined : parseTimeBound(options.from, "--from", "start");
  const to = options.to === undefined ? undefined : parseTimeBound(options.to, "--to", "end");
  if (from && to && from.getTime() >= to.getTime()) throw usageError("--to must be after --from.");
  return { after: from?.toISOString(), before: to?.toISOString() };
}

export const eventsCommand: CommandModule = (program, ctx) => {
  const events = program.command("events").description("List and read calendar events (read only)");

  addPageOptions(
    events
      .command("list")
      .description("List events between two times, one row per occurrence")
      .option("--from <when>", "Start: a date (YYYY-MM-DD) or an ISO 8601 date and time. Required, except with --view unanswered or recurring")
      .option("--to <when>", "End: a date (YYYY-MM-DD, the whole day is included) or an ISO 8601 date and time. Required, except with --view unanswered or recurring")
      .option("--calendar <id>", "A calendar id from `nocal calendars list` (default: your primary calendar)")
      .option("--include-cancelled", "Also list cancelled events")
      .addOption(new Option("--view <name>", "Only one kind of event (see below)").choices(EVENT_VIEWS))
      .option("--no-expand", "List a recurring series as one row, as nocal stores it, instead of one row per occurrence"),
    "Events",
  )
    .addHelpText(
      "after",
      `
It reads one calendar: your primary calendar unless you pass --calendar (see
\`nocal calendars list\`). To get fewer events, narrow --from and --to instead
of paging with a small --limit.

Time zones: a date such as 2026-10-09 means that whole day in your local time
zone (set TZ to change it). --to with a date includes that day. A date and time
with an offset (2026-10-09T09:00:00Z, 2026-10-09T09:00-04:00) is exact; one
without an offset is local time. Event times in the output are the API's
ISO 8601 strings. Events you declined are not listed.

Views (--view):
  one-on-ones  Your 1:1 meetings (recurring series with one other person).
  recurring    Your recurring meetings that still run, with how often they are
               cancelled and accepted. Takes no --from or --to, and no pages.
  internal     Meetings with only people from your own email domains.
  external     Meetings with at least one guest from another domain.
  notable      Meetings nocal thinks matter, with the reasons.
  unanswered   Invites you have not answered, newest first, with the events
               they overlap. --from and --to are optional (default: from now).
Each event in a view has a "view_details" object with what that view adds.
one-on-ones, recurring and external list a recurring series once, not once per
occurrence. So does --no-expand.

Output: {"items":[event...],"next":<cursor or null>}, sorted by start time
(views and --no-expand keep the API's order).

Examples:
  nocal events list --from 2026-10-09 --to 2026-10-09
  nocal events list --from 2026-10-05 --to 2026-10-11 --calendar <id>
  nocal events list --from 2026-10-05 --to 2026-10-11 --view external
  nocal events list --view unanswered`,
    )
    .action(async (options: ListOptions) => {
      const bounds = listBounds(options);
      const calendar = options.calendar ?? "primary";
      if (!calendar.trim()) throw usageError("--calendar needs a calendar id.");
      const page = pageQuery(options);
      const source = options.view ?? (options.expand === false ? "raw" : "schedule");
      const body = await readEvents(ctx.api(), calendar, source, {
        ...bounds,
        include_cancelled: options.includeCancelled ? "true" : undefined,
        ...page,
      });
      const result: EventsListOutput = toListOutput(body, (e) => e, page);
      const which = options.calendar === undefined ? "your primary calendar" : `calendar ${stripControl(calendar)}`;
      ctx.output().result(result, (r) =>
        listText(r, `No events on ${which}.`, (e) => `${localStart(e)}  ${stripControl(e.title ?? "(no title)")}  ${stripControl(`${e.id}`)}${viewSuffix(e)}`),
      );
    });

  events
    .command("get")
    .description("Show one event, or several with --many")
    .argument("<ids...>", "Event ids from `nocal events list`. More than one needs --many")
    .option("--many", 'Read every id in one request, from any of your calendars, and print {"items":[...],"next":null}')
    .addHelpText(
      "after",
      `
Without --many it takes one id, reads that event on your primary calendar and
prints the event. Ids from \`nocal events list --calendar <other>\` need --many.

With --many it reads every id in one request, from any of your synced
calendars, and prints {"items":[{"id","found","event"}...],"next":null} in the
order given, even for one id. An id nocal does not know has "found": false
and "event": null; the command still exits 0.

Examples:
  nocal events get <id>
  nocal events get --many <id> <id> <id> --json`,
    )
    .action(async (ids: string[], options: { many?: boolean }) => {
      for (const id of ids) {
        if (!EVENT_ID.test(id)) throw usageError(`"${id}" is not an event id. Use an id from \`nocal events list\`.`);
      }
      if (!options.many && ids.length > 1) {
        throw usageError("Pass --many to read more than one event: nocal events get --many <id> <id>...");
      }
      if (!options.many) {
        const event = await request(ctx.api(), "get", "/events/{event_id}/", { path: { event_id: ids[0]! } });
        const result: EventOutput = toEventOutput(event);
        ctx.output().result(result, eventText);
        return;
      }
      const body = await request(ctx.api(), "post", "/events/batch-get/", { body: { event_ids: ids } });
      const byId = new Map(body.events.map((row) => [row.event_id, row]));
      const items = ids.map((id): EventLookupOutput => {
        const row = byId.get(id);
        const event = row?.exists && row.event ? toEventOutput(row.event) : null;
        return { id, found: event !== null, event };
      });
      const result: EventsGetManyOutput = { items, next: null };
      const missing = items.filter((i) => !i.found).length;
      if (missing > 0) ctx.output().note(`${missing} of ${items.length} events were not found.`);
      ctx.output().result(result, (r) =>
        r.items
          .map((i) => (i.event ? `${localStart(i.event)}  ${stripControl(i.event.title ?? "(no title)")}  ${stripControl(`${i.id}`)}` : `${stripControl(`${i.id}`)}  (not found)`))
          .join("\n"),
      );
    });
};
