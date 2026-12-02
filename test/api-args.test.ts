import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { main } from "../src/cli.js";
import { parseApiArgs, parseHeaders } from "../src/commands/api.js";
import { CliError } from "../src/errors.js";
import { API, fakeRuntime, jsonResponse, mockFetch } from "./helpers.js";

describe("parseApiArgs", () => {
  it("uppercases the method", () => {
    expect(parseApiArgs("get", "/me/", {})).toEqual({ method: "GET", path: "/me/" });
  });

  it("rejects an unknown method as a usage error", () => {
    expect(() => parseApiArgs("FETCH", "/me/", {})).toThrow(CliError);
    expect(() => parseApiArgs("FETCH", "/me/", {})).toThrow(expect.objectContaining({ exitCode: 2 }));
  });

  it("puts GET fields in the query string", () => {
    expect(parseApiArgs("GET", "/notes/search/", { field: ["q=standup", "per_page=5"] })).toEqual({
      method: "GET",
      path: "/notes/search/",
      query: [
        ["q", "standup"],
        ["per_page", "5"],
      ],
    });
  });

  it("repeats array keys in the query string", () => {
    expect(parseApiArgs("GET", "/x/", { field: ["id[]=1", "id[]=2"] }).query).toEqual([
      ["id", "1"],
      ["id", "2"],
    ]);
  });

  it("builds a typed JSON body for POST", () => {
    expect(
      parseApiArgs("POST", "/notes/", {
        field: ["pinned=true", "count=3", "parent=null", "title=Plan", "big=12345678901234567890"],
        rawField: ["code=007"],
      }).json,
    ).toEqual({ pinned: true, count: 3, parent: null, title: "Plan", big: "12345678901234567890", code: "007" });
  });

  it("builds arrays from key[] fields", () => {
    expect(parseApiArgs("PATCH", "/x/", { field: ["ids[]=1", "ids[]=2"] }).json).toEqual({ ids: [1, 2] });
  });

  it("keeps everything after the first = in the value", () => {
    expect(parseApiArgs("POST", "/x/", { rawField: ["q=a=b"] }).json).toEqual({ q: "a=b" });
  });

  it("rejects a field with no key or no =", () => {
    expect(() => parseApiArgs("POST", "/x/", { field: ["=v"] })).toThrow(/key=value/);
    expect(() => parseApiArgs("POST", "/x/", { field: ["novalue"] })).toThrow(/key=value/);
  });

  it("rejects a duplicate key", () => {
    expect(() => parseApiArgs("POST", "/x/", { field: ["a=1", "a=2"] })).toThrow(/more than once/);
  });

  it("with --input, sends fields as the query string", () => {
    expect(parseApiArgs("POST", "/notes/", { input: "-", field: ["dry_run=true"] })).toEqual({
      method: "POST",
      path: "/notes/",
      input: "-",
      query: [["dry_run", "true"]],
    });
  });

  it("rejects --input with GET", () => {
    expect(() => parseApiArgs("GET", "/me/", { input: "body.json" })).toThrow(/GET/);
  });
});

describe("parseHeaders", () => {
  it("parses Name:value and trims", () => {
    expect(parseHeaders(["Accept: text/plain", "X-Trace:abc:def"])).toEqual([
      ["Accept", "text/plain"],
      ["X-Trace", "abc:def"],
    ]);
  });

  it("refuses Authorization and Host in any case, and a bad name", () => {
    expect(() => parseHeaders(["authorization: Bearer x"])).toThrow(/cannot set/);
    expect(() => parseHeaders(["HOST: evil"])).toThrow(/cannot set/);
    expect(() => parseHeaders(["no colon"])).toThrow(/Name:value/);
    expect(() => parseHeaders([": v"])).toThrow(/Name:value/);
  });
});

