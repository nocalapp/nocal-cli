import { describe, expect, it } from "vitest";
import { OAuthTokenError } from "../src/auth/oauth.js";
import { createSession } from "../src/auth/session.js";
import { authEndpoints, legacyAuthUrl } from "../src/config.js";
import { CliError, firstApiError, sanitizeBody, stripControl, toConflictError } from "../src/errors.js";
import { ApiClient, errorDetail, resolveApiUrl } from "../src/http.js";
import { API, AUTH, MemoryTokenStore, jsonResponse, mockFetch, type FetchHandler } from "./helpers.js";

const UA = "nocal-cli/test (darwin; node 20.0.0)";

function setup(
  handler: FetchHandler,
  options: { envToken?: string; expiresAt?: number; now?: number; timeoutMs?: number; scope?: string } = {},
) {
  const store = new MemoryTokenStore();
  store.hosts.set(API, {
    access_token: "old-access",
    refresh_token: "old-refresh",
    token_type: "Bearer",
    expires_at: options.expiresAt ?? 10_000_000,
    ...(options.scope === undefined ? {} : { scope: options.scope }),
  });
  const fetch = mockFetch(handler);
  const sleeps: number[] = [];
  const session = createSession({
    apiUrl: API,
    envToken: options.envToken,
    store,
    now: () => options.now ?? 1_000_000,
    tokenClientFor: (authUrl) => ({
      fetch: fetch as unknown as typeof globalThis.fetch,
      ...authEndpoints(authUrl),
      userAgent: UA,
      timeoutMs: options.timeoutMs,
    }),
    sleep: async (ms) => {
      sleeps.push(ms);
    },
  });
  const api = new ApiClient({
    baseUrl: API,
    session,
    fetch: fetch as unknown as typeof globalThis.fetch,
    userAgent: UA,
    timeoutMs: options.timeoutMs,
  });
  return { api, fetch, store, sleeps };
}

const auth = (init: RequestInit) => (init.headers as Record<string, string>).Authorization;

