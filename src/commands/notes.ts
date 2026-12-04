import { apiError, CliError, sanitizeBody, stripControl, toConflictError, usageError } from "../errors.js";
import type { components } from "../generated/api.js";
import { readTextInput } from "../input.js";
import { addPageOptions, listText, pageQuery, toListOutput, type ListOutput, type PageOptions } from "../paging.js";
import { request, type RequestClient } from "../request.js";
import { confirmAction } from "../confirm.js";
import { notesInTree, readFolderTree } from "./folders.js";
import type { CommandModule } from "./types.js";

type ApiNote = components["schemas"]["Note"];
type ApiNoteItem = components["schemas"]["NoteItem"];

/**
 * A note in list, create and edit output. Public contract: add fields only.
 *
 * `last_modified_date` is the API's string, unchanged. Pass it back to
 * `nocal notes edit --expected-last-modified` as is: the API compares it to
 * the microsecond.
 */
export interface NoteSummary {
  id: string;
  title: string;
  /** ADHOC, DAILY, WEEKLY, EVENT or SPACE. More values may be added. */
  type: string;
  folder_id: string | null;
  creation_date: string;
  last_modified_date: string;
  /** The day of a daily note (YYYY-MM-DD), else null. */
  associated_date: string | null;
  /** The first day of a weekly note's week (YYYY-MM-DD), else null. */
  associated_week: string | null;
  /** The event reference of an event note, else null. */
  associated_event: string | null;
  is_pinned: boolean;
}

/** `nocal notes get --json` output. Public contract: add fields only. */
export interface NoteOutput extends NoteSummary {
  content_markdown: string;
}

/** `nocal notes list --json` output. Public contract: add fields only. */
export type NotesListOutput = ListOutput<NoteSummary>;

/** `nocal notes create --json` and `nocal notes edit --json` output. Public contract: add fields only. */
export type NoteWriteOutput = NoteSummary;

/**
 * `nocal notes pin --json` and `nocal notes unpin --json` output: every
 * pinned note, in pin order. `next` is always null. Public contract: add
 * fields only.
 */
export type NotesPinsOutput = ListOutput<NoteSummary>;

/** `nocal notes trash restore --json` output. Public contract: add fields only. */
export interface NotesTrashRestoreOutput {
  ok: true;
  /** The ids you asked to restore. An id that was not in the trash is left as it was. */
  note_ids: string[];
}

/** `nocal notes trash empty --json` output. Public contract: add fields only. */
export interface NotesTrashEmptyOutput {
  ok: true;
}

export function toNoteSummary(note: ApiNote | ApiNoteItem): NoteSummary {
  return {
    id: note.id,
    title: note.title,
    type: note.type,
    folder_id: note.folder_id ?? null,
    creation_date: note.creation_date,
    last_modified_date: note.last_modified_date,
    associated_date: note.associated_date ?? null,
    associated_week: note.associated_week ?? null,
    associated_event: note.associated_event ?? null,
    is_pinned: note.is_pinned,
  };
}

// A note id is 32 hex characters (a UUID without dashes). This also keeps
// the API's own routes (recent, trash, search, pins, export) out.
const NOTE_ID = /^[0-9a-f]{32}$/i;
const DAY_NOTE_REF = /^d:(\d{4}-\d{2}-\d{2})$/;
const WEEK_NOTE_REF = /^w:(\d{4}-\d{2}-\d{2})$/;
const EVENT_NOTE_REF = /^e:([A-Za-z0-9_-]+)$/;

/** The note id forms the CLI takes: help text for a note id argument or flag. */
export const NOTE_REF_HELP = `A note id, or one of:
  d:YYYY-MM-DD   the daily note for that day
  w:YYYY-MM-DD   the weekly note for the week that starts that day
                 (a Monday, Sunday or Saturday, as your week starts)
  e:<event-ref>  the meeting note for an event: the note's associated_event
                 value. \`nocal events list\` cannot give you this ref yet.`;

/**
 * Find the note an id names. A plain id is returned as is. A daily, weekly
 * or event id (`d:`, `w:`, `e:`) is looked up without a redirect, so the
 * result has the real id and the note.
 *
 * With `create`, a missing daily, weekly or event note is created (the API's
 * `create_if_not_found`), and `created` is true. A plain id with `create` is
 * a usage error.
 */