describe("nocal api flags", () => {
  const PAGE = (page: number, next: string | null) => ({ count: 3, next, previous: null, results: [{ id: page }] });

  it("--paginate follows next and prints one JSON line per page", async () => {
    const fetch = mockFetch((url) => {
      const page = Number(url.searchParams.get("page") ?? "1");
      // The next link names another host: only its query is used.
      const next = page < 3 ? `http://internal:8000/notes/?page=${page + 1}&per_page=1` : null;
      expect(url.origin).toBe(API);
      expect(url.pathname).toBe("/notes/");
      return jsonResponse(200, PAGE(page, next));
    });
    const { runtime, stdout } = fakeRuntime({ env: { NOCAL_TOKEN: "t" }, tty: true, fetch: fetch as unknown as typeof globalThis.fetch });
    expect(await main(["api", "GET", "/notes/", "--paginate", "-F", "per_page=1"], runtime)).toBe(0);
    const lines = stdout.text.trim().split("\n");
    expect(lines.map((l) => JSON.parse(l).results[0].id)).toEqual([1, 2, 3]);
    expect(fetch.mock.calls[1]![0].toString()).toBe(`${API}/notes/?page=2&per_page=1`);
  });

  it("--paginate stops when the API repeats a page, and works only with GET", async () => {
    const fetch = mockFetch(() => jsonResponse(200, PAGE(1, `${API}/x/?page=2`)));
    const { runtime, stderr } = fakeRuntime({ env: { NOCAL_TOKEN: "t" }, fetch: fetch as unknown as typeof globalThis.fetch });
    expect(await main(["api", "GET", "/x/", "--paginate"], runtime)).toBe(4);
    expect(stderr.text).toContain("same next page twice");
    expect(fetch).toHaveBeenCalledTimes(2);
    const other = fakeRuntime({ env: { NOCAL_TOKEN: "t" } });
    expect(await main(["api", "POST", "/x/", "--paginate"], other.runtime)).toBe(2);
  });

  it("-i prints the status and headers to stderr; -H sends a header", async () => {
    const fetch = mockFetch((_url, init) => {
      expect((init.headers as Record<string, string>)["Accept-Language"]).toBe("de");
      return new Response("{}", { status: 200, statusText: "OK", headers: { "content-type": "application/json", "x-request-id": "r1" } });
    });
    const { runtime, stdout, stderr } = fakeRuntime({ env: { NOCAL_TOKEN: "t" }, fetch: fetch as unknown as typeof globalThis.fetch });
    expect(await main(["api", "GET", "/me/", "-i", "-H", "Accept-Language: de"], runtime)).toBe(0);
    expect(stderr.text).toBe("HTTP 200 OK\ncontent-type: application/json\nx-request-id: r1\n\n");
    expect(JSON.parse(stdout.text)).toEqual({});
  });

  it("-H replaces a default header but never Authorization", async () => {
    const fetch = mockFetch((_url, init) => {
      const headers = init.headers as Record<string, string>;
      expect(headers.accept).toBe("text/csv");
      expect(headers.Accept).toBeUndefined();
      expect(headers.Authorization).toBe("Bearer t");
      return jsonResponse(200, {});
    });
    const { runtime } = fakeRuntime({ env: { NOCAL_TOKEN: "t" }, fetch: fetch as unknown as typeof globalThis.fetch });
    expect(await main(["api", "GET", "/me/", "-H", "accept: text/csv"], runtime)).toBe(0);
    const refused = fakeRuntime({ env: { NOCAL_TOKEN: "t" } });
    expect(await main(["api", "GET", "/me/", "-H", "Authorization: Bearer x"], refused.runtime)).toBe(2);
  });

  it("--output writes the body to a file and prints {path, bytes}", async () => {
    const dir = await mkdtemp(join(tmpdir(), "nocal-cli-api-"));
    try {
      const bytes = new Uint8Array([80, 75, 3, 4, 0, 255]);
      const fetch = mockFetch(() => new Response(bytes, { status: 200, headers: { "content-type": "application/zip" } }));
      const { runtime, stdout } = fakeRuntime({ env: { NOCAL_TOKEN: "t" }, fetch: fetch as unknown as typeof globalThis.fetch });
      const path = join(dir, "notes.zip");
      expect(await main(["api", "GET", "/notes/export/", "--output", path], runtime)).toBe(0);
      expect(JSON.parse(stdout.text)).toEqual({ path, bytes: 6 });
      expect(new Uint8Array(await readFile(path))).toEqual(bytes);
    } finally {
      await rm(dir, { recursive: true, force: true });
    }
  });

  it("--output does not write an error body to the file", async () => {
    const fetch = mockFetch(() => jsonResponse(404, { detail: "Not found." }));
    const { runtime, stdout } = fakeRuntime({ env: { NOCAL_TOKEN: "t" }, fetch: fetch as unknown as typeof globalThis.fetch });
    expect(await main(["api", "GET", "/x/", "--output", "/nonexistent/dir/out.zip"], runtime)).toBe(4);
    expect(JSON.parse(stdout.text)).toEqual({ detail: "Not found." });
  });
});
