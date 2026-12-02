import { EventEmitter } from "node:events";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { FileTokenStore } from "../src/auth/store.js";
import { Readable } from "node:stream";
import { describe, expect, it } from "vitest";
import { commanderMessage, main } from "../src/cli.js";
import type { CommandModule } from "../src/commands/types.js";
import { exitQuietlyOnBrokenPipe } from "../src/context.js";
import { VERSION, userAgent } from "../src/version.js";
import { API, AUTH, fakeRuntime, jsonResponse, mockFetch } from "./helpers.js";

const ME = {
  id: 42,
  email: "ada@example.com",
  login_email: "ada@example.com",
  first_name: "Ada",
  last_name: "Lovelace",
  calendar_accounts: [],
};

const loggedIn = { access_token: "tok", refresh_token: "ref", token_type: "Bearer", expires_at: 10_000_000 };

describe("exit codes and global behavior", () => {
  it("--version prints the bare version and exits 0", async () => {
    const { runtime, stdout } = fakeRuntime();
    expect(await main(["--version"], runtime)).toBe(0);
    expect(stdout.text).toBe(`${VERSION}\n`);
  });

  it("help and no arguments exit 0", async () => {
    const a = fakeRuntime();
    expect(await main(["help"], a.runtime)).toBe(0);
    expect(a.stdout.text).toMatch(/Usage: nocal/);
    const b = fakeRuntime();
    expect(await main([], b.runtime)).toBe(0);
    expect(b.stdout.text).toMatch(/Usage: nocal/);
  });

  it("an unknown command exits 2 with a JSON error on stderr", async () => {
    const { runtime, stdout, stderr } = fakeRuntime();
    expect(await main(["frobnicate"], runtime)).toBe(2);
    expect(stdout.text).toBe("");
    expect(JSON.parse(stderr.text).error.code).toBe("usage");
  });

  it("an unknown flag exits 2 with a capitalized one-line message", async () => {
    const { runtime, stderr } = fakeRuntime();
    expect(await main(["whoami", "--nope"], runtime)).toBe(2);
    const message = JSON.parse(stderr.text).error.message as string;
    expect(message).toMatch(/^Unknown option '--nope'/);
    expect(message).not.toMatch(/\n/);
  });

  it("joins Commander's multi-line messages into one line", () => {
    expect(commanderMessage("error: unknown command 'whoam'\n(Did you mean whoami?)")).toBe(
      "Unknown command 'whoam' (Did you mean whoami?)",
    );
  });

  it("drops -v; only --version prints the version", async () => {
    const { runtime, stderr } = fakeRuntime();
    expect(await main(["-v"], runtime)).toBe(2);
    expect(JSON.parse(stderr.text).error.code).toBe("usage");
  });

  it("`nocal help help` shows help", async () => {
    const { runtime, stdout } = fakeRuntime();
    expect(await main(["help", "help"], runtime)).toBe(0);
    expect(stdout.text).toMatch(/Usage: nocal/);
  });

  it("capitalizes option descriptions", async () => {
    const { runtime, stdout } = fakeRuntime();
    expect(await main(["api", "--help"], runtime)).toBe(0);
    for (const line of stdout.text.split("\n").filter((l) => /^\s+-/.test(l))) {
      const description = line.trim().split(/\s{2,}/)[1];
      if (description) expect(description[0]).toBe(description[0]!.toUpperCase());
    }
  });

  it("describes the help command", async () => {
    const { runtime, stdout } = fakeRuntime();
    expect(await main(["--help"], runtime)).toBe(0);
    expect(stdout.text).toMatch(/help \[command\]\s+Show help for a command/);
  });

  it.each([[["--json"]], [["--api-url", "https://api.nocal.app"]], [["help", "bogus"]]])(
    "%j prints a real usage error, never (outputHelp), and exits 2",
    async (argv) => {
      const { runtime, stdout, stderr } = fakeRuntime();
      expect(await main(argv, runtime)).toBe(2);
      expect(stdout.text + stderr.text).not.toMatch(/outputHelp/);
      // JSON mode: the error is the only thing on stderr.
      const error = JSON.parse(stderr.text).error;
      expect(error.code).toBe("usage");
      expect(error.message).toMatch(argv[0] === "help" ? /^Unknown command "bogus"/ : /^Pass a command\. Run `nocal --help` to see them\.$/);
    },
  );

  it("prints help and the usage message on a terminal", async () => {
    const { runtime, stderr } = fakeRuntime({ tty: true });
    expect(await main(["--api-url", "https://api.nocal.app"], runtime)).toBe(2);
    expect(stderr.text).toMatch(/Usage: nocal/);
    expect(stderr.text).toMatch(/error: Pass a command\. Run `nocal --help` to see them\.\n$/);
    expect(stderr.text).not.toMatch(/outputHelp/);
  });

  it("a bare command group prints a usage error naming the group", async () => {
    const group: CommandModule = (program) => {
      const notes = program.command("notes").description("Work with notes");
      notes.command("list").action(() => undefined);
    };
    const { runtime, stdout, stderr } = fakeRuntime();
    expect(await main(["notes"], runtime, { modules: [group] })).toBe(2);
    expect(stdout.text + stderr.text).not.toMatch(/outputHelp/);
    expect(JSON.parse(stderr.text).error.message).toBe("Pass a command. Run `nocal notes --help` to see them.");
  });

  it("maps a request timeout (NOCAL_TIMEOUT) to exit 5", async () => {
    const fetch = mockFetch(
      (_url, init) =>
        new Promise<Response>((_resolve, reject) => init.signal?.addEventListener("abort", () => reject(init.signal!.reason))),
    );
    const { runtime, stderr } = fakeRuntime({
      env: { NOCAL_TOKEN: "t", NOCAL_TIMEOUT: "0.02" },
      fetch: fetch as unknown as typeof globalThis.fetch,
    });
    expect(await main(["whoami"], runtime)).toBe(5);
    expect(JSON.parse(stderr.text).error.code).toBe("network_error");
  });

  it("refuses a plain-http API URL on a non-loopback host", async () => {
    const { runtime } = fakeRuntime({ env: { NOCAL_TOKEN: "t" } });
    expect(await main(["whoami", "--api-url", "http://api.example"], runtime)).toBe(2);
  });

  it("not logged in exits 3 with the README's error object (no status)", async () => {
    const { runtime, stderr } = fakeRuntime();
    expect(await main(["whoami"], runtime)).toBe(3);
    expect(JSON.parse(stderr.text)).toEqual({
      error: {
        code: "auth_required",
        message: "Not logged in to https://api.nocal.app. Run `nocal login`, or set NOCAL_TOKEN.",
      },
    });
  });

  it("a bad --api-url exits 2", async () => {
    const { runtime } = fakeRuntime();
    expect(await main(["whoami", "--api-url", "ftp://x"], runtime)).toBe(2);
  });

  it("sends the User-Agent with the CLI and Node versions", () => {
    expect(userAgent("linux", "20.11.0")).toBe(`nocal-cli/${VERSION} (linux; node 20.11.0)`);
  });
});

