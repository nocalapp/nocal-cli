import { sanitizeBody, stripControl } from "../errors.js";
import type { components } from "../generated/api.js";
import { request } from "../request.js";
import type { CommandModule } from "./types.js";

type ApiBrief = components["schemas"]["DailyBrief"];

/** One section of a brief, such as "Today" with a few short items. Public contract: add fields only. */
export interface BriefSectionOutput {
  heading: string;
  items: string[];
}

/** A morning brief or an evening close. Public contract: add fields only. */
export interface BriefOutput {
  id: string;
  /** The day it is for (YYYY-MM-DD), in your time zone. */
  date: string;
  /** brief or close. More values may be added. */
  kind: string;
  summary: string;
  sections: BriefSectionOutput[];
  /** The agent run that wrote it, or null. See `nocal runs get`. */
  run_id: string | null;
  updated_at: string;
}

/** `nocal brief today --json` output. Public contract: add fields only. */
export interface BriefTodayOutput {
  /** Today (YYYY-MM-DD) in your time zone. */
  date: string;
  /** This morning's brief, or null when there is none yet. */
  brief: BriefOutput | null;
  /** This evening's close, or null when there is none yet. */
  close: BriefOutput | null;
}

/** The API stores sections as free JSON. Keep only well-formed ones. */
function toSections(value: unknown): BriefSectionOutput[] {
  if (!Array.isArray(value)) return [];
  const sections: BriefSectionOutput[] = [];
  for (const section of value) {
    if (typeof section !== "object" || section === null) continue;
    const { heading, items } = section as { heading?: unknown; items?: unknown };
    sections.push({
      heading: typeof heading === "string" ? heading : "",
      items: Array.isArray(items) ? items.filter((i): i is string => typeof i === "string") : [],
    });
  }
  return sections;
}

export function toBriefOutput(brief: ApiBrief | null | undefined): BriefOutput | null {
  if (!brief) return null;
  return {
    id: brief.id,
    date: brief.date,
    kind: brief.kind,
    summary: brief.summary,
    sections: toSections(brief.sections),
    run_id: brief.run_id ?? null,
    updated_at: brief.updated_at,
  };
}

function briefText(label: string, brief: BriefOutput | null): string[] {
  if (!brief) return [`${label}: none yet.`];
  const lines = [`${label}:`];
  if (brief.summary) lines.push(...sanitizeBody(brief.summary).split(/\r\n|\r|\n/).map((l) => `  ${l}`));
  for (const section of brief.sections) {
    lines.push("", `  ${stripControl(section.heading) || "(no heading)"}`);
    for (const item of section.items) lines.push(`    - ${stripControl(item)}`);
  }
  return lines;
}

export const briefCommand: CommandModule = (program, ctx) => {
  const brief = program.command("brief").description("Read today's brief and close from the nocal agent (read only)");

  brief
    .command("today")
    .description("Show today's morning brief and evening close")
    .addHelpText(
      "after",
      `
The nocal agent writes a brief in the morning and a close in the evening.
"Today" is today's date in your nocal time zone. Each one is null until the
agent has written it.

Output: {"date","brief","close"}. brief and close are each
{"id","date","kind","summary","sections":[{"heading","items":[...]}],"run_id","updated_at"}
or null.

Example:
  nocal brief today --json`,
    )
    .action(async () => {
      const body = await request(ctx.api(), "get", "/agent/briefs/today/");
      const result: BriefTodayOutput = {
        date: body.date,
        brief: toBriefOutput(body.brief),
        close: toBriefOutput(body.close),
      };
      ctx.output().result(result, (r) =>
        [`Today: ${stripControl(r.date)}`, "", ...briefText("Brief", r.brief), "", ...briefText("Close", r.close)].join("\n"),
      );
    });
};
