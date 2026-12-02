import { CliError, firstApiError, stripControl, toConflictError, usageError, withMessage } from "../errors.js";
import type { components } from "../generated/api.js";
import { listText, parseLimit, type ListOutput } from "../paging.js";
import { request } from "../request.js";
import { NOTE_REF_HELP, resolveNoteRef } from "./notes.js";
import type { CommandModule } from "./types.js";

type ApiTask = components["schemas"]["Task"];

/**
 * A task in `nocal tasks list` and `nocal tasks add` output. Public contract:
 * add fields only.
 *
 * A task lives in a note. The API reads it from the note's content.
 */
export interface TaskOutput {
  /** Pass this to `nocal tasks done` and `nocal tasks undo`. */
  uuid: string;
  /** The same for every copy of a task (for example, a task that rolled over to a new week). */
  lineage_id: string;
  text: string | null;
  is_completed: boolean | null;
  /** How often the task resets, such as "never". */
  reset_period: string | null;
  modified_at: string;
  created_at: string;
  /** The note the task is in, or null. */
  note_id: string | null;
  note_title: string | null;
  /** The task this one also checks off when you toggle it, or null. */
  cascade_to: string | null;
}

/**
 * `nocal tasks list --json` output. Public contract: add fields only.
 *
 * `next` is always null: the API does not page tasks. `truncated` is true
 * when the API sent as many tasks as asked for, so there may be more.
 */
export interface TasksListOutput extends ListOutput<TaskOutput> {
  truncated: boolean;
}

/** `nocal tasks add --json` output: the new task. Public contract: add fields only. */
export type TaskAddOutput = TaskOutput;

/** `nocal tasks done --json` and `nocal tasks undo --json` output. Public contract: add fields only. */
export interface TaskToggleOutput {
  uuid: string;
  is_completed: boolean;
}

export function toTaskOutput(task: ApiTask): TaskOutput {
  return {
    uuid: task.uuid,
    lineage_id: task.lineage_id,
    text: task.text ?? null,
    is_completed: task.is_completed ?? null,
    reset_period: task.reset_period ?? null,
    modified_at: task.modified_at,
    created_at: task.created_at,
    note_id: task.note_id ?? null,
    note_title: task.note_title ?? null,
    cascade_to: task.cascade_to ?? null,
  };
}

/** The most tasks the API lists in one call. */
export const TASKS_MAX_LIMIT = 50;
/** The longest task text the API takes, in characters, after whitespace is collapsed. */
export const TASK_TEXT_MAX = 2000;

// The API's routes take only letters and digits for a task or folder id. A
// task id is up to 32 characters (a UUID without dashes).
const TASK_UUID = /^[A-Za-z0-9]{1,32}$/;
const FOLDER_ID = /^[A-Za-z0-9]{1,64}$/;

/** The task text as the API stores it: every run of whitespace (newlines too) becomes one space. */
export function cleanTaskText(text: string): string {
  return text.split(/\s+/).filter(Boolean).join(" ");
}

function taskLine(task: TaskOutput): string {
  const box = task.is_completed ? "[x]" : "[ ]";
  const text = stripControl(task.text ?? "") || "(no text)";
  const note = task.note_title ? `  (${stripControl(task.note_title)})` : "";
  return `${box} ${text}${note}  ${stripControl(task.uuid)}`;
}

function listTasksText(list: TasksListOutput): string {
  const text = listText(list, "No open tasks.", taskLine);
  if (!list.truncated) return text;
  return `${text}\nShowing the first ${list.items.length} open tasks. There may be more.`;
}

function checkTaskUuid(uuid: string): void {
  if (!TASK_UUID.test(uuid)) {
    throw usageError(`"${stripControl(uuid)}" is not a task id. Use a uuid from \`nocal tasks list\`.`);
  }
}

// The advice for an add that may or may not have stored the task.
const MAY_HAVE_ADDED = "The task may have been added. Run `nocal tasks list` before you add it again.";

/**
 * The error for a failed `tasks add`. Says when nothing was stored (a 409
 * conflict, or a 503 ydoc_sync_failed) and when the task may have been added
 * (a network error or any other 5xx).
 */