describe("nocal whoami", () => {
  it("prints the curated user as JSON when piped", async () => {
    const fetch = mockFetch(() => jsonResponse(200, ME));
    const { runtime, stdout, store } = fakeRuntime({ fetch: fetch as unknown as typeof globalThis.fetch });
    store.hosts.set(API, loggedIn);
    expect(await main(["whoami"], runtime)).toBe(0);
    expect(JSON.parse(stdout.text)).toEqual({
      user: { id: 42, login_email: "ada@example.com", email: "ada@example.com", first_name: "Ada", last_name: "Lovelace" },
      api_url: API,
    });
  });

  it("prints human text on a terminal", async () => {
    const fetch = mockFetch(() => jsonResponse(200, ME));
    const { runtime, stdout, store } = fakeRuntime({ tty: true, fetch: fetch as unknown as typeof globalThis.fetch });
    store.hosts.set(API, loggedIn);
    expect(await main(["whoami"], runtime)).toBe(0);
    expect(stdout.text).toBe(`Logged in to ${API} as Ada Lovelace <ada@example.com>\n`);
  });

  it("prints null for missing names, as the API does", async () => {
    const fetch = mockFetch(() => jsonResponse(200, { ...ME, first_name: null, last_name: undefined }));
    const { runtime, stdout, store } = fakeRuntime({ fetch: fetch as unknown as typeof globalThis.fetch });
    store.hosts.set(API, loggedIn);
    expect(await main(["whoami"], runtime)).toBe(0);
    expect(JSON.parse(stdout.text).user).toMatchObject({ first_name: null, last_name: null });
  });

  it("ignores NOCAL_TOKEN for an API given with --api-url, and says so", async () => {
    const fetch = mockFetch(() => jsonResponse(200, ME));
    const { runtime, stderr } = fakeRuntime({ env: { NOCAL_TOKEN: "ci-token" }, fetch: fetch as unknown as typeof globalThis.fetch });
    expect(await main(["whoami", "--api-url", "https://other.example"], runtime)).toBe(3);
    expect(fetch).not.toHaveBeenCalled();
    expect(JSON.parse(stderr.text).error).toEqual({
      code: "auth_required",
      message:
        "Not logged in to https://other.example. NOCAL_TOKEN is ignored with --api-url or a profile api_url. Set NOCAL_API_URL instead, or run `nocal login`.",
    });
  });

  it("logout and login print the ignored-NOCAL_TOKEN note with --api-url", async () => {
    const note = "Note: NOCAL_TOKEN is ignored with --api-url or a profile api_url. Set NOCAL_API_URL instead, or run `nocal login`.\n";
    const a = fakeRuntime({ env: { NOCAL_TOKEN: "t" } });
    expect(await main(["logout", "--api-url", "https://other.example"], a.runtime)).toBe(0);
    expect(a.stderr.text).toBe(note);

    const b = fakeRuntime({
      env: { NOCAL_TOKEN: "t" },
      openBrowser: async (url) => {
        playBrowser(url, { error: "access_denied" });
        return true;
      },
    });
    expect(await main(["login", "--api-url", "https://other.example"], b.runtime)).toBe(3);
    expect(b.stderr.text.startsWith(note)).toBe(true);
  });

  it("uses NOCAL_TOKEN with NOCAL_API_URL", async () => {
    const fetch = mockFetch(() => jsonResponse(200, ME));
    const { runtime } = fakeRuntime({
      env: { NOCAL_TOKEN: "ci-token", NOCAL_API_URL: "http://localhost:8000/" },
      fetch: fetch as unknown as typeof globalThis.fetch,
    });
    expect(await main(["whoami"], runtime)).toBe(0);
    const [url, init] = fetch.mock.calls[0]!;
    expect(String(url)).toBe("http://localhost:8000/me/");
    expect((init!.headers as Record<string, string>).Authorization).toBe("Bearer ci-token");
  });
});

