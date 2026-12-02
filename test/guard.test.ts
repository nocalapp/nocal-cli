import { describe, expect, it } from "vitest";
import { MAX_DECODE_ROUNDS, decodeUntilStable, isApproveRoute, normalizeSegments } from "../src/guard.js";
import { resolveApiUrl } from "../src/http.js";
import { main } from "../src/cli.js";
import { API, fakeRuntime, jsonResponse, mockFetch } from "./helpers.js";

const P = "a1b2c3d4e5f60718293a4b5c6d7e8f90";
const I = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";

/** Every way to spell an approve route that the guard must refuse. */
const REFUSED: Array<[string, string]> = [
  ["approve-all", `/agent/proposals/${P}/approve-all/`],
  ["item approve", `/agent/proposals/${P}/items/${I}/approve/`],
  ["no trailing slash", `/agent/proposals/${P}/approve-all`],
  ["item, no trailing slash", `/agent/proposals/${P}/items/${I}/approve`],
  ["mixed case", `/Agent/PROPOSALS/${P.toUpperCase()}/Approve-All/`],
  ["query string", `/agent/proposals/${P}/approve-all/?x=1`],
  ["fragment", `/agent/proposals/${P}/approve-all/#top`],
  ["double slashes", `//agent//proposals///${P}//approve-all//`],
  ["encoded slashes", `/agent%2Fproposals%2F${P}%2Fapprove-all%2F`],
  ["lowercase encoded slashes", `/agent%2fproposals%2f${P}%2fitems%2f${I}%2fapprove`],
  ["double encoding", `/agent/proposals/${P}%252Fapprove-all/`],
  ["four rounds of encoding", `/agent/proposals/${P}/%25252561pprove-all/`],
  ["encoded letters", `/agent/proposals/${P}/%61pprove-%61ll/`],
  ["dot segment", `/agent/./proposals/${P}/./approve-all/`],
  ["dot-dot segment", `/agent/proposals/${P}/items/${I}/x/../approve/`],
  ["encoded dot-dot", `/agent/proposals/${P}/items/${I}/x/%2e%2e/approve/`],
  ["encoded dot-dot and slash", `/agent/proposals/${P}/items/${I}/x%2F..%2Fapprove/`],
  ["double-encoded dot-dot", `/agent/proposals/${P}/items/${I}/x/%252e%252e/approve/`],
  ["dot-dot above the root", `/../../agent/proposals/${P}/approve-all/`],
  ["encoded backslash", `/agent/proposals/${P}%5Capprove-all`],
  ["absolute URL", `${API}/agent/proposals/${P}/approve-all/`],
  ["absolute URL, mixed case and encoded", `${API}/AGENT/proposals/${P}%2FApprove-All?y=2`],
  ["item reject", `/agent/proposals/${P}/items/${I}/reject/`],
  ["item reject, no trailing slash", `/agent/proposals/${P}/items/${I}/reject`],
  ["item reject, mixed case", `/Agent/Proposals/${P}/ITEMS/${I}/Reject/`],
  ["item reject, encoded slashes", `/agent%2Fproposals%2F${P}%2Fitems%2F${I}%2Freject%2F`],
  ["item reject, encoded letters", `/agent/proposals/${P}/items/${I}/%72eject/`],
  ["item reject, double encoding", `/agent/proposals/${P}/items/${I}%252Freject`],
  ["item reject, dot-dot", `/agent/proposals/${P}/items/${I}/x/../reject/`],
  ["item reject, absolute URL", `${API}/agent/proposals/${P}/items/${I}/reject/?a=1`],
  ["item undo", `/agent/proposals/${P}/items/${I}/undo/`],
  ["item undo, encoded", `/agent/proposals/${P}/items/${I}/%75ndo`],
  ["MCP endpoint", "/mcp"],
  ["MCP endpoint, trailing slash", "/mcp/"],
  ["MCP endpoint, mixed case and query", "/MCP/?session=1"],
  ["MCP endpoint, encoded", "/%6dcp"],
  ["MCP endpoint, double-encoded", "/%256Dcp/"],
  ["MCP endpoint, dot-dot", "/notes/../mcp"],
  ["MCP endpoint, extra slashes", "//mcp//"],
  ["MCP endpoint, absolute URL", `${API}/mcp`],
];

/** Paths the guard must let through. */
const ALLOWED: Array<[string, string]> = [
  ["proposal list", "/agent/proposals/"],
  ["proposal list, no trailing slash", "/agent/proposals"],
  ["one proposal", `/agent/proposals/${P}/`],
  ["a longer path after reject", `/agent/proposals/${P}/items/${I}/reject/extra/`],
  ["another reject path", "/notes/reject/"],
  ["approve-all in the query only", "/agent/proposals/?status=approve-all"],
  ["a longer path after approve-all", `/agent/proposals/${P}/approve-all/extra/`],
  ["approve-all with no proposal id", "/agent/proposals/approve-all/"],
  ["another approve path", "/notes/approve/"],
  ["the MCP setup page", "/me/mcp-connections/setup/"],
  ["a longer path after mcp", "/mcp/extra"],
  ["me", "/me/"],
];