export async function resolveNoteRef(
  api: RequestClient,
  ref: string,
  options: { create?: boolean } = {},
): Promise<{ id: string; note?: ApiNote; created?: boolean }> {
  if (NOTE_ID.test(ref)) {
    if (options.create) throw usageError("--create works only with a d:, w: or e: note id. A plain note id must exist.");
    return { id: ref };
  }
  let get: (query: { redirect: false; create_if_not_found?: true }) => Promise<ApiNote>;
  let match: RegExpExecArray | null;
  if ((match = DAY_NOTE_REF.exec(ref))) {
    const date_str = match[1]!;
    get = (query) => request(api, "get", "/notes/d:{date_str}/", { path: { date_str }, query });
  } else if ((match = WEEK_NOTE_REF.exec(ref))) {
    const week_str = match[1]!;
    get = (query) => request(api, "get", "/notes/w:{week_str}/", { path: { week_str }, query });
  } else if ((match = EVENT_NOTE_REF.exec(ref))) {
    const encoded_event_id = match[1]!;
    get = (query) => request(api, "get", "/notes/e:{encoded_event_id}/", { path: { encoded_event_id }, query });
  } else {
    throw usageError(
      `"${stripControl(ref)}" is not a note id. Pass a 32-character note id, or d:YYYY-MM-DD, w:YYYY-MM-DD or e:<event-ref>.`,
    );
  }
  try {
    const note = await get({ redirect: false });
    return { id: note.id, note };
  } catch (err) {
    // Look first, so `created` is true only for a note this call made.
    if (!options.create || !(err instanceof CliError) || err.status !== 404) throw err;
  }
  const note = await get({ redirect: false, create_if_not_found: true });
  return { id: note.id, note, created: true };
}

/** Read the Markdown body from `--file`: a path, or "-" for stdin. */
async function readBody(file: string | undefined, stdin: NodeJS.ReadableStream): Promise<string | undefined> {
  return file === undefined ? undefined : readTextInput(file, stdin, "--file");
}

/**
 * The Markdown body of a note read with `content_format=markdown`. An API
 * without Markdown support leaves the field out; that is an error, not an
 * empty note.
 */
function markdownOf(note: ApiNote): string {
  if (typeof note.content_markdown !== "string") {
    throw apiError("This nocal API does not support Markdown notes yet. Update the server or try again later.");
  }
  return note.content_markdown;
}

/**
 * The `expected_last_modified` to send with a body write. With
 * `--expected-last-modified`, it is that value, unchanged. With `--force`,
 * it is the note's value just before the write, which can overwrite changes
 * made since you read the note.
 */
async function expectedLastModified(
  api: RequestClient,
  resolved: { id: string; note?: ApiNote },
  options: { expectedLastModified?: string; force?: boolean },
): Promise<string> {
  if (options.expectedLastModified !== undefined) return options.expectedLastModified;
  // Use the string as the API sent it. Never parse and format it again.
  return (
    resolved.note?.last_modified_date ??
    (await request(api, "get", "/notes/{id}/", { path: { id: resolved.id } })).last_modified_date
  );
}

function noteLine(note: NoteSummary): string {
  return `${stripControl(`${note.id}`)}  ${stripControl(`${note.last_modified_date}`)}  ${stripControl(note.title) || "(untitled)"}`;
}