describe("nocal api", () => {
  it("prints the body and exits 0", async () => {
    const fetch = mockFetch((url) => jsonResponse(200, { q: url.searchParams.get("q") }));
    const { runtime, stdout } = fakeRuntime({ env: { NOCAL_TOKEN: "t" }, fetch: fetch as unknown as typeof globalThis.fetch });
    expect(await main(["api", "get", "/notes/search/", "-F", "q=hi"], runtime)).toBe(0);
    expect(JSON.parse(stdout.text)).toEqual({ q: "hi" });
  });

  it("sends a JSON body built from fields", async () => {
    const fetch = mockFetch((_url, init) => jsonResponse(201, JSON.parse(init.body as string)));
    const { runtime, stdout } = fakeRuntime({ env: { NOCAL_TOKEN: "t" }, fetch: fetch as unknown as typeof globalThis.fetch });
    expect(await main(["api", "POST", "/notes/", "-f", "title=Plan", "-F", "pinned=true"], runtime)).toBe(0);
    expect(JSON.parse(stdout.text)).toEqual({ title: "Plan", pinned: true });
    expect((fetch.mock.calls[0]![1]!.headers as Record<string, string>)["Content-Type"]).toBe("application/json");
  });

  it("reads the body from stdin with --input -", async () => {
    const fetch = mockFetch((_url, init) => jsonResponse(200, { got: init.body }));
    const { runtime, stdout } = fakeRuntime({
      env: { NOCAL_TOKEN: "t" },
      stdin: Readable.from([Buffer.from('{"title":"From stdin"}')]),
      fetch: fetch as unknown as typeof globalThis.fetch,
    });
    expect(await main(["api", "POST", "/notes/", "--input", "-"], runtime)).toBe(0);
    expect(JSON.parse(stdout.text)).toEqual({ got: '{"title":"From stdin"}' });
  });

  it("prints the error body to stdout, the error to stderr, and exits 4", async () => {
    const fetch = mockFetch(() => jsonResponse(404, { detail: "Not found." }));
    const { runtime, stdout, stderr } = fakeRuntime({ env: { NOCAL_TOKEN: "t" }, fetch: fetch as unknown as typeof globalThis.fetch });
    expect(await main(["api", "GET", "/nope/"], runtime)).toBe(4);
    expect(JSON.parse(stdout.text)).toEqual({ detail: "Not found." });
    expect(JSON.parse(stderr.text).error).toEqual({
      code: "api_error",
      message: "HTTP 404: Not found.",
      status: 404,
      details: { detail: "Not found." },
    });
  });

  it("builds the error message from a DRF field error", async () => {
    const body = { title: ["This field is required."] };
    const fetch = mockFetch(() => jsonResponse(400, body));
    const { runtime, stderr } = fakeRuntime({ env: { NOCAL_TOKEN: "t" }, fetch: fetch as unknown as typeof globalThis.fetch });
    expect(await main(["api", "POST", "/notes/"], runtime)).toBe(4);
    expect(JSON.parse(stderr.text).error).toEqual({
      code: "api_error",
      message: "HTTP 400: title: This field is required.",
      status: 400,
      details: body,
    });
  });

  it("refuses a path that would send the token to another host (exit 2)", async () => {
    const fetch = mockFetch(() => jsonResponse(200, {}));
    const { runtime } = fakeRuntime({ env: { NOCAL_TOKEN: "t" }, fetch: fetch as unknown as typeof globalThis.fetch });
    expect(await main(["api", "GET", "\\\\evil.com/x"], runtime)).toBe(2);
    expect(fetch).not.toHaveBeenCalled();
  });

  it("exits 3 on 401", async () => {
    const fetch = mockFetch(() => jsonResponse(401, { detail: "Invalid token." }));
    const { runtime } = fakeRuntime({ env: { NOCAL_TOKEN: "t" }, fetch: fetch as unknown as typeof globalThis.fetch });
    expect(await main(["api", "GET", "/me/"], runtime)).toBe(3);
  });

  it("exits 5 when the API cannot be reached", async () => {
    const fetch = mockFetch(() => {
      throw new TypeError("fetch failed");
    });
    const { runtime } = fakeRuntime({ env: { NOCAL_TOKEN: "t" }, fetch: fetch as unknown as typeof globalThis.fetch });
    expect(await main(["api", "GET", "/me/"], runtime)).toBe(5);
  });

  it("prints organization_required with the API body as details (exit 4)", async () => {
    const body = { error_code: "organization_required", message: "You are in more than one organization. Pass organization_id.", choices: [{ id: "o1", name: "Acme" }] };
    const fetch = mockFetch(() => jsonResponse(400, body));
    const { runtime, stdout, stderr } = fakeRuntime({ env: { NOCAL_TOKEN: "t" }, fetch: fetch as unknown as typeof globalThis.fetch });
    expect(await main(["api", "GET", "/agent/team/"], runtime)).toBe(4);
    expect(JSON.parse(stdout.text)).toEqual(body);
    expect(JSON.parse(stderr.text).error).toEqual({
      code: "organization_required",
      message:
        "HTTP 400: You are in more than one organization. Pass organization_id. Add -f organization_id=<id>, with an id from details.choices. Choices: o1 (Acme)",
      status: 400,
      details: body,
    });
  });

  it("prints insufficient_scope for a 403 missing scope (exit 4)", async () => {
    const body = { type: "client_error", errors: [{ code: "permission_denied", detail: "Missing required scope: agent:run", attr: null }] };
    const fetch = mockFetch(() => jsonResponse(403, body));
    const { runtime, stderr } = fakeRuntime({ env: { NOCAL_TOKEN: "t" }, fetch: fetch as unknown as typeof globalThis.fetch });
    expect(await main(["api", "GET", "/agent/proposals/"], runtime)).toBe(4);
    expect(JSON.parse(stderr.text).error).toMatchObject({ code: "insufficient_scope", status: 403, details: body });
  });

  it("removes control characters from an API message in human mode", async () => {
    const fetch = mockFetch(() => jsonResponse(404, { error_code: "x", message: "Gone\u001b[2J now" }));
    const { runtime, stderr } = fakeRuntime({ tty: true, env: { NOCAL_TOKEN: "t" }, fetch: fetch as unknown as typeof globalThis.fetch });
    expect(await main(["api", "GET", "/agent/runs/x/"], runtime)).toBe(4);
    expect(stderr.text).toBe("error: HTTP 404: Gone[2J now\n");
  });

  it("exits 2 on a bad method", async () => {
    const { runtime } = fakeRuntime({ env: { NOCAL_TOKEN: "t" } });
    expect(await main(["api", "TRACE", "/me/"], runtime)).toBe(2);
  });
});

