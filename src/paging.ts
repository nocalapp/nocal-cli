import type { Command } from "commander";
import { apiError, usageError } from "./errors.js";

/**
 * Lists print `{"items":[...],"next":<cursor or null>}`. The cursor is an
 * opaque string: pass it back with `--cursor` to get the next page. Scripts
 * must not build or read one.
 *
 * Today a cursor is base64url JSON `{"v":1,"page":N,"per_page":M|null}`.
 * The `v` field lets a later CLI change the format and still read old
 * cursors, or refuse them clearly.
 */
export interface ListOutput<T> {
  items: T[];
  next: string | null;
}

/** The largest page the API's default pagination returns. */
export const MAX_LIMIT = 100;

export interface PageOptions {
  limit?: string;
  cursor?: string;
}

/** The API's page query. */
export interface PageQuery {
  per_page?: number;
  page?: number;
}

interface CursorV1 {
  v: 1;
  page: number;
  /** The page size the list was read with, or null for the API's default. */
  per_page: number | null;
}

/** Read a `--limit` value: a whole number from 1 to `max`, else a usage error. */
export function parseLimit(value: string, max: number): number {
  const limit = Number(value);
  if (!/^\d+$/.test(value) || limit < 1 || limit > max) {
    throw usageError(`--limit must be a whole number from 1 to ${max}.`);
  }
  return limit;
}

/**
 * Add `--limit` and `--cursor` to a list command. `noun` is plural, such as
 * "Notes". `max` is the API's page size cap when it is below `MAX_LIMIT`.
 */
export function addPageOptions(command: Command, noun: string, max = MAX_LIMIT): Command {
  const fallback = max === MAX_LIMIT ? `the API's page size, ${MAX_LIMIT}` : "the API's page size";
  return command
    .option("--limit <n>", `${noun} per page, 1 to ${max} (default: ${fallback})`)
    .option("--cursor <cursor>", "Get the page after this one: the `next` value from the last page");
}

export function encodeCursor(page: number, perPage: number | null): string {
  const cursor: CursorV1 = { v: 1, page, per_page: perPage };
  return Buffer.from(JSON.stringify(cursor)).toString("base64url");
}

/** Read a page cursor. Its page size must fit the list's cap (`max`). */
function decodeCursor(token: string, max = MAX_LIMIT): CursorV1 {
  const bad = () => usageError("--cursor must be the `next` value from an earlier page of the same list.");
  if (!/^[A-Za-z0-9_-]+$/.test(token)) throw bad();
  let value: unknown;
  try {
    value = JSON.parse(Buffer.from(token, "base64url").toString("utf8"));
  } catch {
    throw bad();
  }
  const c = value as Partial<CursorV1> | null;
  const isPage = (n: unknown) => typeof n === "number" && Number.isInteger(n) && n >= 1;
  if (
    typeof c !== "object" ||
    c === null ||
    c.v !== 1 ||
    !isPage(c.page) ||
    !(c.per_page === null || (isPage(c.per_page) && (c.per_page as number) <= max))
  ) {
    throw bad();
  }
  return c as CursorV1;
}

/**
 * Map `--limit` and `--cursor` to the API's `per_page` and `page`. A cursor
 * keeps the page size it was made with. A different `--limit` with a cursor
 * is a usage error, because the pages would not line up.
 */
export function pageQuery(options: PageOptions, max = MAX_LIMIT): PageQuery {
  const query: PageQuery = {};
  if (options.limit !== undefined) query.per_page = parseLimit(options.limit, max);
  if (options.cursor !== undefined) {
    const cursor = decodeCursor(options.cursor, max);
    if (query.per_page !== undefined && query.per_page !== cursor.per_page) {
      throw usageError("--limit must match the page size of the list the cursor came from. Leave out --limit to keep it.");
    }
    if (cursor.per_page !== null) query.per_page = cursor.per_page;
    query.page = cursor.page;
  }
  return query;
}

/**
 * Turn the API's `next` link (a URL with `?page=N`) into a cursor, or null
 * when there is no next page. A `next` link this CLI cannot read is an API
 * error: returning null would end the list early without saying so.
 */
export function nextCursor(next: string | null | undefined, query: PageQuery): string | null {
  if (next === null || next === undefined || next === "") return null;
  let page: string | null = null;
  try {
    page = new URL(next).searchParams.get("page");
  } catch {
    page = null;
  }
  if (page === null || !/^\d+$/.test(page) || Number(page) < 1) {
    throw apiError(`The API sent a next-page link the CLI cannot read: ${JSON.stringify(next)}.`);
  }
  return encodeCursor(Number(page), query.per_page ?? null);
}