export const notesCommand: CommandModule = (program, ctx) => {
  const notes = program.command("notes").description("List, read, create and edit notes (Markdown)");

  addPageOptions(
    notes
      .command("list")
      .description("List your notes")
      .option("--folder <id>", "Only notes in this folder")
      .option("--unfiled", "Only notes that are in no folder")
      .option("--query <text>", "Search notes for this text (title and body)")
      .option("--include-trash", "Also list notes in the trash"),
    "Notes",
  )
    .addHelpText(
      "after",
      `
Output: {"items":[note...],"next":<cursor or null>}. Pass next back with --cursor.
--query searches with the API's search, and does not combine with --folder,
--unfiled or --include-trash.`,
    )
    .action(
      async (options: PageOptions & { folder?: string; unfiled?: boolean; query?: string; includeTrash?: boolean }) => {
        if (options.folder !== undefined && options.unfiled) throw usageError("Pass --folder or --unfiled, not both.");
        if (options.query !== undefined && (options.folder !== undefined || options.unfiled || options.includeTrash)) {
          throw usageError("--query does not combine with --folder, --unfiled or --include-trash.");
        }
        if (options.query !== undefined && !options.query.trim()) throw usageError("--query needs some text to search for.");
        const page = pageQuery(options);
        const api = ctx.api();

        let result: NotesListOutput;
        if (options.query !== undefined) {
          const body = await request(api, "get", "/notes/search/", {
            query: { q: options.query, hide_marks: true, ...page },
          });
          result = toListOutput(body, (r) => toNoteSummary(r.note), page);
        } else {
          const body = await request(api, "get", "/notes/", {
            query: {
              folder_id: options.unfiled ? "" : options.folder,
              include_trash: options.includeTrash ? true : undefined,
              ...page,
            },
          });
          result = toListOutput(body, toNoteSummary, page);
        }
        ctx.output().result(result, (r) => listText(r, "No notes.", noteLine));
      },
    );

  notes
    .command("get")
    .description("Print a note as Markdown")
    .argument("<id>", NOTE_REF_HELP)
    .addHelpText(
      "after",
      `
On a terminal this prints the Markdown body. With --json (or when piped) it
prints the note with content_markdown and last_modified_date. Pass that
last_modified_date to \`nocal notes edit --expected-last-modified\` unchanged.`,
    )
    .action(async (ref: string) => {
      const api = ctx.api();
      const { id } = await resolveNoteRef(api, ref);
      const note = await request(api, "get", "/notes/{id}/", { path: { id }, query: { content_format: "markdown" } });
      const result: NoteOutput = { ...toNoteSummary(note), content_markdown: markdownOf(note) };
      ctx.output().result(result, (r) => sanitizeBody(r.content_markdown));
    });

  notes
    .command("create")
    .description("Create a note from Markdown")
    .requiredOption("--title <title>", "The note title")
    .option("--folder <id>", "Create the note in this folder (default: no folder)")
    .option("--file <path>", 'Read the Markdown body from a file, or "-" for stdin (default: an empty note)')
    .action(async (options: { title: string; folder?: string; file?: string }) => {
      const markdown = await readBody(options.file, ctx.runtime.stdin);
      const note = await request(ctx.api(), "post", "/notes/", {
        body: {
          title: options.title,
          ...(markdown !== undefined ? { content_markdown: markdown } : {}),
          ...(options.folder !== undefined ? { folder_id: options.folder } : {}),
        },
      });
      const result: NoteWriteOutput = toNoteSummary(note);
      ctx.output().result(result, (r) => `Created note ${stripControl(`${r.id}`)}: ${stripControl(r.title)}`);
    });

  notes
    .command("edit")
    .description("Replace a note's Markdown body, its title, or both")
    .argument("<id>", NOTE_REF_HELP)
    .option("--file <path>", 'Read the new Markdown body from a file, or "-" for stdin')
    .option("--title <title>", "Set a new title")
    .option(
      "--expected-last-modified <value>",
      "Write only if the note's last_modified_date is still this value. Required with --file unless you pass --force",
    )
    .option("--force", "With --file: write without --expected-last-modified. This can overwrite changes made since you read the note")
    .option("--create", "With a d:, w: or e: id: create the daily, weekly or meeting note first if it does not exist")
    .addHelpText(
      "after",
      `
The new body replaces the whole note. To write a body, pass the
last_modified_date you read with \`nocal notes get <id> --json\` as
--expected-last-modified. The API refuses the write if the note changed since
then, so you never overwrite a change you have not seen.

--force skips that check: the CLI reads the note just before the write and
uses its current last_modified_date. This can overwrite changes made since you
read the note. Use it only when you do not care about those changes.

If the note changed, the command exits 6 with error code "conflict" and
current_last_modified in the error. It never retries. Read the note again,
merge, and edit again.

--create (d:, w: and e: ids only) creates a missing daily, weekly or meeting
note, then writes to it. A new note needs no --expected-last-modified. If the
note already exists, --file still needs --expected-last-modified or --force.
It never replaces a note with a new id. A meeting note can be created only
for an event on your primary calendar.

  nocal notes edit d:2026-12-02 --create --file today.md`,
    )
    .action(
      async (
        ref: string,
        options: { file?: string; title?: string; expectedLastModified?: string; force?: boolean; create?: boolean },
      ) => {
        if (options.file === undefined && options.title === undefined) {
          throw usageError("Pass --file (the new Markdown body), --title, or both.");
        }
        if (options.expectedLastModified !== undefined && options.force) {
          throw usageError("Pass --expected-last-modified or --force, not both.");
        }
        if (options.file === undefined && (options.expectedLastModified !== undefined || options.force)) {
          throw usageError(`${options.force ? "--force" : "--expected-last-modified"} applies only with --file.`);
        }
        const needsCheck = options.file !== undefined && options.expectedLastModified === undefined && !options.force;
        const checkMessage =
          "--file needs --expected-last-modified: the last_modified_date from `nocal notes get <id> --json`. " +
          "Or pass --force to write without the check, which can overwrite changes made since you read the note.";
        // With --create, a note this call makes needs no check. Only the API can tell.
        if (needsCheck && !options.create) throw usageError(checkMessage);
        if (options.create && NOTE_ID.test(ref)) {
          throw usageError("--create works only with a d:, w: or e: note id. A plain note id must exist.");
        }
        const api = ctx.api();
        const markdown = await readBody(options.file, ctx.runtime.stdin);
        const resolved = await resolveNoteRef(api, ref, { create: options.create === true });
        if (needsCheck && !resolved.created) throw usageError(`The note already exists. ${checkMessage}`);

        const body: components["schemas"]["PatchedNote"] = {};
        if (options.title !== undefined) body.title = options.title;
        if (markdown !== undefined) {
          body.content_markdown = markdown;
          // A note this call just made has no changes to lose: use its own value.
          body.expected_last_modified = await expectedLastModified(api, resolved, {
            ...options,
            force: options.force || (resolved.created === true && options.expectedLastModified === undefined),
          });
        }

        let note: ApiNote;
        try {
          note = await request(api, "patch", "/notes/{id}/", { path: { id: resolved.id }, body });
        } catch (err) {
          throw (
            toConflictError(err, (current) => {
              const now = current ? ` Its last_modified_date is now ${current}.` : "";
              const since = stripControl(body.expected_last_modified ?? "");
              return `Note ${resolved.id} changed since ${since}.${now} Read it again, merge your change, and edit again.`;
            }) ?? err
          );
        }
        const result: NoteWriteOutput = toNoteSummary(note);
        const verb = resolved.created ? "Created and updated" : "Updated";
        ctx.output().result(result, (r) => `${verb} note ${stripControl(`${r.id}`)} (last modified ${stripControl(r.last_modified_date)})`);
      },
    );

  notes
    .command("pin")
    .description("Pin notes. New pins go after the ones you have")
    .argument("<id...>", "Note ids to pin (d:, w: and e: ids work too)")
    .addHelpText(
      "after",
      `
A note that is already pinned keeps its place. The API keeps up to 10 pins.

Output: {"items":[note],"next":null}: every pinned note, in pin order.

The CLI reads your pins, adds these notes and sends the whole list back. A
pin someone makes in that moment can be lost.

API: GET /folders/?include_notes=true, then PUT /notes/pins/
Needs scope: folders:read notes:write`,
    )
    .action(async (refs: string[]) => {
      const api = ctx.api();
      const ids = await resolveIds(api, refs);
      const current = await pinnedIds(api);
      const wanted = [...current, ...ids.filter((id) => !current.includes(id))];
      await writePins(wanted.length === current.length ? undefined : wanted, current);
    });

  notes
    .command("unpin")
    .description("Unpin notes. The other pins keep their order")
    .argument("<id...>", "Note ids to unpin (d:, w: and e: ids work too)")
    .addHelpText(
      "after",
      `
A note that is not pinned is skipped.

Output: {"items":[note],"next":null}: the notes still pinned, in pin order.

The CLI reads your pins, removes these notes and sends the whole list back.
A pin someone makes in that moment can be lost.

API: GET /folders/?include_notes=true, then PUT /notes/pins/
Needs scope: folders:read notes:write`,
    )
    .action(async (refs: string[]) => {
      const api = ctx.api();
      const ids = await resolveIds(api, refs);
      const current = await pinnedIds(api);
      const wanted = current.filter((id) => !ids.includes(id));
      await writePins(wanted.length === current.length ? undefined : wanted, current);
    });

  /** Send the new pin list, or with `wanted` undefined, print the pins as they are. */
  async function writePins(wanted: string[] | undefined, current: string[]): Promise<void> {
    const api = ctx.api();
    let pinned: ApiNoteItem[];
    if (wanted === undefined) {
      // Nothing to change: print the pins as read, and write nothing.
      pinned = current.map((id) => pinCache.get(id)!);
    } else {
      pinned = await request(api, "put", "/notes/pins/", { body: { pinnedNotes: pinPositions(wanted, pinCache) } });
    }
    const result: NotesPinsOutput = { items: pinned.map(toNoteSummary), next: null };
    ctx.output().result(result, (r) => listText(r, "No pinned notes.", noteLine));
  }

  // The pin keys read by pinnedIds, for pinPositions.
  const pinCache = new Map<string, ApiNoteItem>();

  /** The pinned note ids, in pin order. */
  async function pinnedIds(api: RequestClient): Promise<string[]> {
    const pinned = [...notesInTree(await readFolderTree(api, true))].filter((n) => n.is_pinned);
    pinned.sort(byPinOrder);
    for (const note of pinned) pinCache.set(note.id, note);
    return [...new Set(pinned.map((n) => n.id))];
  }

  const trash = notes.command("trash").description("Notes in the trash");

  trash
    .command("restore")
    .description("Move notes out of the trash")
    .argument("<id...>", "Ids of notes in the trash (from `nocal notes trash list`)")
    .addHelpText(
      "after",
      `
An id that is not in the trash is left as it was.

Output: {"ok":true,"note_ids":[...]}: the ids you passed.

API: POST /notes/trash/ with operation=restore (notes_trash_create)
Needs scope: notes:write`,
    )
    .action(async (ids: string[]) => {
      for (const id of ids) {
        if (!NOTE_ID.test(id)) throw usageError(`"${stripControl(id)}" is not a note id. Pass ids from \`nocal notes trash list\`.`);
      }
      const noteIds = [...new Set(ids)];
      await trashOperation({ operation: "restore", note_ids: noteIds });
      const result: NotesTrashRestoreOutput = { ok: true, note_ids: noteIds };
      ctx.output().result(result, (r) => `Restored ${r.note_ids.length} note${r.note_ids.length === 1 ? "" : "s"} from the trash.`);
    });

  trash
    .command("empty")
    .description("Delete every note in the trash for good")
    .option("--yes", "Do it without asking. Scripts must pass it")
    .addHelpText(
      "after",
      `
This cannot be undone. Asks first on a terminal. In a script, pass --yes, or
it exits 2 (confirmation_required) and sends nothing.

Output: {"ok":true}

API: POST /notes/trash/ with operation=delete_all (notes_trash_create)
Needs scope: notes:write`,
    )
    .action(async (options: { yes?: boolean }) => {
      await confirmAction(ctx.runtime, {
        yes: options.yes === true,
        question: "Delete every note in the trash for good? This cannot be undone.",
        command: "nocal notes trash empty",
      });
      await trashOperation({ operation: "delete_all" });
      const result: NotesTrashEmptyOutput = { ok: true };
      ctx.output().result(result, () => "Emptied the trash.");
    });

  /** POST /notes/trash/. It answers 200 or 204 with no body, so this does not use `request`. */
  async function trashOperation(body: components["schemas"]["NotesTrashOperationRequest"]): Promise<void> {
    const api = ctx.api();
    const response = await api.request({ method: "POST", path: "/notes/trash/", json: body });
    if (!response.ok) throw await api.errorFor(response);
  }
};

