import { Readable } from "node:stream";
import { describe, expect, it } from "vitest";
import { main } from "../src/cli.js";
import { API, fakeRuntime, jsonResponse, mockFetch } from "./helpers.js";

const ME = { id: 42, email: "ada@example.com", login_email: "ada@example.com", first_name: "Ada", last_name: "Lovelace", calendar_accounts: [] };

function stdinOf(text: string) {
  return Readable.from([Buffer.from(text)]);
}

describe("nocal login --with-token", () => {
  it("checks the token with /me/, saves it, and prints the login", async () => {
    const fetch = mockFetch((url, init) => {
      expect(url.pathname).toBe("/me/");
      expect((init.headers as Record<string, string>).Authorization).toBe("Bearer pasted-tok");
      return jsonResponse(200, ME);
    });
    const { runtime, stdout, stderr, store } = fakeRuntime({ stdin: stdinOf("pasted-tok\n"), fetch: fetch as unknown as typeof globalThis.fetch });
    // An earlier browser login: its refresh token and auth URL must go.
    store.hosts.set(API, { access_token: "old", token_type: "Bearer", refresh_token: "r", auth_url: "https://auth.nocal.app", scope: "notes:read" });
    expect(await main(["login", "--with-token"], runtime)).toBe(0);
    expect(JSON.parse(stdout.text)).toEqual({
      logged_in: true,
      api_url: API,
      user: { id: 42, login_email: "ada@example.com", email: "ada@example.com", first_name: "Ada", last_name: "Lovelace" },
    });
    expect(store.hosts.get(API)).toEqual({
      access_token: "pasted-tok",
      token_type: "Bearer",
      login_method: "with_token",
      user: { id: 42, login_email: "ada@example.com" },
    });
    expect(stderr.text).toContain("does not refresh");
    expect(stderr.text).toContain("not limited by OAuth scopes");
  });

  it("saves nothing when the API rejects the token (exit 3)", async () => {
    const fetch = mockFetch(() => jsonResponse(401, { detail: "Invalid token." }));
    const { runtime, stderr, store } = fakeRuntime({ stdin: stdinOf("bad"), fetch: fetch as unknown as typeof globalThis.fetch });
    expect(await main(["login", "--with-token"], runtime)).toBe(3);
    expect(JSON.parse(stderr.text).error).toMatchObject({ code: "auth_failed", status: 401 });
    expect(store.hosts.size).toBe(0);
  });

  it("saves nothing when the API cannot be reached (exit 5)", async () => {
    const fetch = mockFetch(() => {
      throw new TypeError("fetch failed");
    });
    const { runtime, store } = fakeRuntime({ stdin: stdinOf("tok"), fetch: fetch as unknown as typeof globalThis.fetch });
    expect(await main(["login", "--with-token"], runtime)).toBe(5);
    expect(store.hosts.size).toBe(0);
  });

  it("saves a token that cannot read the account, with user null and a note", async () => {
    const fetch = mockFetch(() => jsonResponse(403, { detail: "Missing required scope: account:read" }));
    const { runtime, stdout, stderr, store } = fakeRuntime({ stdin: stdinOf("tok"), fetch: fetch as unknown as typeof globalThis.fetch });
    expect(await main(["login", "--with-token"], runtime)).toBe(0);
    expect(JSON.parse(stdout.text).user).toBeNull();
    expect(stderr.text).toContain("could not load the account");
    expect(store.hosts.get(API)?.access_token).toBe("tok");
  });

  it("exits 2 on empty stdin or more than one word", async () => {
    for (const text of ["", "  \n", "two words", "a\nb"]) {
      const { runtime, stderr } = fakeRuntime({ stdin: stdinOf(text) });
      expect(await main(["login", "--with-token"], runtime)).toBe(2);
      expect(JSON.parse(stderr.text).error.code).toBe("usage");
    }
  });

  it("prints the profile on a terminal", async () => {
    const fetch = mockFetch(() => jsonResponse(200, ME));
    const { runtime, stdout } = fakeRuntime({ tty: true, stdin: stdinOf("tok"), fetch: fetch as unknown as typeof globalThis.fetch });
    expect(await main(["login", "--with-token", "--profile", "work"], runtime)).toBe(0);
    expect(stdout.text).toBe(`Logged in to ${API} as Ada Lovelace <ada@example.com> (profile work)\n`);
  });

  it("says which API checks the token when it is not the default", async () => {
    const fetch = mockFetch(() => jsonResponse(200, ME));
    const { runtime, stderr } = fakeRuntime({
      env: { NOCAL_API_URL: "http://localhost:9999" },
      stdin: stdinOf("tok"),
      fetch: fetch as unknown as typeof globalThis.fetch,
    });
    expect(await main(["login", "--with-token"], runtime)).toBe(0);
    expect(stderr.text).toContain("Checking the token with http://localhost:9999");

    const other = fakeRuntime({ stdin: stdinOf("tok"), fetch: mockFetch(() => jsonResponse(200, ME)) as unknown as typeof globalThis.fetch });
    expect(await main(["login", "--with-token"], other.runtime)).toBe(0);
    expect(other.stderr.text).not.toContain("Checking the token");
  });

  it("help says an older CLI's logout revokes a pasted token", async () => {
    const { runtime, stdout } = fakeRuntime();
    await main(["login", "--help"], runtime);
    expect(stdout.text).toContain("nocal 0.1.0 does not know a pasted token");
  });

  it("a browser login after --with-token clears login_method, so logout revokes", async () => {
    const revoked: string[] = [];
    const fetch = mockFetch((url, init) => {
      if (url.pathname === "/oauth/token/") {
        return jsonResponse(200, { access_token: "acc", refresh_token: "ref", expires_in: 1800, token_type: "Bearer" });
      }
      if (url.pathname === "/oauth/revoke_token/") {
        revoked.push(new URLSearchParams(init.body as string).get("token")!);
        return new Response(null, { status: 200 });
      }
      return jsonResponse(200, ME);
    });
    const { runtime, store } = fakeRuntime({
      stdin: stdinOf("pasted"),
      fetch: fetch as unknown as typeof globalThis.fetch,
      openBrowser: async (url) => {
        const authorize = new URL(url);
        const redirect = new URL(authorize.searchParams.get("redirect_uri")!);
        redirect.searchParams.set("code", "c");
        redirect.searchParams.set("state", authorize.searchParams.get("state")!);
        setTimeout(() => void globalThis.fetch(redirect), 0);
        return true;
      },
    });
    expect(await main(["login", "--with-token"], runtime)).toBe(0);
    expect(store.hosts.get(API)?.login_method).toBe("with_token");
    expect(await main(["login"], runtime)).toBe(0);
    expect(store.hosts.get(API)).not.toHaveProperty("login_method");
    expect(await main(["logout"], runtime)).toBe(0);
    expect(revoked).toEqual(["ref"]);
    expect(store.hosts.size).toBe(0);
  });

  it("logout forgets a pasted token without revoking it", async () => {
    const fetch = mockFetch(() => {
      throw new Error("must not call the auth server");
    });
    const { runtime, stdout, store } = fakeRuntime({ fetch: fetch as unknown as typeof globalThis.fetch });
    store.hosts.set(API, { access_token: "tok", token_type: "Bearer", login_method: "with_token" });
    expect(await main(["logout"], runtime)).toBe(0);
    expect(JSON.parse(stdout.text)).toEqual({ logged_out: true, revoked: false, api_url: API });
    expect(fetch).not.toHaveBeenCalled();
  });
});