describe("ApiClient", () => {
  it("sends the bearer token and the User-Agent", async () => {
    const { api, fetch } = setup(() => jsonResponse(200, { id: 1 }));
    await expect(api.requestJson({ method: "GET", path: "/me/" })).resolves.toEqual({ id: 1 });
    const [url, init] = fetch.mock.calls[0]!;
    expect(String(url)).toBe(`${API}/me/`);
    expect(init!.headers).toMatchObject({ Authorization: "Bearer old-access", "User-Agent": UA });
    expect(init!.headers).not.toHaveProperty("X-API-Version");
  });

  it("refreshes on 401, saves the rotated tokens, and retries once", async () => {
    const { api, fetch, store } = setup((url, init) => {
      if (url.pathname === "/oauth/token/") {
        const form = new URLSearchParams(init.body as string);
        expect(form.get("grant_type")).toBe("refresh_token");
        expect(form.get("refresh_token")).toBe("old-refresh");
        expect(form.get("client_id")).toBe("nocal-cli");
        return jsonResponse(200, { access_token: "new-access", refresh_token: "new-refresh", expires_in: 1800 });
      }
      return auth(init) === "Bearer new-access" ? jsonResponse(200, { id: 7 }) : jsonResponse(401, { detail: "expired" });
    });

    await expect(api.requestJson({ method: "GET", path: "/me/" })).resolves.toEqual({ id: 7 });
    expect(fetch).toHaveBeenCalledTimes(3);
    expect(await store.get(API)).toEqual({
      access_token: "new-access",
      refresh_token: "new-refresh",
      token_type: "Bearer",
      expires_at: 1_000_000 + 1800 * 1000,
      // A login saved without auth_url gets bound on its first refresh.
      auth_url: AUTH,
    });
  });

  it("retries only once: a second 401 is an auth error (exit 3)", async () => {
    const { api, fetch } = setup((url) =>
      url.pathname === "/oauth/token/"
        ? jsonResponse(200, { access_token: "new-access", refresh_token: "new-refresh" })
        : jsonResponse(401, { detail: "nope" }),
    );
    await expect(api.requestJson({ method: "GET", path: "/me/" })).rejects.toMatchObject({
      code: "auth_required",
      exitCode: 3,
      status: 401,
    });
    expect(fetch).toHaveBeenCalledTimes(3);
  });

  it("asks for a new login when the refresh token is rejected", async () => {
    const { api } = setup((url) =>
      url.pathname === "/oauth/token/" ? jsonResponse(400, { error: "invalid_grant" }) : jsonResponse(401, {}),
    );
    await expect(api.requestJson({ method: "GET", path: "/me/" })).rejects.toMatchObject({
      code: "auth_expired",
      exitCode: 3,
    });
  });

  it("refreshes before the request when the access token has expired", async () => {
    const { api, fetch } = setup(
      (url, init) =>
        url.pathname === "/oauth/token/"
          ? jsonResponse(200, { access_token: "new-access", refresh_token: "new-refresh", expires_in: 1800 })
          : jsonResponse(200, { token: auth(init) }),
      { expiresAt: 1_000_000, now: 1_000_000 },
    );
    await expect(api.requestJson({ method: "GET", path: "/me/" })).resolves.toEqual({ token: "Bearer new-access" });
    expect(fetch).toHaveBeenCalledTimes(2);
  });

  it("does not refresh NOCAL_TOKEN; a 401 is an auth error", async () => {
    const { api, fetch } = setup(() => jsonResponse(401, {}), { envToken: "env-token" });
    await expect(api.requestJson({ method: "GET", path: "/me/" })).rejects.toThrow(
      "The API rejected NOCAL_TOKEN. It may have expired. Set a new token, or unset it to use your saved login.",
    );
    expect(fetch).toHaveBeenCalledTimes(1);
    expect(auth(fetch.mock.calls[0]![1]!)).toBe("Bearer env-token");
  });

  it("maps other error statuses to API errors (exit 4)", async () => {
    const { api } = setup(() => jsonResponse(404, { detail: "Not found." }));
    await expect(api.requestJson({ method: "GET", path: "/notes/x/" })).rejects.toMatchObject({
      code: "api_error",
      exitCode: 4,
      status: 404,
      message: "HTTP 404: Not found.",
      details: { detail: "Not found." },
    });
  });

  it("maps fetch failures to network errors (exit 5)", async () => {
    const { api } = setup(() => {
      throw new TypeError("fetch failed");
    });
    await expect(api.requestJson({ method: "GET", path: "/me/" })).rejects.toMatchObject({
      code: "network_error",
      exitCode: 5,
    });
  });
});