/** Build `{items, next}` from a page of API results. */
export function toListOutput<A, T>(
  body: { results: A[]; next?: string | null },
  map: (item: A) => T,
  query: PageQuery,
): ListOutput<T> {
  return { items: body.results.map((item) => map(item)), next: nextCursor(body.next, query) };
}

/**
 * The text a list prints on a terminal: one line per item, then a "More:"
 * line when there is a next page, or `empty` when there are no items.
 */
export function listText<T>(list: ListOutput<T>, empty: string, line: (item: T) => string): string {
  if (list.items.length === 0) return empty;
  const lines = list.items.map(line);
  if (list.next) lines.push(moreLine(list.next));
  return lines.join("\n");
}

/** The "More: --cursor <next>" line for a list with a next page. */
export function moreLine(next: string): string {
  return `More: --cursor ${next}`;
}

/**
 * A DRF page as `{items, next, count}`, with the items as the API sent them.
 * Generated commands print this for every `page`/`per_page` list.
 */
export interface PageListOutput<T> extends ListOutput<T> {
  /** The total the API reports, or null when it sends none. */
  count: number | null;
}

/** Build `{items, next, count}` from a DRF page, without mapping the items. */
export function toPageListOutput<T>(
  body: { results: T[]; next?: string | null; count?: number | null },
  query: PageQuery,
): PageListOutput<T> {
  return { items: body.results, next: nextCursor(body.next, query), count: typeof body.count === "number" ? body.count : null };
}

/**
 * Lists that page with `before=<last id>` and `limit` (for example agent
 * runs) use their own cursor: base64url JSON `{"v":1,"before":"<id>","limit":N|null}`.
 * A page cursor and a before cursor are not interchangeable.
 */
interface BeforeCursorV1 {
  v: 1;
  before: string;
  limit: number | null;
}

/** The API query of a before-style list. */
export interface BeforeQuery {
  limit?: number;
  before?: string;
}

export function encodeBeforeCursor(before: string, limit: number | null): string {
  const cursor: BeforeCursorV1 = { v: 1, before, limit };
  return Buffer.from(JSON.stringify(cursor)).toString("base64url");
}

/** Map `--limit` and `--cursor` to `limit` and `before`. Same rules as `pageQuery`. */
export function beforeQuery(options: PageOptions, max = MAX_LIMIT): BeforeQuery {
  const query: BeforeQuery = {};
  if (options.limit !== undefined) query.limit = parseLimit(options.limit, max);
  if (options.cursor !== undefined) {
    const bad = () => usageError("--cursor must be the `next` value from an earlier page of the same list.");
    if (!/^[A-Za-z0-9_-]+$/.test(options.cursor)) throw bad();
    let value: unknown;
    try {
      value = JSON.parse(Buffer.from(options.cursor, "base64url").toString("utf8"));
    } catch {
      throw bad();
    }
    const c = value as Partial<BeforeCursorV1> | null;
    const limitOk = c?.limit === null || (typeof c?.limit === "number" && Number.isInteger(c.limit) && c.limit >= 1 && c.limit <= max);
    if (typeof c !== "object" || c === null || c.v !== 1 || typeof c.before !== "string" || !c.before || !limitOk) throw bad();
    if (query.limit !== undefined && query.limit !== c.limit) {
      throw usageError("--limit must match the page size of the list the cursor came from. Leave out --limit to keep it.");
    }
    if (c.limit !== null && c.limit !== undefined) query.limit = c.limit;
    query.before = c.before;
  }
  return query;
}

/**
 * `{items, next}` from a before-style page. `next` wraps the last item's
 * `id` when the API says `has_more`. An item without an id is an API error.
 */
export function toBeforeListOutput<T>(items: T[], hasMore: boolean, query: BeforeQuery): ListOutput<T> {
  if (!hasMore || items.length === 0) return { items, next: null };
  const last = items[items.length - 1] as { id?: unknown } | undefined;
  if (typeof last?.id !== "string" && typeof last?.id !== "number") {
    throw apiError("The API said there are more items, but the last item has no id to page from.");
  }
  return { items, next: encodeBeforeCursor(String(last.id), query.limit ?? null) };
}
