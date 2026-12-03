import type { Session } from "./auth/session.js";
import { DEFAULT_TIMEOUT_SECONDS, LONG_TIMEOUT_SECONDS } from "./config.js";
import {
  CliError,
  ExitCode,
  apiError,
  firstApiError,
  httpStatusError,
  networkError,
  usageError,
  withMessage,
} from "./errors.js";
import { assertNotApproveRoute } from "./guard.js";

export type HttpMethod = "GET" | "POST" | "PUT" | "PATCH" | "DELETE";
export const HTTP_METHODS: readonly HttpMethod[] = ["GET", "POST", "PUT", "PATCH", "DELETE"];

export interface ApiRequest {
  method: HttpMethod;
  /** A path such as `/me/`, or a full URL on the API host (e.g. a `next` page link). */
  path: string;
  query?: Array<[string, string]>;
  /** Sent as JSON. */
  json?: unknown;
  /** Sent as is, with a JSON content type. Wins over `json`. */
  rawBody?: string;
  /** Sent as multipart/form-data (a file upload). Wins over `rawBody` and `json`. */
  form?: FormData;
  /**
   * Read the body as bytes (`ApiResponse.bytes`), for a file download. An
   * error status or a JSON body is still parsed into `data`.
   */
  binary?: boolean;
  /**
   * With `binary`: leave a successful, non-JSON body unread in
   * `ApiResponse.stream`, so the caller can write it to a file as it arrives.
   */
  stream?: boolean;
  /**
   * Do not refresh the login and retry on a 401. For a caller that checks
   * the login another way first (`nocal ask` on an API that takes only the
   * app's login on its start route).
   */
  noRefresh?: boolean;
  /**
   * A file upload or download. The timeout is at least
   * `LONG_TIMEOUT_SECONDS`, since a big archive takes longer than the
   * default 30 seconds.
   */
  long?: boolean;
  /**
   * Extra request headers (`nocal api -H`). They can replace Accept,
   * Content-Type and User-Agent, never Authorization.
   */
  headers?: Array<[string, string]>;
}

export interface ApiResponse {
  url: string;
  status: number;
  ok: boolean;
  contentType: string;
  text: string;
  /** The parsed body if it was JSON, else undefined. */
  data: unknown;
  /** The raw body, only for a `binary` request. */
  bytes?: Uint8Array;
  /** The unread body, only for a `stream` request with a successful, non-JSON answer. */
  stream?: ReadableStream<Uint8Array>;
  /** The HTTP reason phrase, such as "OK". May be empty. */
  statusText?: string;
  /** The response headers. */
  headers?: Headers;
}

export interface ApiClientOptions {
  baseUrl: string;
  session: Session;
  fetch: typeof fetch;
  userAgent: string;
  /** Per-request timeout in milliseconds. Default: 30 seconds. */
  timeoutMs?: number;
  /** Aborts every request of this client, such as the reports of a run that ended. */
  signal?: AbortSignal;
}

/**
 * Build the request URL. Relative paths resolve under the API base URL (and
 * keep any path prefix it has). The result must have the base URL's origin
 * and sit under its path, so the bearer token never goes to another host.
 */
