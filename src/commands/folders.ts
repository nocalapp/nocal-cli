import { apiError, stripControl } from "../errors.js";
import type { components } from "../generated/api.js";
import { request, type RequestClient } from "../request.js";
import { toNoteSummary, type NoteSummary } from "./notes.js";
import type { CommandModule } from "./types.js";

type ApiNoteItem = components["schemas"]["NoteItem"];

/** One folder in `nocal folders tree --json`. Public contract: add fields only. */
export interface FolderNode {
  id: string;
  name: string;
  /** The parent folder's id, or null for a folder at the root. */
  parent_id: string | null;
  is_space: boolean;
  icon: string | null;
  color: string | null;
  /** The folders inside this one, in the app's order. */
  children: FolderNode[];
  /** The notes in this folder, in the app's order. Null without `--notes`. */
  notes: NoteSummary[] | null;
}

/** `nocal folders tree --json` output. Public contract: add fields only. */
export interface FolderTreeOutput {
  /** The folders at the root, each with its children. */
  items: FolderNode[];
  /** Always null: the API sends the whole tree at once. */
  next: null;
  /** The notes in no folder. Null without `--notes`. */
  unfiled_notes: NoteSummary[] | null;
}

/** A folder node as `GET /folders/` sends it in the nested tree. */
interface ApiTreeNode {
  id: string;
  name: string;
  parent_id?: string | null;
  is_space?: boolean;
  icon?: string | null;
  color?: string | null;
  children?: ApiTreeNode[];
  notes?: ApiNoteItem[];
  space_note?: ApiNoteItem | null;
}

/** The whole folder tree, as the API sends it. */
export interface ApiTree {
  roots: ApiTreeNode[];
  /** Only with `includeNotes`. */
  unfiled: ApiNoteItem[] | null;
}

/**
 * Read the nested folder tree. With `includeNotes`, each folder has its
 * notes and the result has the unfiled notes, all in one request.
 *
 * The schema types `GET /folders/` as a page, but without `flat=true` the
 * API sends the tree: a bare array of root folders, or with
 * `include_notes=true` an object with `tree` and `unfiled_notes`.
 */
export async function readFolderTree(api: RequestClient, includeNotes: boolean): Promise<ApiTree> {
  const body: unknown = await request(api, "get", "/folders/", {
    query: includeNotes ? { include_notes: true } : {},
  });
  if (Array.isArray(body)) return { roots: body as ApiTreeNode[], unfiled: null };
  const record = body as { tree?: unknown; unfiled_notes?: unknown } | null;
  if (typeof record === "object" && record !== null && Array.isArray(record.tree)) {
    return {
      roots: record.tree as ApiTreeNode[],
      unfiled: Array.isArray(record.unfiled_notes) ? (record.unfiled_notes as ApiNoteItem[]) : null,
    };
  }
  throw apiError("The API sent a folder list the CLI cannot read as a tree. It may be older or newer than this CLI.");
}

/** Every note in the tree: unfiled notes, each folder's notes and each space's own note. */
export function* notesInTree(tree: ApiTree): Generator<ApiNoteItem> {
  yield* tree.unfiled ?? [];
  const walk = function* (nodes: ApiTreeNode[]): Generator<ApiNoteItem> {
    for (const node of nodes) {
      if (node.space_note) yield node.space_note;
      yield* node.notes ?? [];
      yield* walk(node.children ?? []);
    }
  };
  yield* walk(tree.roots);
}

function toFolderNode(node: ApiTreeNode, withNotes: boolean): FolderNode {
  return {
    id: node.id,
    name: node.name,
    parent_id: node.parent_id ?? null,
    is_space: node.is_space ?? false,
    icon: node.icon ?? null,
    color: node.color ?? null,
    children: (node.children ?? []).map((child) => toFolderNode(child, withNotes)),
    notes: withNotes ? (node.notes ?? []).map(toNoteSummary) : null,
  };
}

function treeText(tree: FolderTreeOutput): string {
  const lines: string[] = [];
  const noteLine = (note: NoteSummary, depth: number) =>
    lines.push(`${"  ".repeat(depth)}${stripControl(note.title) || "(untitled)"}  ${stripControl(`${note.id}`)}`);
  const walk = (nodes: FolderNode[], depth: number) => {
    for (const node of nodes) {
      const kind = node.is_space ? " (space)" : "";
      lines.push(`${"  ".repeat(depth)}${stripControl(node.name) || "(unnamed)"}/${kind}  ${stripControl(`${node.id}`)}`);
      walk(node.children, depth + 1);
      for (const note of node.notes ?? []) noteLine(note, depth + 1);
    }
  };
  walk(tree.items, 0);
  if (tree.unfiled_notes && tree.unfiled_notes.length > 0) {
    lines.push("(no folder)/");
    for (const note of tree.unfiled_notes) noteLine(note, 1);
  }
  return lines.length > 0 ? lines.join("\n") : "No folders.";
}

export const foldersCommand: CommandModule = (program, ctx) => {
  const folders = program.command("folders").description("Folders and the note tree");

  folders
    .command("tree")
    .description("Show your folders as an indented tree")
    .option("--notes", "Also show the notes in each folder, and the notes in no folder")
    .addHelpText(
      "after",
      `
On a terminal this prints one folder per line, indented under its parent,
with its id. A space is marked "(space)". With --notes, each folder's notes
follow its subfolders, and notes in no folder come last under "(no folder)/".

Output: {"items":[folder],"next":null,"unfiled_notes":[note] or null}. Each
folder has "children" (folders) and "notes" (null without --notes).

API: GET /folders/ (folders_list)
Needs scope: folders:read`,
    )
    .action(async (options: { notes?: boolean }) => {
      const withNotes = options.notes === true;
      const tree = await readFolderTree(ctx.api(), withNotes);
      const result: FolderTreeOutput = {
        items: tree.roots.map((node) => toFolderNode(node, withNotes)),
        next: null,
        unfiled_notes: withNotes ? (tree.unfiled ?? []).map(toNoteSummary) : null,
      };
      ctx.output().result(result, treeText);
    });
};