function addError(err: unknown): unknown {
  const conflict = toConflictError(
    err,
    () =>
      "The note kept changing while the task was added. Nothing was stored. " +
      "Run `nocal tasks list` to check, then add the task again.",
  );
  if (conflict) return conflict;
  if (!(err instanceof CliError)) return err;
  if (err.status === 503 && firstApiError(err.details)?.code === "ydoc_sync_failed") {
    return withMessage(
      err,
      "HTTP 503: nocal could not reach its note service, so the task was not added. Nothing was stored. Try again later.",
    );
  }
  if (err.code === "network_error" || (err.status !== undefined && err.status >= 500)) {
    return withMessage(err, `${err.message.replace(/\.?$/, ".")} ${MAY_HAVE_ADDED}`);
  }
  return err;
}

/**
 * The error for a failed `tasks done` or `tasks undo`. Each error mapped
 * here means nothing was stored. A 409 content_conflict becomes a
 * `conflict` error (exit 6). The rest keep their code and exit code and get
 * a clearer message.
 */
function toggleError(err: unknown, uuid: string): unknown {
  const conflict = toConflictError(
    err,
    () => "The note changed while the task was updated. Nothing was stored. Run the command again.",
  );
  if (conflict) return conflict;
  if (!(err instanceof CliError)) return err;
  const code = firstApiError(err.details)?.code;
  const task = stripControl(uuid);
  if (err.status === 409 && code === "task_not_in_note") {
    return withMessage(
      err,
      `HTTP 409: task ${task} is no longer in its note. Nothing was stored. Run \`nocal tasks list\` to get the current tasks.`,
    );
  }
  if (err.status === 503 && code === "ydoc_sync_failed") {
    return withMessage(err, "HTTP 503: nocal could not update the note. Nothing was stored. Try again later.");
  }
  if (err.status === 400 && (code === "ydoc_sync_failed" || code === "note_too_large")) {
    return withMessage(
      err,
      "HTTP 400: nocal cannot update this note (it cannot be converted or is too large). Nothing was stored. " +
        "Running it again will not help.",
    );
  }
  if (err.status === 404 && code === "task_not_found") {
    return withMessage(
      err,
      `HTTP 404: task ${task} was removed from its note. Nothing was stored. Run \`nocal tasks list\` to get the current tasks.`,
    );
  }
  if (err.status === 404 && code === "note_not_found") {
    return withMessage(err, `HTTP 404: the note of task ${task} was deleted. Nothing was stored.`);
  }
  return err;
}

/** The error when the note `--note` names cannot be found. */
function noteRefError(err: unknown, ref: string): unknown {
  if (!(err instanceof CliError) || err.status !== 404 || !/^[dwe]:/.test(ref)) return err;
  return withMessage(
    err,
    `${err.message.replace(/\.?$/, ".")} The note ${stripControl(ref)} does not exist. A d:, w: or e: note must ` +
      "already exist. Leave out --note to use this week's weekly note, which is created if needed.",
  );
}