describe("resolveApiUrl", () => {
  it("joins paths under the base URL, keeping a path prefix", () => {
    expect(resolveApiUrl("https://api.nocal.app", "/me/").href).toBe("https://api.nocal.app/me/");
    expect(resolveApiUrl("https://api.nocal.app", "me/").href).toBe("https://api.nocal.app/me/");
    expect(resolveApiUrl("http://localhost:8000/v1", "/me/").href).toBe("http://localhost:8000/v1/me/");
  });

  it("keeps a query in the path and appends more", () => {
    expect(resolveApiUrl(API, "/notes/?page=2", [["q", "a b"]]).href).toBe(`${API}/notes/?page=2&q=a+b`);
  });

  it("accepts a full URL on the API host (pagination links)", () => {
    expect(resolveApiUrl(API, `${API}/notes/?page=3`).href).toBe(`${API}/notes/?page=3`);
  });

  it("refuses to send credentials to another host", () => {
    expect(() => resolveApiUrl(API, "https://evil.example/me/")).toThrow(/Refusing/);
    expect(() => resolveApiUrl(API, "https://api.nocal.app.evil.example/")).toThrow(/Refusing/);
    expect(resolveApiUrl(API, "//evil.example/me/").host).toBe("api.nocal.app");
  });

  it.each([
    "\\\\evil.com/x",
    "/\\evil.com/x",
    " //evil.com/x",
    "\t//evil.com/x",
    " https://evil.com/",
    "\n//evil.com/x",
    "\u0000//evil.com/x",
    "/me\\..\\x",
    "https://user:pass@api.nocal.app/me/",
    "http://api.nocal.app/me/",
    "https://api.nocal.app:8443/me/",
  ])("refuses %j", (path) => {
    expect(() => resolveApiUrl(API, path)).toThrow(/Refusing/);
  });

  it("keeps requests under the base path", () => {
    const base = "http://localhost:8000/v1";
    expect(resolveApiUrl(base, "http://localhost:8000/v1").href).toBe("http://localhost:8000/v1");
    expect(resolveApiUrl(base, "http://localhost:8000/v1/notes/").href).toBe("http://localhost:8000/v1/notes/");
    expect(() => resolveApiUrl(base, "http://localhost:8000/admin/")).toThrow(/Refusing/);
    expect(() => resolveApiUrl(base, "http://localhost:8000/v10/")).toThrow(/Refusing/);
    expect(() => resolveApiUrl(base, "/../admin/")).toThrow(/Refusing/);
    expect(() => resolveApiUrl(base, "/%2e%2e/admin/")).toThrow(/Refusing/);
  });

  it("allows a backslash in the query string", () => {
    expect(resolveApiUrl(API, "/notes/?q=a\\b").searchParams.get("q")).toBe("a\\b");
  });
});

/** A fetch handler that never answers until its signal aborts. */
function hang(_url: URL, init: RequestInit): Promise<Response> {
  return new Promise((_resolve, reject) => {
    init.signal?.addEventListener("abort", () => reject(init.signal!.reason));
  });
}

/** A response whose body fails halfway through. */
function brokenBodyResponse(status = 200): Response {
  const body = new ReadableStream({
    start(controller) {
      controller.enqueue(new TextEncoder().encode('{"partial":'));
      controller.error(new TypeError("terminated"));
    },
  });
  return new Response(body, { status, headers: { "content-type": "application/json" } });
}

describe("timeouts and broken bodies", () => {
  it("passes a timeout signal on every API request", async () => {
    const { api, fetch } = setup(() => jsonResponse(200, {}));
    await api.requestJson({ method: "GET", path: "/me/" });
    expect(fetch.mock.calls[0]![1]!.signal).toBeInstanceOf(AbortSignal);
  });

  it("maps an API timeout to network_error (exit 5)", async () => {
    const { api } = setup(hang, { timeoutMs: 20 });
    await expect(api.requestJson({ method: "GET", path: "/me/" })).rejects.toMatchObject({
      code: "network_error",
      exitCode: 5,
      message: expect.stringMatching(/Timed out/),
    });
  });

  it("maps a token endpoint timeout to network_error (exit 5)", async () => {
    const { api } = setup((url, init) => (url.pathname === "/oauth/token/" ? hang(url, init) : jsonResponse(401, {})), {
      timeoutMs: 20,
    });
    await expect(api.requestJson({ method: "GET", path: "/me/" })).rejects.toMatchObject({
      code: "network_error",
      exitCode: 5,
    });
  });

  it("maps a body that fails mid-read to network_error (exit 5)", async () => {
    const { api } = setup(() => brokenBodyResponse());
    await expect(api.request({ method: "GET", path: "/me/" })).rejects.toMatchObject({
      code: "network_error",
      exitCode: 5,
    });
  });

  it("maps a token response body that fails mid-read to network_error (exit 5)", async () => {
    const { api } = setup((url) => (url.pathname === "/oauth/token/" ? brokenBodyResponse() : jsonResponse(401, {})));
    await expect(api.requestJson({ method: "GET", path: "/me/" })).rejects.toMatchObject({
      code: "network_error",
      exitCode: 5,
    });
  });
});