/** Play the browser: hit the local callback server (127.0.0.1 only). */
function playBrowser(authorize: string, params: Record<string, string>) {
  const url = new URL(authorize);
  const redirect = new URL(url.searchParams.get("redirect_uri")!);
  for (const [key, value] of Object.entries(params)) redirect.searchParams.set(key, value);
  redirect.searchParams.set("state", url.searchParams.get("state")!);
  setTimeout(() => void globalThis.fetch(redirect), 0);
}

describe("broken pipes", () => {
  it("exits quietly with the current exit code on EPIPE", () => {
    const stdout = new EventEmitter();
    const exits: number[] = [];
    exitQuietlyOnBrokenPipe([stdout as never], (code) => exits.push(code), () => 4);
    stdout.emit("error", Object.assign(new Error("write EPIPE"), { code: "EPIPE" }));
    expect(exits).toEqual([4]);
    expect(() => stdout.emit("error", Object.assign(new Error("other"), { code: "EIO" }))).toThrow("other");
  });
});

describe("nocal login", () => {
  it("runs the PKCE flow through the loopback server and saves tokens", async () => {
    let authorizeUrl: URL | undefined;
    const fetch = mockFetch((url, init) => {
      if (url.pathname === "/oauth/token/") {
        const form = new URLSearchParams(init.body as string);
        expect(form.get("grant_type")).toBe("authorization_code");
        expect(form.get("client_id")).toBe("nocal-cli");
        expect(form.get("code")).toBe("the-code");
        expect(form.get("redirect_uri")).toBe(authorizeUrl!.searchParams.get("redirect_uri"));
        expect(form.get("code_verifier")).toMatch(/^[A-Za-z0-9_-]{43}$/);
        return jsonResponse(200, {
          access_token: "acc",
          refresh_token: "ref",
          expires_in: 1800,
          token_type: "Bearer",
          scope: "notes:read offline_access",
        });
      }
      return jsonResponse(200, ME);
    });
    const { runtime, stdout, store } = fakeRuntime({
      fetch: fetch as unknown as typeof globalThis.fetch,
      openBrowser: async (url) => {
        authorizeUrl = new URL(url);
        const redirect = new URL(authorizeUrl.searchParams.get("redirect_uri")!);
        redirect.searchParams.set("code", "the-code");
        redirect.searchParams.set("state", authorizeUrl.searchParams.get("state")!);
        // Play the browser: hit the local callback server (127.0.0.1 only).
        setTimeout(() => void globalThis.fetch(redirect), 0);
        return true;
      },
    });

    expect(await main(["login"], runtime)).toBe(0);
    expect(authorizeUrl!.origin + authorizeUrl!.pathname).toBe(`${AUTH}/oauth/authorize/`);
    expect(authorizeUrl!.searchParams.get("code_challenge_method")).toBe("S256");
    expect(authorizeUrl!.searchParams.get("redirect_uri")).toMatch(/^http:\/\/127\.0\.0\.1:\d+\/callback$/);
    // No scope: the auth server grants its cap for nocal-cli.
    expect(authorizeUrl!.searchParams.has("scope")).toBe(false);
    expect(await store.get(API)).toEqual({
      access_token: "acc",
      refresh_token: "ref",
      token_type: "Bearer",
      expires_at: 1_000_000 + 1800 * 1000,
      scope: "notes:read offline_access",
      auth_url: AUTH,
      user: { id: 42, login_email: "ada@example.com" },
    });
    expect(JSON.parse(stdout.text)).toMatchObject({ logged_in: true, api_url: API, user: { id: 42 } });
  });

  it("loads the account with the new token even when NOCAL_TOKEN is set", async () => {
    const fetch = mockFetch((url, init) => {
      if (url.pathname === "/oauth/token/") return jsonResponse(200, { access_token: "acc", refresh_token: "ref" });
      expect((init.headers as Record<string, string>).Authorization).toBe("Bearer acc");
      return jsonResponse(200, ME);
    });
    const { runtime, stdout, store } = fakeRuntime({
      env: { NOCAL_TOKEN: "env-token" },
      fetch: fetch as unknown as typeof globalThis.fetch,
      openBrowser: async (url) => {
        playBrowser(url, { code: "c" });
        return true;
      },
    });
    expect(await main(["login"], runtime)).toBe(0);
    expect(JSON.parse(stdout.text).user).toMatchObject({ id: 42 });
    expect((await store.get(API))?.user).toEqual({ id: 42, login_email: "ada@example.com" });
  });

  it("exits 3 when the user denies access", async () => {
    const { runtime, stderr, store } = fakeRuntime({
      openBrowser: async (url) => {
        const authorize = new URL(url);
        const redirect = new URL(authorize.searchParams.get("redirect_uri")!);
        redirect.searchParams.set("error", "access_denied");
        redirect.searchParams.set("state", authorize.searchParams.get("state")!);
        setTimeout(() => void globalThis.fetch(redirect), 0);
        return true;
      },
    });
    expect(await main(["login"], runtime)).toBe(3);
    expect(stderr.text).toMatch(/canceled in the browser/);
    expect(store.hosts.size).toBe(0);
  });
});

