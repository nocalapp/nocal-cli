import { Option } from "commander";
import { buildBody, parseField } from "../body.js";
import { writeDownload } from "../download.js";
import { apiError, SilentExit, stripControl, usageError } from "../errors.js";
import { readTextInput } from "../input.js";
import { assertNotApproveRoute } from "../guard.js";
import { collect } from "../options.js";
import { HTTP_METHODS, resolveApiUrl, type ApiRequest, type ApiResponse, type HttpMethod } from "../http.js";
import type { Output } from "../output.js";
import type { CommandModule } from "./types.js";

export interface ApiCommandOptions {
  field?: string[];
  rawField?: string[];
  input?: string;
  header?: string[];
  paginate?: boolean;
  include?: boolean;
  output?: string;
}

/** Headers `-H` may not set: the login sets Authorization, and Host picks the server. */
const REFUSED_HEADERS = new Set(["authorization", "host"]);

/** Parse `-H "Name: value"` values. Refuses Authorization and Host. */
export function parseHeaders(raw: string[] = []): Array<[string, string]> {
  return raw.map((item) => {
    const colon = item.indexOf(":");
    const name = colon > 0 ? item.slice(0, colon).trim() : "";
    if (!/^[!#$%&'*+.^_`|~0-9A-Za-z-]+$/.test(name)) throw usageError(`Header "${item}" must look like Name:value.`);
    if (REFUSED_HEADERS.has(name.toLowerCase())) {
      throw usageError(`-H cannot set ${name}. The CLI sets it from your login and API URL.`);
    }
    const value = item.slice(colon + 1).trim();
    if (/[\r\n\0]/.test(value)) throw usageError(`Header "${name}" has a line break in its value.`);
    return [name, value];
  });
}

/** The `next` URL of a page body, or undefined when there is none. */
export function nextPageUrl(data: unknown): URL | undefined {
  const next = (data as { next?: unknown } | null)?.next;
  if (typeof next !== "string" || !next) return undefined;
  try {
    const url = new URL(next);
    return url.protocol === "https:" || url.protocol === "http:" ? url : undefined;
  } catch {
    return undefined;
  }
}

/** Where the request body comes from once arguments are parsed. */
export type ParsedApiRequest = Omit<ApiRequest, "rawBody"> & { input?: string };

/**
 * Turn `nocal api` arguments into a request.
 *
 * - `--field k=v` converts `true`, `false`, `null` and integers to JSON types.
 *   `--raw-field k=v` always sends a string.
 * - A key ending in `[]` builds an array: `-F ids[]=1 -F ids[]=2`.
 * - For GET, fields become query parameters. For other methods they become
 *   a JSON body, unless `--input` gives the body; then fields go to the query.
 */
export function parseApiArgs(methodArg: string, path: string, options: ApiCommandOptions): ParsedApiRequest {
  const method = methodArg.toUpperCase() as HttpMethod;
  if (!HTTP_METHODS.includes(method)) {
    throw usageError(`Unknown HTTP method "${methodArg}". Use one of: ${HTTP_METHODS.join(", ")}.`);
  }
  if (!path) throw usageError("Pass an API path, for example: nocal api GET /me/");

  const fields: Array<[string, unknown]> = [
    ...(options.field ?? []).map((f) => parseField(f, true)),
    ...(options.rawField ?? []).map((f) => parseField(f, false)),
  ];

  const fieldsToQuery = method === "GET" || options.input !== undefined;
  const request: ParsedApiRequest = { method, path };
  if (options.input !== undefined) {
    if (method === "GET") throw usageError("--input sends a request body, which GET does not take.");
    request.input = options.input;
  }
  if (fields.length === 0) return request;

  if (fieldsToQuery) {
    request.query = fields.map(([key, value]) => [stripArraySuffix(key), value === null ? "" : String(value)]);
  } else {
    request.json = buildBody(fields);
  }
  return request;
}

function stripArraySuffix(key: string): string {
  return key.endsWith("[]") ? key.slice(0, -2) : key;
}

export const apiCommand: CommandModule = (program, ctx) => {
  program
    .command("api")
    .description("Send a raw request to the nocal REST API and print the response body")
    .argument("<method>", `HTTP method: ${HTTP_METHODS.join(", ")}`)
    .argument("<path>", "API path, for example /me/ or /notes/search/")
    .addOption(new Option("-F, --field <key=value>", "Add a typed field (true, false, null and integers become JSON)").argParser(collect))
    .addOption(new Option("-f, --raw-field <key=value>", "Add a string field").argParser(collect))
    .option("--input <file>", 'Read the request body from a file, or "-" for stdin')
    .addOption(new Option("-H, --header <name:value>", "Add a request header. Repeat for more. Not Authorization or Host").argParser(collect))
    .option("--paginate", "GET only: follow each page's next link and print every page body, one JSON line each")
    .option("-i, --include", "Print the HTTP status and response headers to stderr")
    .option("--output <file>", 'Write the response body to a file (for a zip or other file), or "-" for stdout')
    .addHelpText(
      "after",
      `
Fields go to the query string for GET, and to a JSON body otherwise.
With --input, the file is the body and fields go to the query string.
The response body goes to stdout. A non-2xx status exits with code 3 (401) or 4.
The CLI never approves agent proposals: approve routes and /mcp exit 2.

--paginate follows the "next" URL in each page body (DRF pages) and prints
each body on its own line (NDJSON), like gh api --paginate.
--output writes a successful body to the file and prints {"path","bytes"}.
An error body still goes to stdout.

Examples:
  nocal api GET /me/
  nocal api GET /notes/search/ -F q=standup -F per_page=5
  nocal api POST /notes/ -f title="Plan" -f content="# Plan"
  echo '{"title":"Plan"}' | nocal api POST /notes/ --input -
  nocal api GET /notes/ --paginate -F per_page=100
  nocal api GET /notes/export/ --output notes.zip
  nocal api GET /me/ -i -H "Accept-Language: de"`,
    )
    .action(async (method: string, path: string, options: ApiCommandOptions) => {
      const parsed = parseApiArgs(method, path, options);
      const { input, ...request } = parsed;
      const headers = parseHeaders(options.header);
      if (options.paginate && parsed.method !== "GET") throw usageError("--paginate works only with GET.");
      if (options.paginate && options.output !== undefined) throw usageError("--paginate and --output cannot be used together.");
      // The API client checks this too. Check now so a refused request does
      // not wait on stdin first.
      const firstUrl = resolveApiUrl(ctx.endpoints().apiUrl, request.path, request.query);
      assertNotApproveRoute(firstUrl);
      const finalRequest: ApiRequest =
        input !== undefined ? { ...request, rawBody: await readTextInput(input, ctx.runtime.stdin, "--input") } : request;
      if (headers.length > 0) finalRequest.headers = headers;
      if (options.output !== undefined) {
        finalRequest.binary = true;
        finalRequest.stream = true;
        finalRequest.long = true;
      }

      const api = ctx.api();
      const out = ctx.output();
      let next: ApiRequest | undefined = finalRequest;
      const seen = new Set<string>();
      while (next) {
        const response = await api.request(next);
        if (options.include) printHead(ctx.runtime.stderr, response);
        if (!response.ok) {
          printBody(out, response, options.paginate === true);
          const err = await api.errorFor(response);
          out.error(err);
          // The body is already on stdout; exit with the error's code.
          throw new SilentExit(err.exitCode);
        }
        if (options.output !== undefined) {
          await writeDownload(ctx.runtime.stdout, out, options.output, response);
          return;
        }
        printBody(out, response, options.paginate === true);
        next = options.paginate ? nextPageRequest(response, firstUrl, headers, seen) : undefined;
      }
    });
};

/** Print a response body: pretty JSON on a terminal, one line per page with --paginate, else the raw text. */
function printBody(out: Output, response: ApiResponse, paginate: boolean): void {
  if (response.data !== undefined) {
    if (paginate) out.raw(JSON.stringify(response.data));
    else out.json(response.data);
  } else if (response.text) {
    out.raw(response.text);
  }
}

/** `-i`: "HTTP 200 OK", then one "name: value" line per header, then a blank line. */
function printHead(stderr: { write(chunk: string): unknown }, response: ApiResponse): void {
  const lines = [stripControl(`HTTP ${response.status} ${response.statusText ?? ""}`.trim())];
  response.headers?.forEach((value, name) => lines.push(stripControl(`${name}: ${value}`)));
  stderr.write(`${lines.join("\n")}\n\n`);
}

/**
 * The request for the next page: the first request's URL with the query of
 * the body's `next` link. Only the query is taken from `next`, so the token
 * never goes to a host or path the API names in a body.
 */
function nextPageRequest(response: ApiResponse, firstUrl: URL, headers: Array<[string, string]>, seen: Set<string>): ApiRequest | undefined {
  const next = nextPageUrl(response.data);
  if (!next) return undefined;
  const query = [...next.searchParams.entries()];
  const key = new URLSearchParams(query).toString();
  if (seen.has(key)) throw apiError(`The API sent the same next page twice (${stripControl(next.href)}). Stopped.`);
  seen.add(key);
  const request: ApiRequest = { method: "GET", path: `${firstUrl.origin}${firstUrl.pathname}`, query };
  if (headers.length > 0) request.headers = headers;
  return request;
}