describe("requestJson body checks", () => {
  it("rejects a 2xx with a body that is not JSON (exit 4)", async () => {
    const { api } = setup(() => new Response("<html>hi</html>", { status: 200, headers: { "content-type": "text/html" } }));
    await expect(api.requestJson({ method: "GET", path: "/me/" })).rejects.toMatchObject({
      code: "api_error",
      exitCode: 4,
      message: `Expected JSON from ${API}/me/ but got content type text/html (HTTP 200).`,
    });
  });

  it("rejects an empty 200 unless the caller allows it", async () => {
    const { api } = setup(() => new Response(null, { status: 200 }));
    await expect(api.requestJson({ method: "DELETE", path: "/notes/1/" })).rejects.toMatchObject({
      code: "api_error",
      exitCode: 4,
    });
    await expect(api.requestJson({ method: "DELETE", path: "/notes/1/" }, { allowEmpty: true })).resolves.toBeUndefined();
  });

  it("accepts an empty 204 for any method", async () => {
    const { api } = setup(() => new Response(null, { status: 204 }));
    await expect(api.requestJson({ method: "POST", path: "/notes/1/pin/" })).resolves.toBeUndefined();
    await expect(api.requestJson({ method: "GET", path: "/me/" })).resolves.toBeUndefined();
  });
});

describe("refresh errors", () => {
  it("treats a 500 JSON answer from the token endpoint as the auth server being down (exit 4)", async () => {
    const { api, store } = setup((url) =>
      url.pathname === "/oauth/token/" ? jsonResponse(500, { error: "server_error" }) : jsonResponse(401, {}),
    );
    await expect(api.requestJson({ method: "GET", path: "/me/" })).rejects.toMatchObject({
      code: "api_error",
      exitCode: 4,
      status: 500,
      message: expect.stringMatching(/auth server is unavailable/),
    });
    // The login is kept: it may still work once the server is back.
    expect((await store.get(API))?.refresh_token).toBe("old-refresh");
  });

  it("treats a 502 HTML answer from the token endpoint as the auth server being down (exit 4)", async () => {
    const { api } = setup((url) =>
      url.pathname === "/oauth/token/"
        ? new Response("<html>Bad Gateway</html>", { status: 502, headers: { "content-type": "text/html" } })
        : jsonResponse(401, {}),
    );
    await expect(api.requestJson({ method: "GET", path: "/me/" })).rejects.toMatchObject({
      code: "api_error",
      exitCode: 4,
      status: 502,
    });
  });

  it("treats a 400 without an OAuth error body as the auth server being down (exit 4)", async () => {
    const { api } = setup((url) =>
      url.pathname === "/oauth/token/" ? new Response("nope", { status: 400 }) : jsonResponse(401, {}),
    );
    await expect(api.requestJson({ method: "GET", path: "/me/" })).rejects.toMatchObject({ code: "api_error", exitCode: 4 });
  });

  it("treats a 401 OAuth error as an expired login (exit 3)", async () => {
    const { api } = setup((url) =>
      url.pathname === "/oauth/token/" ? jsonResponse(401, { error: "invalid_client" }) : jsonResponse(401, {}),
    );
    await expect(api.requestJson({ method: "GET", path: "/me/" })).rejects.toMatchObject({
      code: "auth_expired",
      exitCode: 3,
    });
  });
});

