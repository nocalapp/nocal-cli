import { parseDay } from "../dates.js";
import { CliError, ExitCode, firstApiError, stripControl, withMessage } from "../errors.js";
import type { components } from "../generated/api.js";
import { request } from "../request.js";
import { toNoteSummary, type NoteSummary } from "./notes.js";
import type { CommandModule } from "./types.js";

type ApiWeeklyNoteStart = components["schemas"]["WeeklyNoteStartResponse"];

/**
 * `nocal week start --json` output: the week's note, the same fields as a
 * note in `nocal notes create` output, plus how it was started. Public
 * contract: add fields only.
 */
export interface WeekStartOutput extends NoteSummary {
  /**
   * The first day of the week (YYYY-MM-DD), from the user's week start
   * setting. It can differ from `associated_week`, which the API keys on a
   * Monday.
   */
  week_start: string;
  /** `blank` or `copy_previous`. More values may be added. */
  template: string;
  /** The id of the weekly note that was copied, or null for a blank note. */
  copied_from: string | null;
  /** True when a new note was made. False when the week's empty note was used. */
  created: boolean;
}

export function toWeekStartOutput(note: ApiWeeklyNoteStart): WeekStartOutput {
  return {
    ...toNoteSummary(note),
    week_start: note.week_start,
    template: note.template,
    copied_from: note.copied_from ?? null,
    created: note.created,
  };
}

function weekStartText(r: WeekStartOutput): string {
  const id = stripControl(r.id);
  const week = stripControl(r.week_start);
  const verb = r.created ? "Created weekly note" : "Used the empty weekly note";
  const copied = r.copied_from ? `, copied from note ${stripControl(r.copied_from)}` : "";
  return `${verb} ${id} for the week of ${week}${copied}: ${stripControl(r.title) || "(untitled)"}`;
}

/**
 * The error for a failed `week start`. A 409 weekly_note_exists becomes a
 * `weekly_note_exists` error (exit 6) with the note's id as `note_id`. The
 * rest keep their code and exit code and get a clearer message. Each error
 * that says "Nothing was stored" is one the API stores nothing for.
 */
function startError(err: unknown): unknown {
  if (!(err instanceof CliError)) return err;
  const item = firstApiError(err.details);
  const code = item?.code;
  if (err.status === 409 && code === "weekly_note_exists") {
    const extra = item?.details as { note_id?: unknown } | undefined;
    const noteId = typeof extra?.note_id === "string" ? extra.note_id : null;
    const id = noteId === null ? null : stripControl(noteId);
    const read = id ? ` Its id is ${id}. Run \`nocal notes get ${id}\` to read it.` : "";
    return new CliError(`HTTP 409: the weekly note for this week already has text. It was not changed.${read}`, {
      code: "weekly_note_exists",
      exitCode: ExitCode.Conflict,
      status: 409,
      details: err.details,
      fields: { note_id: noteId },
      cause: err,
    });
  }
  if (err.status === 404 && code === "no_previous_week") {
    return withMessage(
      err,
      "HTTP 404: there is no earlier weekly note with text to copy. Nothing was stored. " +
        "Run `nocal week start` without --copy-previous for a blank note.",
    );
  }
  if (err.status === 404 && code === "note_not_found") {
    return withMessage(
      err,
      "HTTP 404: the week's empty note was deleted during the call. Nothing was stored. Run the command again.",
    );
  }
  if (err.status === 400 && (code === "ydoc_sync_failed" || code === "note_too_large")) {
    return withMessage(
      err,
      "HTTP 400: nocal cannot copy the previous weekly note (it cannot be converted, or the copy is too large). " +
        "Nothing was stored. Running it again will not help.",
    );
  }
  if (err.status === 503 && code === "ydoc_sync_failed") {
    return withMessage(
      err,
      "HTTP 503: nocal could not reach its note service. Nothing was stored. Try again later.",
    );
  }
  if (err.status === 405) {
    return withMessage(
      err,
      "HTTP 405: this nocal API does not support `nocal week start` yet. " +
        "It needs nocal API 4.0.0 or later.",
    );
  }
  return err;
}

export const weekCommand: CommandModule = (program, ctx) => {
  const week = program.command("week").description("Start your weekly note");

  week
    .command("start")
    .description("Create your weekly note for this week, blank or copied from your last weekly note")
    .option("--copy-previous", "Copy your most recent earlier weekly note that has text (default: a blank note)")
    .option("--week <date>", "Start the note for the week that has this day, as YYYY-MM-DD (default: today)")
    .addHelpText(
      "after",
      `
This does what the nocal app offers on an empty weekly note: start blank or
copy last week. The CLI has no "generate" option: it never runs a model.

The week follows your week start setting. Without --week, it is the week of
today in your nocal time zone.

--copy-previous copies your nearest earlier weekly note that has text. Every
copied task, done or not, gets a new id and keeps its link to the task it
came from (the same lineage_id).

If the week's note exists but is empty (for example, \`nocal tasks add\`
made it), the command uses it: created is false. A blank start leaves it as
it is; --copy-previous fills it.

The command never overwrites text. If the week's note already has text, it
exits 6 with error code "weekly_note_exists" and the note's id as note_id.
Read it with \`nocal notes get <note_id>\`. So a retry after a timeout is
safe.

For these errors, nothing was stored:
- No earlier weekly note with text to copy (404 no_previous_week): exits 4.
  Run it without --copy-previous for a blank note.
- The week's empty note was deleted during the call (404 note_not_found):
  exits 4. Run it again.
- nocal cannot copy the previous note (400 ydoc_sync_failed or
  note_too_large): exits 4. Running it again will not help.
- nocal could not reach its note service (503 ydoc_sync_failed): exits 4.
  Try again later.

A nocal API without this endpoint answers 405: exits 4. It needs a newer
nocal API.

Output: the note, the same shape as \`nocal notes create\` output, plus
week_start, template, copied_from and created.`,
    )
    .action(async (options: { copyPrevious?: boolean; week?: string }) => {
      const date = options.week === undefined ? undefined : parseDay(options.week, "--week");
      let note: ApiWeeklyNoteStart;
      try {
        note = await request(ctx.api(), "post", "/notes/weekly/", {
          body: {
            template: options.copyPrevious ? "copy_previous" : "blank",
            ...(date !== undefined ? { date } : {}),
          },
        });
      } catch (err) {
        throw startError(err);
      }
      const result: WeekStartOutput = toWeekStartOutput(note);
      ctx.output().result(result, weekStartText);
    });
};
