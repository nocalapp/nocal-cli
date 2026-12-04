import { describe, expect, it } from "vitest";
import { main } from "../src/cli.js";
import { fakeRuntime, jsonResponse, mockFetch, type FetchHandler } from "./helpers.js";

const NOTE = {
  id: "n".repeat(32),
  user: 1,
  type: "ADHOC",
  title: "Plan",
  content_length: 1,
  content_raw_length: 1,
  creation_date: "2026-12-01T09:00:00Z",
  last_modified_date: "2026-12-01T09:00:00.000001Z",
  associated_date: null,
  associated_week: null,
  associated_event: null,
  folder_id: "f2",
  folder_breadcrumbs: [],
  ordinal: null,
  is_pinned: false,
  source: "web",
  source_client: null,
  ai_sources: [],
};
const LOOSE = { ...NOTE, id: "u".repeat(32), title: "Loose\u001b[31m", folder_id: null };

const node = (id: string, name: string, parent: string | null, children: unknown[] = [], extra: Record<string, unknown> = {}) => ({
  id,
  user: "1",
  parent_id: parent,
  name,
  sort_key: "a",
  created: "2026-12-01T09:00:00Z",
  updated: "2026-12-01T09:00:00Z",
  is_space: false,
  icon: null,
  color: null,
  template_id: null,
  template_state: null,
  space_note: null,
  children,
  ...extra,
});

function run(argv: string[], handler: FetchHandler, tty = false) {
  const fetch = mockFetch(handler);
  const env = fakeRuntime({ env: { NOCAL_TOKEN: "t" }, fetch: fetch as unknown as typeof globalThis.fetch, tty });
  return { ...env, fetch, code: main(argv, env.runtime) };
}

describe("nocal folders tree", () => {
  it("prints the nested folders with null notes when --notes is not given", async () => {
    const r = run(["folders", "tree"], (url) => {
      expect(url.pathname).toBe("/folders/");
      expect(url.searchParams.has("include_notes")).toBe(false);
      return jsonResponse(200, [node("f1", "Work", null, [node("f2", "Projects", "f1")])]);
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({
      items: [
        {
          id: "f1",
          name: "Work",
          parent_id: null,
          is_space: false,
          icon: null,
          color: null,
          notes: null,
          children: [{ id: "f2", name: "Projects", parent_id: "f1", is_space: false, icon: null, color: null, notes: null, children: [] }],
        },
      ],
      next: null,
      unfiled_notes: null,
    });
  });

  it("with --notes, adds each folder's notes and the unfiled notes", async () => {
    const r = run(["folders", "tree", "--notes"], (url) => {
      expect(url.searchParams.get("include_notes")).toBe("true");
      return jsonResponse(200, {
        tree: [node("f1", "Work", null, [node("f2", "Projects", "f1", [], { notes: [NOTE] })], { notes: [] })],
        unfiled_notes: [LOOSE],
        workspace_revision: 7,
      });
    });
    expect(await r.code).toBe(0);
    const out = JSON.parse(r.stdout.text);
    expect(out.items[0].notes).toEqual([]);
    expect(out.items[0].children[0].notes[0]).toMatchObject({ id: NOTE.id, title: "Plan", folder_id: "f2" });
    expect(out.unfiled_notes[0]).toMatchObject({ id: LOOSE.id, folder_id: null });
  });

  it("strips control characters from folder and note ids in the tree text", async () => {
    const r = run(
      ["folders", "tree", "--notes"],
      () =>
        jsonResponse(200, {
          tree: [node("f\u001b[2J1", "Work", null, [], { notes: [{ ...NOTE, id: "n\u0007x" }] })],
          unfiled_notes: [],
        }),
      true,
    );
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toBe("Work/  f[2J1\n  Plan  nx\n");
  });

  it("prints an indented tree on a terminal, and strips control characters", async () => {
    const r = run(
      ["folders", "tree", "--notes"],
      () =>
        jsonResponse(200, {
          tree: [node("f1", "Work", null, [node("f2", "Projects", "f1", [], { notes: [NOTE] })], { notes: [], is_space: true })],
          unfiled_notes: [LOOSE],
        }),
      true,
    );
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toBe(
      ["Work/ (space)  f1", "  Projects/  f2", `    Plan  ${NOTE.id}`, "(no folder)/", `  Loose[31m  ${LOOSE.id}`, ""].join("\n"),
    );
  });

  it("says so when there are no folders", async () => {
    const r = run(["folders", "tree"], () => jsonResponse(200, []), true);
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toBe("No folders.\n");
  });

  it("exits 4 when the API sends something that is not a tree", async () => {
    const r = run(["folders", "tree"], () => jsonResponse(200, { results: [] }));
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error.code).toBe("api_error");
  });

  it("maps a missing scope to insufficient_scope", async () => {
    const r = run(["folders", "tree"], () => jsonResponse(403, { detail: "Missing required scope: folders:read" }));
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error.code).toBe("insufficient_scope");
  });
});

describe("renamed flags (manifest `flags`)", () => {
  it("notes import --folder sends folder_id and --folder-name sends folder", async () => {
    const { mkdtempSync, writeFileSync } = await import("node:fs");
    const { join } = await import("node:path");
    const { tmpdir } = await import("node:os");
    const file = join(mkdtempSync(join(tmpdir(), "nocal-import-")), "notes.enex");
    writeFileSync(file, "<en-export/>");
    const r = run(["notes", "import", "--file", file, "--format", "enex", "--folder", "f1", "--folder-name", "Old"], async (_url, init) => {
      const form = init.body as FormData;
      expect(form.get("folder_id")).toBe("f1");
      expect(form.get("folder")).toBe("Old");
      expect(form.get("format")).toBe("enex");
      return jsonResponse(200, { format: "enex", imported: 1, updated: 0, skipped: 0, failed: [] });
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toMatchObject({ imported: 1 });
  });

  it("notes clean --keep sends ignore_note_ids", async () => {
    const r = run(["notes", "clean", "--dry-run", "--keep", "k1", "--keep", "k2"], (_url, init) => {
      expect(JSON.parse(String(init.body))).toEqual({ dry_run: true, ignore_note_ids: ["k1", "k2"] });
      return jsonResponse(200, { note_ids: [] });
    });
    expect(await r.code).toBe(0);
  });
});