describe("refresh token rotation races", () => {
  it("uses a token another process saved between our request and its 401", async () => {
    const { api, fetch, store } = setup((url, init) => {
      if (url.pathname === "/oauth/token/") throw new Error("must not refresh");
      if (auth(init) === "Bearer old-access") {
        // Another nocal process refreshes while our request is in flight.
        store.hosts.set(API, { access_token: "their-access", refresh_token: "their-refresh", token_type: "Bearer" });
        return jsonResponse(401, { detail: "expired" });
      }
      return jsonResponse(200, { token: auth(init) });
    });
    await expect(api.requestJson({ method: "GET", path: "/me/" })).resolves.toEqual({ token: "Bearer their-access" });
    expect(fetch).toHaveBeenCalledTimes(2);
  });

  it("uses the newer refresh token already in the store after invalid_grant", async () => {
    const { api, store, sleeps } = setup((url, init) => {
      if (url.pathname === "/oauth/token/") {
        // Another process used our refresh token first and saved the result.
        store.hosts.set(API, { access_token: "their-access", refresh_token: "their-refresh", token_type: "Bearer" });
        return jsonResponse(400, { error: "invalid_grant" });
      }
      return auth(init) === "Bearer their-access" ? jsonResponse(200, { ok: true }) : jsonResponse(401, {});
    });
    await expect(api.requestJson({ method: "GET", path: "/me/" })).resolves.toEqual({ ok: true });
    expect(sleeps).toEqual([]);
  });

  it("waits for another process that saves its refresh a moment after invalid_grant", async () => {
    let reads = 0;
    const { api, store, sleeps } = setup((url, init) => {
      if (url.pathname === "/oauth/token/") return jsonResponse(400, { error: "invalid_grant" });
      return auth(init) === "Bearer their-access" ? jsonResponse(200, { ok: true }) : jsonResponse(401, {});
    });
    const get = store.get.bind(store);
    store.get = async (apiUrl: string) => {
      reads++;
      // The other process saves after our third read of the store.
      if (reads === 4) store.hosts.set(API, { access_token: "their-access", refresh_token: "their-refresh", token_type: "Bearer" });
      return get(apiUrl);
    };
    await expect(api.requestJson({ method: "GET", path: "/me/" })).resolves.toEqual({ ok: true });
    expect(sleeps.length).toBeGreaterThan(0);
  });

  it("gives up after about a second of re-reads", async () => {
    const { api, sleeps } = setup((url) =>
      url.pathname === "/oauth/token/" ? jsonResponse(400, { error: "invalid_grant" }) : jsonResponse(401, {}),
    );
    await expect(api.requestJson({ method: "GET", path: "/me/" })).rejects.toMatchObject({ code: "auth_expired" });
    expect(sleeps.reduce((a, b) => a + b, 0)).toBe(1000);
  });
});

describe("a login is bound to its auth server", () => {
  it("refreshes at the saved auth_url and keeps it", async () => {
    const hosts: string[] = [];
    const { api, store } = setup(
      (url, init) => {
        if (url.pathname === "/oauth/token/") {
          hosts.push(url.origin);
          return jsonResponse(200, { access_token: "new-access", refresh_token: "new-refresh", expires_in: 1800 });
        }
        return auth(init) === "Bearer new-access" ? jsonResponse(200, { ok: true }) : jsonResponse(401, {});
      },
    );
    await store.set(API, { access_token: "old-access", token_type: "Bearer", auth_url: "https://auth2.nocal.app", user: { id: 1, login_email: "a@b.c" } });
    await expect(api.requestJson({ method: "GET", path: "/me/" })).resolves.toEqual({ ok: true });
    expect(hosts).toEqual(["https://auth2.nocal.app"]);
    // The refresh keeps the binding and the saved account.
    expect(await store.get(API)).toMatchObject({ auth_url: "https://auth2.nocal.app", user: { id: 1 }, refresh_token: "new-refresh" });
  });

  it("refuses a saved plain-http auth_url on a non-loopback host", async () => {
    const { api, fetch, store } = setup(() => jsonResponse(401, {}));
    await store.set(API, { auth_url: "http://auth.example" } as never);
    await expect(api.requestJson({ method: "GET", path: "/me/" })).rejects.toMatchObject({ code: "usage" });
    expect(fetch.mock.calls.every(([url]) => !String(url).startsWith("http://auth.example"))).toBe(true);
  });
});

