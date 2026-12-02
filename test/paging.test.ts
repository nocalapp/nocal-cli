import { describe, expect, it } from "vitest";
import { encodeCursor, listText, nextCursor, pageQuery, toListOutput } from "../src/paging.js";

describe("cursors", () => {
  it("is base64url JSON with a version", () => {
    const token = encodeCursor(3, 20);
    expect(JSON.parse(Buffer.from(token, "base64url").toString())).toEqual({ v: 1, page: 3, per_page: 20 });
    expect(pageQuery({ cursor: token })).toEqual({ page: 3, per_page: 20 });
    expect(pageQuery({ cursor: encodeCursor(2, null) })).toEqual({ page: 2 });
  });

  it.each([
    "2",
    "not a cursor",
    Buffer.from("{}").toString("base64url"),
    Buffer.from('{"v":1,"page":0,"per_page":null}').toString("base64url"),
    Buffer.from('{"v":1,"page":2,"per_page":500}').toString("base64url"),
    Buffer.from('{"v":9,"page":2,"per_page":null}').toString("base64url"),
  ])("refuses the cursor %j (usage error)", (cursor) => {
    expect(() => pageQuery({ cursor })).toThrow(expect.objectContaining({ code: "usage", exitCode: 2 }));
  });

  it("refuses a cursor whose page size is over the list's cap", () => {
    expect(pageQuery({ cursor: encodeCursor(2, 50) }, 50)).toEqual({ page: 2, per_page: 50 });
    expect(() => pageQuery({ cursor: encodeCursor(2, 80) }, 50)).toThrow(expect.objectContaining({ code: "usage" }));
  });

  it("refuses a --limit that differs from the cursor's page size", () => {
    expect(pageQuery({ cursor: encodeCursor(2, 10), limit: "10" })).toEqual({ page: 2, per_page: 10 });
    expect(() => pageQuery({ cursor: encodeCursor(2, 10), limit: "20" })).toThrow(/--limit must match/);
    expect(() => pageQuery({ cursor: encodeCursor(2, null), limit: "20" })).toThrow(/--limit must match/);
  });

  it("turns the API's next link into a cursor, keeping the page size", () => {
    expect(nextCursor(null, {})).toBeNull();
    expect(nextCursor("https://api.nocal.app/notes/?page=4&per_page=2", { per_page: 2 })).toBe(encodeCursor(4, 2));
  });

  it.each(["https://api.nocal.app/notes/?cursor=abc", "https://api.nocal.app/notes/?page=x", "not a url"])(
    "throws an API error for a next link it cannot read: %j",
    (next) => {
      expect(() => nextCursor(next, {})).toThrow(expect.objectContaining({ code: "api_error", exitCode: 4 }));
    },
  );
});

describe("list helpers", () => {
  it("builds {items, next} and the text lines", () => {
    const list = toListOutput({ results: [1, 2], next: "https://x.test/?page=2" }, (n: number) => n * 10, {});
    expect(list).toEqual({ items: [10, 20], next: encodeCursor(2, null) });
    expect(listText(list, "None.", String)).toBe(`10\n20\nMore: --cursor ${list.next}`);
    expect(listText({ items: [], next: null }, "None.", String)).toBe("None.");
  });
});