describe("a credentials file from a newer CLI", () => {
  async function newerStore() {
    const dir = await mkdtemp(join(tmpdir(), "nocal-cli-v2-"));
    const file = join(dir, "credentials.json");
    await writeFile(file, JSON.stringify({ version: 2, hosts: { [API]: { ...loggedIn, expires_at: 0 } } }));
    return { store: new FileTokenStore(file), file, dir };
  }

  it("refresh sends no token request", async () => {
    const { store, dir } = await newerStore();
    const fetch = mockFetch((url) => (url.pathname === "/oauth/token/" ? jsonResponse(200, { access_token: "x" }) : jsonResponse(200, ME)));
    const { runtime, stderr } = fakeRuntime({ tokenStore: store, fetch: fetch as unknown as typeof globalThis.fetch });
    expect(await main(["whoami"], runtime)).toBe(1);
    expect(JSON.parse(stderr.text).error.message).toMatch(/Upgrade nocal/);
    expect(fetch.mock.calls.some(([url]) => String(url).includes("/oauth/"))).toBe(false);
    await rm(dir, { recursive: true, force: true });
  });

  it("logout does not revoke", async () => {
    const { store, dir } = await newerStore();
    const fetch = mockFetch(() => new Response(null, { status: 200 }));
    const { runtime } = fakeRuntime({ tokenStore: store, fetch: fetch as unknown as typeof globalThis.fetch });
    expect(await main(["logout"], runtime)).toBe(1);
    expect(fetch).not.toHaveBeenCalled();
    await rm(dir, { recursive: true, force: true });
  });

  it("login stops before opening the browser", async () => {
    const { store, dir } = await newerStore();
    let opened = false;
    const { runtime } = fakeRuntime({
      tokenStore: store,
      openBrowser: async () => {
        opened = true;
        return true;
      },
    });
    expect(await main(["login"], runtime)).toBe(1);
    expect(opened).toBe(false);
    await rm(dir, { recursive: true, force: true });
  });
});