/** Resolve note refs to ids, in order, without repeats. */
async function resolveIds(api: RequestClient, refs: string[]): Promise<string[]> {
  const ids: string[] = [];
  for (const ref of refs) {
    const { id } = await resolveNoteRef(api, ref);
    if (!ids.includes(id)) ids.push(id);
  }
  return ids;
}

/** Pin order: the API keeps `ordinal` as each pin's index. */
function byPinOrder(a: ApiNoteItem, b: ApiNoteItem): number {
  const oa = a.ordinal ?? Number.MAX_SAFE_INTEGER;
  const ob = b.ordinal ?? Number.MAX_SAFE_INTEGER;
  if (oa !== ob) return oa - ob;
  return (a.pin_sort_key ?? "") < (b.pin_sort_key ?? "") ? -1 : (a.pin_sort_key ?? "") > (b.pin_sort_key ?? "") ? 1 : 0;
}

/**
 * The PUT /notes/pins/ list for `ids`, in that order. The first pin keeps
 * its pin_sort_key (or, when it has none, takes ordinal 0, the first place).
 * Each other pin goes after the one before it, so the API keeps this order.
 */
export function pinPositions(
  ids: string[],
  known: ReadonlyMap<string, Pick<ApiNoteItem, "pin_sort_key">>,
): components["schemas"]["PinnedNote"][] {
  return ids.map((note_id, i) => {
    if (i > 0) return { note_id, after_id: ids[i - 1]! };
    const key = known.get(note_id)?.pin_sort_key;
    return key ? { note_id, pin_sort_key: key } : { note_id, ordinal: 0 };
  });
}