describe("errorDetail", () => {
  it.each([
    [{ detail: "Not found." }, "Not found."],
    [{ errors: [{ detail: "Bad thing." }] }, "Bad thing."],
    [{ error: "invalid_grant" }, "invalid_grant"],
    [{ error: "invalid_request", error_description: "Missing code." }, "invalid_request: Missing code."],
    [{ title: ["This field is required."] }, "title: This field is required."],
    [{ non_field_errors: ["Dates overlap."] }, "Dates overlap."],
    [{ error_code: "run_not_found", message: "Run not found.", run_id: "r1" }, "Run not found."],
    [{ error_code: "rate_limited" }, "rate_limited"],
    [{ count: 3 }, undefined],
    [["a"], undefined],
    [null, undefined],
  ])("%j -> %j", (body, expected) => {
    expect(errorDetail(body)).toBe(expected);
  });
});

describe("store that cannot be written", () => {
  it("does not call the token endpoint when the store is read-only", async () => {
    const { api, fetch, store } = setup((url) =>
      url.pathname === "/oauth/token/" ? jsonResponse(200, { access_token: "x" }) : jsonResponse(401, {}),
    );
    store.readOnly = true;
    await expect(api.requestJson({ method: "GET", path: "/me/" })).rejects.toThrow(/Upgrade nocal/);
    expect(fetch.mock.calls.some(([url]) => String(url).includes("/oauth/token/"))).toBe(false);
  });
});

describe("legacy logins with no auth_url", () => {
  it("refresh at the default auth server for the default API", async () => {
    const hosts: string[] = [];
    const { api } = setup((url, init) => {
      if (url.pathname === "/oauth/token/") {
        hosts.push(url.origin);
        return jsonResponse(200, { access_token: "new-access", refresh_token: "r2" });
      }
      return auth(init) === "Bearer new-access" ? jsonResponse(200, {}) : jsonResponse(401, {});
    });
    await api.requestJson({ method: "GET", path: "/me/" });
    expect(hosts).toEqual([AUTH]);
  });

  it("refresh at the API URL itself for another API", () => {
    expect(legacyAuthUrl("http://localhost:8000")).toBe("http://localhost:8000");
    expect(legacyAuthUrl(API)).toBe(AUTH);
  });
});