describe("isApproveRoute", () => {
  it.each(REFUSED)("refuses: %s", (_name, path) => {
    expect(isApproveRoute(resolveApiUrl(API, path).pathname)).toBe(true);
  });

  it.each(ALLOWED)("allows: %s", (_name, path) => {
    expect(isApproveRoute(resolveApiUrl(API, path).pathname)).toBe(false);
  });

  /** "a" percent-encoded so that it takes `rounds` decodes to read. */
  const encodedA = (rounds: number) => `%${"25".repeat(rounds - 1)}61`;

  it(`resolves a path that takes exactly MAX_DECODE_ROUNDS (${MAX_DECODE_ROUNDS}) decodes`, () => {
    expect(decodeUntilStable(`/${encodedA(MAX_DECODE_ROUNDS)}`)).toBe("/a");
    expect(isApproveRoute(`/agent/proposals/${P}/${encodedA(MAX_DECODE_ROUNDS)}pprove-all`)).toBe(true);
    expect(isApproveRoute(`/notes/${encodedA(MAX_DECODE_ROUNDS)}`)).toBe(false);
  });

  it("refuses a path that takes one decode more than MAX_DECODE_ROUNDS", () => {
    expect(decodeUntilStable(`/${encodedA(MAX_DECODE_ROUNDS + 1)}`)).toBeUndefined();
    expect(isApproveRoute(`/notes/${encodedA(MAX_DECODE_ROUNDS + 1)}`)).toBe(true);
  });

  it("normalizes segments", () => {
    expect(normalizeSegments("//A/./b\\c/../D/")).toBe("/a/b/d");
    expect(normalizeSegments("/../..")).toBe("/");
  });

  it("refuses an approve route under an API path prefix", () => {
    expect(isApproveRoute(resolveApiUrl("https://example.com/api", `/agent/proposals/${P}/approve-all/`).pathname)).toBe(true);
  });
});

describe("nocal api refuses approve routes", () => {
  it.each(REFUSED)("%s: exits 2 with approve_requires_nocal and sends nothing", async (_name, path) => {
    for (const method of ["POST", "GET", "PUT", "PATCH", "DELETE"]) {
      const fetch = mockFetch(() => jsonResponse(200, {}));
      const { runtime, stdout, stderr } = fakeRuntime({ env: { NOCAL_TOKEN: "t" }, fetch: fetch as unknown as typeof globalThis.fetch });
      expect(await main(["api", method, path], runtime)).toBe(2);
      expect(fetch).not.toHaveBeenCalled();
      expect(stdout.text).toBe("");
      expect(JSON.parse(stderr.text).error).toEqual({
        code: "approve_requires_nocal",
        message: "The nocal CLI cannot approve or reject agent proposals. Approve or reject proposals in nocal. Give the user the review link.",
      });
    }
  });

  it("refuses before reading --input from stdin", async () => {
    const fetch = mockFetch(() => jsonResponse(200, {}));
    const stdin = { [Symbol.asyncIterator]: () => ({ next: () => new Promise<never>(() => undefined) }) };
    const { runtime } = fakeRuntime({
      env: { NOCAL_TOKEN: "t" },
      stdin: stdin as unknown as NodeJS.ReadableStream,
      fetch: fetch as unknown as typeof globalThis.fetch,
    });
    expect(await main(["api", "POST", `/agent/proposals/${P}/approve-all/`, "--input", "-"], runtime)).toBe(2);
    expect(fetch).not.toHaveBeenCalled();
  });

  it("refuses an approve route from every command, not only nocal api (the API client checks)", async () => {
    const { ApiClient } = await import("../src/http.js");
    const fetch = mockFetch(() => jsonResponse(200, {}));
    const api = new ApiClient({
      baseUrl: API,
      session: { source: "env", getAccessToken: async () => "t", refreshAfterUnauthorized: async () => null } as never,
      fetch: fetch as unknown as typeof globalThis.fetch,
      userAgent: "test",
    });
    await expect(api.request({ method: "POST", path: `/agent/proposals/${P}/items/${I}/approve` })).rejects.toMatchObject({
      code: "approve_requires_nocal",
      exitCode: 2,
    });
    expect(fetch).not.toHaveBeenCalled();
  });

  it("still allows GET /agent/proposals/", async () => {
    const fetch = mockFetch(() => jsonResponse(200, { items: [] }));
    const { runtime, stdout } = fakeRuntime({ env: { NOCAL_TOKEN: "t" }, fetch: fetch as unknown as typeof globalThis.fetch });
    expect(await main(["api", "GET", "/agent/proposals/"], runtime)).toBe(0);
    expect(JSON.parse(stdout.text)).toEqual({ items: [] });
    expect(String(fetch.mock.calls[0]![0])).toBe(`${API}/agent/proposals/`);
  });
});