describe("nocal logout", () => {
  it("revokes a legacy login (no auth_url) at the default auth server, not NOCAL_AUTH_URL", async () => {
    const fetch = mockFetch((url) => {
      expect(url.origin).toBe(AUTH);
      return new Response(null, { status: 200 });
    });
    const { runtime, store } = fakeRuntime({
      env: { NOCAL_AUTH_URL: "https://evil.example" },
      fetch: fetch as unknown as typeof globalThis.fetch,
    });
    store.hosts.set(API, loggedIn);
    expect(await main(["logout"], runtime)).toBe(0);
    expect(fetch).toHaveBeenCalledTimes(1);
  });

  it("revokes at the saved auth_url, not a changed NOCAL_AUTH_URL", async () => {
    const fetch = mockFetch((url) => {
      expect(url.origin).toBe(AUTH);
      return new Response(null, { status: 200 });
    });
    const { runtime, stdout, store } = fakeRuntime({
      env: { NOCAL_AUTH_URL: "https://evil.example" },
      fetch: fetch as unknown as typeof globalThis.fetch,
    });
    store.hosts.set(API, { ...loggedIn, auth_url: AUTH });
    expect(await main(["logout"], runtime)).toBe(0);
    expect(fetch).toHaveBeenCalledTimes(1);
    expect(JSON.parse(stdout.text)).toMatchObject({ logged_out: true, revoked: true });
  });

  it("refreshes at the saved auth_url, not a changed NOCAL_AUTH_URL", async () => {
    const tokenHosts: string[] = [];
    const fetch = mockFetch((url, init) => {
      if (url.pathname === "/oauth/token/") {
        tokenHosts.push(url.origin);
        return jsonResponse(200, { access_token: "fresh", refresh_token: "ref2", expires_in: 1800 });
      }
      return (init.headers as Record<string, string>).Authorization === "Bearer fresh"
        ? jsonResponse(200, ME)
        : jsonResponse(401, {});
    });
    const { runtime, store } = fakeRuntime({
      env: { NOCAL_AUTH_URL: "https://evil.example" },
      fetch: fetch as unknown as typeof globalThis.fetch,
    });
    store.hosts.set(API, { ...loggedIn, auth_url: AUTH });
    expect(await main(["whoami"], runtime)).toBe(0);
    expect(tokenHosts).toEqual([AUTH]);
  });

  it("revokes the refresh token and deletes the saved login", async () => {
    const fetch = mockFetch((url, init) => {
      expect(url.href).toBe(`${AUTH}/oauth/revoke_token/`);
      expect(new URLSearchParams(init.body as string).get("token")).toBe("ref");
      return new Response(null, { status: 200 });
    });
    const { runtime, stdout, store } = fakeRuntime({ fetch: fetch as unknown as typeof globalThis.fetch });
    store.hosts.set(API, loggedIn);
    expect(await main(["logout"], runtime)).toBe(0);
    expect(JSON.parse(stdout.text)).toEqual({ logged_out: true, revoked: true, api_url: API });
    expect(store.hosts.size).toBe(0);
  });

  it("still logs out when revoke fails", async () => {
    const fetch = mockFetch(() => {
      throw new TypeError("fetch failed");
    });
    const { runtime, stdout, store } = fakeRuntime({ fetch: fetch as unknown as typeof globalThis.fetch });
    store.hosts.set(API, loggedIn);
    expect(await main(["logout"], runtime)).toBe(0);
    expect(JSON.parse(stdout.text)).toMatchObject({ logged_out: true, revoked: false });
  });

  it("succeeds when not logged in", async () => {
    const { runtime, stdout } = fakeRuntime();
    expect(await main(["logout"], runtime)).toBe(0);
    expect(JSON.parse(stdout.text)).toEqual({ logged_out: false, revoked: false, api_url: API });
  });
});
