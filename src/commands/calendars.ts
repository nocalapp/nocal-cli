import { stripControl, usageError } from "../errors.js";
import type { components } from "../generated/api.js";
import { addPageOptions, listText, pageQuery, toListOutput, type ListOutput, type PageOptions } from "../paging.js";
import { request } from "../request.js";
import type { CommandModule } from "./types.js";

type ApiCalendar = components["schemas"]["Calendar"];

/** A calendar in `nocal calendars list` output. Public contract: add fields only. */
export interface CalendarOutput {
  /** Pass this to `nocal events list --calendar`. */
  id: string;
  name: string | null;
  is_primary: boolean;
  time_zone: string;
  color: string | null;
  writeable: boolean;
  is_owned: boolean;
  calendar_account: string;
  /** The provider's id for the calendar (often an email address). */
  remote_id: string;
}

/** `nocal calendars list --json` output. Public contract: add fields only. */
export type CalendarsListOutput = ListOutput<CalendarOutput>;

/** `nocal calendars get --json` output: the same shape as a list item. Public contract: add fields only. */
export type CalendarGetOutput = CalendarOutput;

export function toCalendarOutput(calendar: ApiCalendar): CalendarOutput {
  return {
    id: calendar.id,
    name: calendar.name ?? null,
    is_primary: calendar.is_primary ?? false,
    time_zone: calendar.time_zone,
    color: calendar.color ?? null,
    writeable: calendar.writeable ?? false,
    is_owned: calendar.is_owned ?? false,
    calendar_account: calendar.calendar_account,
    remote_id: calendar.remote_id,
  };
}

export const calendarsCommand: CommandModule = (program, ctx) => {
  const calendars = program.command("calendars").description("List and read your calendars (read only)");

  addPageOptions(calendars.command("list").description("List the calendars nocal syncs for you"), "Calendars").action(
    async (options: PageOptions) => {
      const page = pageQuery(options);
      const body = await request(ctx.api(), "get", "/calendars/", { query: page });
      const result: CalendarsListOutput = toListOutput(body, toCalendarOutput, page);
      ctx.output().result(result, (r) =>
        listText(r, "No calendars.", (c) => `${stripControl(`${c.id}`)}  ${stripControl(c.name ?? c.remote_id)}${c.is_primary ? "  (primary)" : ""}`),
      );
    },
  );

  calendars
    .command("get")
    .description("Show one calendar")
    .argument("[id]", "A calendar id from `nocal calendars list`, the provider's calendar id (often an email address), or primary", "primary")
    .addHelpText(
      "after",
      `
Without an id it shows your primary calendar.

Output: the same calendar object as one item of \`nocal calendars list\`.

Examples:
  nocal calendars get
  nocal calendars get <id> --json`,
    )
    .action(async (id: string) => {
      if (!id.trim()) throw usageError("Pass a calendar id, or leave it out for your primary calendar.");
      const calendar = await request(ctx.api(), "get", "/calendars/{calendar_id}/", { path: { calendar_id: id } });
      const result: CalendarGetOutput = toCalendarOutput(calendar);
      ctx.output().result(result, (c) =>
        [
          `${stripControl(c.name ?? c.remote_id)}${c.is_primary ? "  (primary)" : ""}`,
          `Id: ${stripControl(`${c.id}`)}`,
          `Provider id: ${stripControl(c.remote_id)}`,
          `Time zone: ${stripControl(c.time_zone)}`,
          `Writeable: ${c.writeable ? "yes" : "no"}`,
        ].join("\n"),
      );
    });
};