export function resolveApiUrl(baseUrl: string, path: string, query: Array<[string, string]> = []): URL {
  const refuse = () =>
    usageError(`Refusing to send credentials to ${JSON.stringify(path)}. Pass a path, or a URL under ${baseUrl}.`);
  // The URL parser strips leading spaces and control characters, and treats
  // `\` like `/`. Either can turn a "path" into another host. Reject them.
  if (/^[\s\u0000-\u001f\u007f]/.test(path)) throw refuse();
  const pathPart = path.split(/[?#]/, 1)[0] ?? "";
  if (pathPart.includes("\\")) throw refuse();

  const base = new URL(baseUrl.endsWith("/") ? baseUrl : `${baseUrl}/`);
  let url: URL;
  try {
    url = /^[a-z][a-z0-9+.-]*:/i.test(path) ? new URL(path) : new URL(path.replace(/^\/+/, ""), base);
  } catch {
    throw refuse();
  }
  const basePath = base.pathname;
  const underBase = url.pathname.startsWith(basePath) || `${url.pathname}/` === basePath;
  if (url.origin !== base.origin || !underBase || url.username || url.password) throw refuse();

  for (const [key, value] of query) url.searchParams.append(key, value);
  return url;
}

export interface RequestJsonOptions {
  /** Accept any 2xx with an empty body. The result is then undefined. A 204 always may be empty. */
  allowEmpty?: boolean;
}

export class ApiClient {
  constructor(private readonly options: ApiClientOptions) {}

  /**
   * Send a request. On a 401, get a fresh token once and retry once.
   * Returns every HTTP response, including errors; throws only when the API
   * cannot be reached, there are no credentials, or the path is refused
   * (another host, or an approve route: see `src/guard.ts`).
   */
  async request(req: ApiRequest): Promise<ApiResponse> {
    const url = resolveApiUrl(this.options.baseUrl, req.path, req.query);
    assertNotApproveRoute(url);
    const { session } = this.options;
    const token = await session.getAccessToken();
    let response = await this.send(url, req, token);
    if (response.status === 401 && !req.noRefresh) {
      const fresh = await session.refreshAfterUnauthorized(token);
      if (fresh) {
        // Release the first response before sending again.
        await response.body?.cancel().catch(() => undefined);
        response = await this.send(url, req, fresh);
      }
    }
    return readResponse(url, response, req.binary === true, req.stream === true);
  }

  /**
   * Send a request and return the JSON body. Throws a CliError on any
   * non-2xx status, and on a 2xx whose body is not JSON. An empty 204 (or
   * any empty 2xx with `allowEmpty`) returns undefined.
   */
  async requestJson<T>(req: ApiRequest, options: RequestJsonOptions = {}): Promise<T> {
    const response = await this.request(req);
    if (!response.ok) throw await this.errorFor(response);
    if (response.data !== undefined) return response.data as T;
    if (!response.text && (response.status === 204 || options.allowEmpty)) return undefined as T;
    const what = response.text ? `content type ${response.contentType || "(none)"}` : "an empty body";
    throw apiError(`Expected JSON from ${response.url} but got ${what} (HTTP ${response.status}).`, response.status);
  }

  /** The CliError for an error response. Async because it may read the saved login's scopes. */
  async errorFor(response: ApiResponse): Promise<CliError> {
    const detail = errorDetail(response.data);
    const details = response.data;
    if (response.status === 401) {
      const hint =
        this.options.session.source === "env"
          ? "The API rejected NOCAL_TOKEN. It may have expired. Set a new token, or unset it to use your saved login."
          : "The API rejected your login. Run `nocal login`.";
      return httpStatusError(401, detail ? `${hint} (${detail})` : hint, details);
    }
    if (response.status === 403 && detail !== undefined) {
      const forbidden = await this.forbiddenError(detail, details);
      if (forbidden) return forbidden;
    }
    const item = firstApiError(details);
    if (item?.code === "organization_required") {
      return new CliError(organizationRequiredMessage(response.status, detail, item.details), {
        code: "organization_required",
        exitCode: ExitCode.Api,
        status: response.status,
        details,
      });
    }
    return httpStatusError(
      response.status,
      detail ? `HTTP ${response.status}: ${detail}` : `HTTP ${response.status}`,
      details,
    );
  }

  /**
   * A 403 with a known scope detail: `insufficient_scope` or
   * `not_available_to_apps`. Undefined for any other 403.
   */
  private async forbiddenError(detail: string, details: unknown): Promise<CliError | undefined> {
    if (detail === OAUTH_NOT_AVAILABLE) {
      return new CliError(
        "HTTP 403: This endpoint is not open to apps such as the nocal CLI. Use the nocal app for it.",
        { code: "not_available_to_apps", exitCode: ExitCode.Api, status: 403, details },
      );
    }
    // Two shapes: a DRF detail "Missing required scope: a b", or the flat
    // agent body {"error_code":"insufficient_scope","missing_scopes":[...]}.
    const flat = firstApiError(details)?.code === "insufficient_scope" ? scopeList(details) : undefined;
    if (!flat && !detail.startsWith(MISSING_SCOPE_PREFIX)) return undefined;
    const { session } = this.options;
    let fix: string;
    if (session.source === "env") {
      fix = "Use a NOCAL_TOKEN with that scope, or unset NOCAL_TOKEN and run `nocal login`.";
    } else {
      const missing = flat ?? detail.slice(MISSING_SCOPE_PREFIX.length).trim().split(/\s+/).filter(Boolean);
      const granted = await session.grantedScopes?.().catch(() => undefined);
      // The server, not the CLI, decides the scopes a login gets, and it may
      // widen them later. A refresh keeps the original grant. So a saved
      // login that lacks the scope may be older than the wider grant: one
      // new login can fix it. Only a repeat after that means the CLI cannot
      // do this. When the scopes are unknown, or the saved login claims the
      // scope, a new login is the fix.
      const lacking = granted !== undefined && missing.length > 0 && missing.every((s) => !granted.includes(s));
      fix = lacking
        ? `Your saved nocal login does not include ${missing.join(" ")}. Run \`nocal login\` once to pick up newer permissions. If this error comes back after a new login, the nocal CLI cannot do this. Use the nocal app for it.`
        : "Run `nocal login` again to get the current scopes.";
    }
    return new CliError(`HTTP 403: ${detail.replace(/\.+$/, "")}. ${fix}`, {
      code: "insufficient_scope",
      exitCode: ExitCode.Api,
      status: 403,
      details,
    });
  }

  private async send(url: URL, req: ApiRequest, token: string): Promise<Response> {
    const headers: Record<string, string> = {
      Accept: req.binary ? "*/*" : "application/json",
      Authorization: `Bearer ${token}`,
      "User-Agent": this.options.userAgent,
    };
    let body: string | FormData | undefined;
    if (req.form !== undefined) {
      // fetch sets the multipart Content-Type with its boundary.
      body = req.form;
    } else {
      if (req.rawBody !== undefined) body = req.rawBody;
      else if (req.json !== undefined) body = JSON.stringify(req.json);
      if (body !== undefined) headers["Content-Type"] = "application/json";
    }
    for (const [name, value] of req.headers ?? []) {
      if (name.toLowerCase() === "authorization") throw usageError("The Authorization header comes from your login. Do not set it.");
      // Replace a default header of any case, such as accept for Accept.
      for (const key of Object.keys(headers)) if (key.toLowerCase() === name.toLowerCase()) delete headers[key];
      headers[name] = value;
    }
    const base = this.options.timeoutMs ?? DEFAULT_TIMEOUT_SECONDS * 1000;
    const timeout = AbortSignal.timeout(req.long ? Math.max(base, LONG_TIMEOUT_SECONDS * 1000) : base);
    const signal = this.options.signal ? AbortSignal.any([timeout, this.options.signal]) : timeout;
    try {
      return await this.options.fetch(url, { method: req.method, headers, body, signal });
    } catch (err) {
      throw networkError(url.origin, err);
    }
  }
}

// The API's 403 details for OAuth callers (not available, or insufficient_scope).
/** A view that takes no OAuth tokens at all. */
const OAUTH_NOT_AVAILABLE = "This endpoint is not available to OAuth clients.";
/** An OAuth token without a scope the view needs; the scopes follow. */
const MISSING_SCOPE_PREFIX = "Missing required scope:";

/** `missing_scopes` of a flat agent error body, or an empty list. */
function scopeList(details: unknown): string[] {
  const value = (details as { missing_scopes?: unknown } | undefined)?.missing_scopes;
  return Array.isArray(value) ? value.filter((s): s is string => typeof s === "string" && s !== "") : [];
}

/**
 * "HTTP 400: <message> Add -f organization_id=<id> ... Choices: <id>
 * (<name>), ..." from an organization_required body. A curated command with
 * its own flag passes other `advice` through `withOrganizationAdvice`.
 * Control characters are removed at print time in human mode, as for every
 * other message.
 */
function organizationRequiredMessage(
  status: number,
  detail: string | undefined,
  extra: unknown,
  advice = "Add -f organization_id=<id>",
): string {
  const base = `HTTP ${status}: ${detail ?? "You are in more than one organization."} ${advice}, with an id from details.choices.`;
  const choices = (extra as { choices?: unknown } | undefined)?.choices;
  if (!Array.isArray(choices)) return base;
  const listed = choices
    .filter((c): c is { id: unknown; name?: unknown } => typeof c === "object" && c !== null && "id" in c)
    .map((c) => (typeof c.name === "string" ? `${String(c.id)} (${c.name})` : String(c.id)));
  return listed.length > 0 ? `${base} Choices: ${listed.join(", ")}` : base;
}

/**
 * An `organization_required` error with other advice in its message, such
 * as "Pass --org <id>" for a curated command that has a flag for it. The
 * code, exit code, status and details stay the same. Returns undefined for
 * any other error, so call it as `throw withOrganizationAdvice(err, advice) ?? err`.
 */
export function withOrganizationAdvice(err: unknown, advice: string): CliError | undefined {
  if (!(err instanceof CliError) || err.code !== "organization_required") return undefined;
  const status = err.status ?? 400;
  const message = organizationRequiredMessage(status, errorDetail(err.details), firstApiError(err.details)?.details, advice);
  return withMessage(err, message);
}

async function readResponse(url: URL, response: Response, binary = false, stream = false): Promise<ApiResponse> {
  const contentType = response.headers.get("content-type") ?? "";
  // An error or a JSON answer is still read as text, for the error message.
  const textual = !response.ok || /json|^text\//i.test(contentType);
  if (binary && stream && !textual && response.body) {
    return {
      url: url.href,
      status: response.status,
      ok: response.ok,
      contentType,
      text: "",
      data: undefined,
      statusText: response.statusText,
      headers: response.headers,
      stream: response.body,
    };
  }
  let text: string;
  let bytes: Uint8Array | undefined;
  try {
    if (binary) {
      bytes = new Uint8Array(await response.arrayBuffer());
      text = textual ? new TextDecoder().decode(bytes) : "";
    } else {
      text = await response.text();
    }
  } catch (err) {
    // The connection dropped or timed out while the body was arriving.
    throw networkError(url.origin, err);
  }
  let data: unknown;
  if (text) {
    try {
      data = JSON.parse(text);
    } catch {
      data = undefined;
    }
  }
  const result: ApiResponse = {
    url: url.href,
    status: response.status,
    ok: response.ok,
    contentType,
    text,
    data,
    statusText: response.statusText,
    headers: response.headers,
  };
  if (bytes !== undefined) result.bytes = bytes;
  return result;
}

/**
 * Pull a readable message out of an API error body. Tries, in order:
 * `detail`, the first error from `firstApiError` (a drf-standardized
 * `errors[0].detail`, or a flat agent error's `message`), a top-level `error` (with
 * `error_description`), then the first DRF field error
 * (`title: This field is required.`).
 */
export function errorDetail(data: unknown): string | undefined {
  if (typeof data !== "object" || data === null || Array.isArray(data)) return undefined;
  const record = data as Record<string, unknown>;
  if (typeof record.detail === "string") return record.detail;
  const first = firstApiError(record);
  if (typeof first?.detail === "string") return first.detail;
  if (typeof record.error === "string") {
    return typeof record.error_description === "string" ? `${record.error}: ${record.error_description}` : record.error;
  }
  for (const [field, value] of Object.entries(record)) {
    const message = Array.isArray(value) ? value[0] : value;
    if (typeof message !== "string") continue;
    return field === "non_field_errors" ? message : `${field}: ${message}`;
  }
  return undefined;
}