export const tasksCommand: CommandModule = (program, ctx) => {
  const tasks = program.command("tasks").description("List, add and check off tasks (tasks live inside notes)");

  tasks
    .command("list")
    .description("List your open tasks, most recently changed first")
    .option("--limit <n>", `The most tasks to list, 1 to ${TASKS_MAX_LIMIT} (default: ${TASKS_MAX_LIMIT})`)
    .option("--folder <id>", "Only tasks in notes in this folder (space) and its subfolders")
    .addHelpText(
      "after",
      `
Output: {"items":[task...],"next":null,"truncated":true|false}.
Only open (not completed) tasks are listed. The API lists at most
${TASKS_MAX_LIMIT} tasks and has no next page, so next is always null.
truncated is true when the API sent as many tasks as --limit asked for:
there may be more.`,
    )
    .action(async (options: { limit?: string; folder?: string }) => {
      const limit = options.limit === undefined ? TASKS_MAX_LIMIT : parseLimit(options.limit, TASKS_MAX_LIMIT);
      if (options.folder !== undefined && !FOLDER_ID.test(options.folder)) {
        throw usageError(`"${stripControl(options.folder)}" is not a folder id. A folder id has only letters and digits.`);
      }
      const api = ctx.api();
      const body =
        options.folder !== undefined
          ? await request(api, "get", "/folders/{folder_id}/tasks/", { path: { folder_id: options.folder }, query: { limit } })
          : await request(api, "get", "/tasks/", { query: { limit } });
      const items = body.map(toTaskOutput);
      const result: TasksListOutput = { items, next: null, truncated: items.length >= limit };
      ctx.output().result(result, listTasksText);
    });

  tasks
    .command("add")
    .description("Add an open task to a note (default: this week's weekly note)")
    .argument("<text...>", "The task text. The words are joined with spaces")
    .option(
      "--note <id>",
      "Add the task to this note, which must already exist (default: your weekly note for this week, created if needed)",
    )
    .addHelpText(
      "after",
      `
The task goes at the end of the note. Line breaks and runs of spaces become
one space. The text can be up to ${TASK_TEXT_MAX} characters after that. Put
-- before text that starts with "-".

Open editors get the new note content pushed to them, so text typed in that
note in the last few seconds can be lost.

Not idempotent: each call adds a task. Run \`nocal tasks list\` first so you
do not add a task that is already there. The CLI never retries. After a
timeout, list the tasks before you add it again.

If the note keeps changing while the task is added, the command exits 6
with error code "conflict". Nothing was stored; list the tasks and add it
again.

--note takes ${NOTE_REF_HELP.charAt(0).toLowerCase()}${NOTE_REF_HELP.slice(1)}

A d:, w: or e: note must already exist. Only the default weekly note is
created when it is missing.

When this week's note does not exist, the command creates a blank one. To
start from last week's note instead, run \`nocal week start --copy-previous\`
first.

Output: the new task, the same shape as an item of \`nocal tasks list\`.`,
    )
    .action(async (words: string[], options: { note?: string }) => {
      const text = cleanTaskText(words.join(" "));
      if (!text) throw usageError("The task text is blank. Pass some text to add.");
      const length = [...text].length;
      if (length > TASK_TEXT_MAX) {
        throw usageError(`The task text is ${length} characters. The most is ${TASK_TEXT_MAX}.`);
      }
      const api = ctx.api();
      let noteId: string | undefined;
      if (options.note !== undefined) {
        try {
          noteId = (await resolveNoteRef(api, options.note)).id;
        } catch (err) {
          throw noteRefError(err, options.note);
        }
      }
      let task: ApiTask;
      try {
        task = await request(api, "post", "/tasks/", { body: { text, ...(noteId !== undefined ? { note_id: noteId } : {}) } });
      } catch (err) {
        throw addError(err);
      }
      const result: TaskAddOutput = toTaskOutput(task);
      ctx.output().result(result, (r) => {
        const where = r.note_title ? ` to ${stripControl(r.note_title)}` : "";
        return `Added task ${stripControl(r.uuid)}${where}: ${stripControl(r.text ?? "")}`;
      });
    });

  const toggle = (name: "done" | "undo", isCompleted: boolean, description: string) =>
    tasks
      .command(name)
      .description(description)
      .argument(
        "<uuid>",
        "The task's uuid from `nocal tasks list`, `nocal tasks add` or `nocal tasks done` (list shows open tasks only)",
      )
      .addHelpText(
        "after",
        `
Open editors get the new note content pushed to them, so text typed in that
note in the last few seconds can be lost.

The task changes in its note. If it already has the new state, the note
does not change and open editors get no push. A retry is safe.

For these errors, nothing was stored:
- The note changed during the call: exits 6 with error code "conflict".
  Run the command again.
- The task is no longer in its note (409 task_not_in_note): exits 4. Run
  \`nocal tasks list\` again.
- nocal could not update the note (503 ydoc_sync_failed): exits 4. Try
  again later.
- nocal cannot update this note (400 ydoc_sync_failed or note_too_large):
  exits 4. Running it again will not help.
- An unknown task, or a task or note removed during the call (404): exits 4.

For other errors, the task may or may not have changed. The toggle sets a
value, so running it again is safe.

Output: {"uuid","is_completed"}.`,
      )
      .action(async (uuid: string) => {
        checkTaskUuid(uuid);
        try {
          await request(ctx.api(), "patch", "/tasks/{task_uuid}/", {
            path: { task_uuid: uuid },
            body: { is_completed: isCompleted, modified_at: new Date(ctx.runtime.now()).toISOString() },
          });
        } catch (err) {
          throw toggleError(err, uuid);
        }
        const result: TaskToggleOutput = { uuid, is_completed: isCompleted };
        ctx.output().result(result, (r) =>
          r.is_completed ? `Checked off task ${stripControl(r.uuid)}.` : `Marked task ${stripControl(r.uuid)} as not done.`,
        );
      });

  toggle("done", true, "Check off a task");
  toggle("undo", false, "Mark a checked-off task as not done");
};