describe("token endpoint requests", () => {
  it("never follow redirects", async () => {
    const { api, fetch } = setup((url) =>
      url.pathname === "/oauth/token/" ? jsonResponse(200, { access_token: "n" }) : jsonResponse(401, {}),
    );
    await api.request({ method: "GET", path: "/me/" });
    const tokenCall = fetch.mock.calls.find(([url]) => String(url).includes("/oauth/token/"));
    expect(tokenCall![1]!.redirect).toBe("error");
  });

  it("say 'unexpected response', not 'unavailable', for a 4xx non-OAuth body", async () => {
    const { api } = setup((url) =>
      url.pathname === "/oauth/token/" ? new Response("nope", { status: 403 }) : jsonResponse(401, {}),
    );
    await expect(api.requestJson({ method: "GET", path: "/me/" })).rejects.toThrow(
      /returned an unexpected response \(HTTP 403/,
    );
  });

  it("explain a refused redirect, keeping network_error and exit 5", async () => {
    const { api } = setup((url) => {
      if (url.pathname === "/oauth/token/") {
        // What Node's fetch throws for redirect: "error".
        throw new TypeError("fetch failed", { cause: new Error("unexpected redirect") });
      }
      return jsonResponse(401, {});
    });
    await expect(api.requestJson({ method: "GET", path: "/me/" })).rejects.toMatchObject({
      code: "network_error",
      exitCode: 5,
      message: "The auth server answered with a redirect, which nocal does not follow.",
    });
  });

  it("strip control characters from an OAuth error", () => {
    const err = new OAuthTokenError("invalid_grant\u001b[31m", "bad\u001b[2Jthing\n", 400);
    expect(err.message).toBe("The nocal auth server refused the request: invalid_grant[31m (bad[2Jthing )");
  });
});

describe("stripControl", () => {
  it("turns tabs and line breaks into spaces", () => {
    expect(stripControl("a\tb\nc\r\nd")).toBe("a b c  d");
  });

  it("drops other controls, line and paragraph separators, and bidi overrides", () => {
    expect(stripControl("x\u001b[31my\u0085z")).toBe("x[31myz");
    expect(stripControl("a\u2028b\u2029c")).toBe("abc");
    expect(stripControl("\u202aa\u202bb\u202cc\u202dd\u202ee")).toBe("abcde");
    expect(stripControl("\u2066a\u2067b\u2068c\u2069")).toBe("abc");
  });
});

describe("sanitizeBody", () => {
  it("keeps tabs and newlines and drops other controls", () => {
    expect(sanitizeBody("a\tb\nc\r\nd")).toBe("a\tb\nc\nd");
    expect(sanitizeBody("x\u001b]52;c;aGk=\u0007y")).toBe("x]52;c;aGk=y");
    expect(sanitizeBody("a\u0085b\u2028c\u202ed\u2066e")).toBe("abcde");
  });
});

describe("toConflictError", () => {
  const body = (code: string, details?: unknown) => ({ type: "client_error", errors: [{ code, detail: "x", attr: null, details }] });
  const http = (status: number, details: unknown) =>
    new CliError("HTTP", { code: "api_error", exitCode: 4, status, details });

  it("turns a 409 content_conflict into a conflict error with the raw current value", () => {
    const err = toConflictError(http(409, body("content_conflict", { current_last_modified: "t\u001b1" })), (c) => `now ${c}`);
    expect(err).toMatchObject({ code: "conflict", exitCode: 6, status: 409, message: "now t1" });
    expect(err?.fields).toEqual({ current_last_modified: "t\u001b1" });
  });

  it("passes null when the API sent no current value", () => {
    expect(toConflictError(http(409, body("content_conflict")), (c) => String(c))?.message).toBe("null");
  });

  it("ignores other errors", () => {
    expect(toConflictError(http(409, body("other")), () => "")).toBeUndefined();
    expect(toConflictError(http(400, body("content_conflict")), () => "")).toBeUndefined();
    expect(toConflictError(new Error("x"), () => "")).toBeUndefined();
  });
});

describe("firstApiError", () => {
  it("reads a drf-standardized body", () => {
    expect(firstApiError({ type: "client_error", errors: [{ code: "not_found", detail: "Gone.", attr: null }] })).toEqual({
      code: "not_found",
      detail: "Gone.",
      attr: null,
    });
  });

  it("reads a flat agent body, with the other fields as details", () => {
    expect(firstApiError({ error_code: "run_not_found", message: "Run not found.", run_id: "r1" })).toEqual({
      code: "run_not_found",
      detail: "Run not found.",
      details: { run_id: "r1" },
    });
  });

  it("uses error_code as the detail of a flat body with no message", () => {
    expect(firstApiError({ error_code: "rate_limited", retry_after: 5 })).toEqual({
      code: "rate_limited",
      detail: "rate_limited",
      details: { retry_after: 5 },
    });
  });

  it.each([[{ detail: "x" }], [{ error: "invalid_grant" }], [{ error_code: 3 }], [null], [["a"]]])("%j -> undefined", (body) => {
    expect(firstApiError(body)).toBeUndefined();
  });
});

describe("agent and scope errors", () => {
  const P = "a1b2c3d4e5f60718293a4b5c6d7e8f90";
  const scope403 = { type: "client_error", errors: [{ code: "permission_denied", detail: "Missing required scope: agent:run", attr: null }] };

  it("uses the message of a flat agent error body and keeps the body as details", async () => {
    const body = { error_code: "proposal_not_found", message: "Proposal not found." };
    const { api } = setup(() => jsonResponse(404, body));
    await expect(api.requestJson({ method: "GET", path: `/agent/proposals/${P}/` })).rejects.toMatchObject({
      code: "api_error",
      exitCode: 4,
      status: 404,
      message: "HTTP 404: Proposal not found.",
      details: body,
    });
  });

  it("maps a missing scope to insufficient_scope (exit 4) and asks for a new login", async () => {
    const { api } = setup(() => jsonResponse(403, scope403));
    await expect(api.requestJson({ method: "GET", path: "/agent/proposals/" })).rejects.toMatchObject({
      code: "insufficient_scope",
      exitCode: 4,
      status: 403,
      message: "HTTP 403: Missing required scope: agent:run. Run `nocal login` again to get the current scopes.",
      details: scope403,
    });
  });

  it("asks for a new login when the saved login claims the missing scope (stale)", async () => {
    const { api } = setup(() => jsonResponse(403, scope403), { scope: "notes:read agent:run" });
    await expect(api.requestJson({ method: "GET", path: "/agent/proposals/" })).rejects.toMatchObject({
      code: "insufficient_scope",
      message: "HTTP 403: Missing required scope: agent:run. Run `nocal login` again to get the current scopes.",
    });
  });

  it("asks for one new login, then the app, when the saved login lacks the scope", async () => {
    const body = { type: "client_error", errors: [{ code: "permission_denied", detail: "Missing required scope: events:write", attr: null }] };
    const { api } = setup(() => jsonResponse(403, body), { scope: "notes:read events:read" });
    await expect(api.requestJson({ method: "POST", path: "/events/" })).rejects.toMatchObject({
      code: "insufficient_scope",
      exitCode: 4,
      message:
        "HTTP 403: Missing required scope: events:write. Your saved nocal login does not include events:write. Run `nocal login` once to pick up newer permissions. If this error comes back after a new login, the nocal CLI cannot do this. Use the nocal app for it.",
    });
  });

  it("tells a NOCAL_TOKEN user how to fix a missing scope", async () => {
    const { api } = setup(() => jsonResponse(403, scope403), { envToken: "env-token" });
    await expect(api.requestJson({ method: "GET", path: "/agent/proposals/" })).rejects.toMatchObject({
      code: "insufficient_scope",
      message: "HTTP 403: Missing required scope: agent:run. Use a NOCAL_TOKEN with that scope, or unset NOCAL_TOKEN and run `nocal login`.",
    });
  });

  it("maps an endpoint closed to OAuth clients to not_available_to_apps (exit 4)", async () => {
    const body = { type: "client_error", errors: [{ code: "permission_denied", detail: "This endpoint is not available to OAuth clients.", attr: null }] };
    const { api } = setup(() => jsonResponse(403, body));
    await expect(api.requestJson({ method: "GET", path: "/billing/" })).rejects.toMatchObject({
      code: "not_available_to_apps",
      exitCode: 4,
      status: 403,
      message: "HTTP 403: This endpoint is not open to apps such as the nocal CLI. Use the nocal app for it.",
      details: body,
    });
  });

  it("keeps other 403s as api_error", async () => {
    const { api } = setup(() => jsonResponse(403, { detail: "You do not have permission to perform this action." }));
    await expect(api.requestJson({ method: "GET", path: "/me/" })).rejects.toMatchObject({ code: "api_error", exitCode: 4 });
  });

  it("maps organization_required to its own code (exit 4) and lists the choices", async () => {
    const body = {
      error_code: "organization_required",
      message: "You are in more than one organization. Pass organization_id.",
      choices: [
        { id: "org1", name: "Acme" },
        { id: "org2", name: "Free\u001b[31m" },
      ],
    };
    const { api } = setup(() => jsonResponse(400, body));
    await expect(api.requestJson({ method: "GET", path: "/agent/team/" })).rejects.toMatchObject({
      code: "organization_required",
      exitCode: 4,
      status: 400,
      message:
        "HTTP 400: You are in more than one organization. Pass organization_id. Add -f organization_id=<id>, with an id from details.choices. Choices: org1 (Acme), org2 (Free\u001b[31m)",
      details: body,
    });
  });
});
