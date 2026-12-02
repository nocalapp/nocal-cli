import { mkdtemp, readdir, readFile, rm, stat, utimes, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { FileTokenStore } from "../src/auth/store.js";
import { main } from "../src/cli.js";
import { ConfigFile, profileFromArgv, resolveProfileName } from "../src/config-file.js";
import { normalizeBaseUrl, requestTimeoutMs, resolveEndpoints } from "../src/config.js";
import { resolveOutputMode } from "../src/output.js";
import { API, fakeRuntime, jsonResponse, mockFetch } from "./helpers.js";

let dir: string;
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "nocal-cli-config-"));
});
afterEach(async () => {
  await rm(dir, { recursive: true, force: true });
});

/** A runtime that uses real files in `dir` (config.json and credentials.json). */
function fileRuntime(env: Record<string, string> = {}, overrides: Parameters<typeof fakeRuntime>[0] = {}) {
  return fakeRuntime({ env: { NOCAL_CONFIG_DIR: dir, ...env }, tokenStore: undefined, configFile: undefined, ...overrides });
}

const ME = { id: 42, email: "ada@example.com", login_email: "ada@example.com", first_name: "Ada", last_name: null, calendar_accounts: [] };

describe("nocal config", () => {
  it("set, get, list and unset a value in the default profile", async () => {
    let r = fileRuntime();
    expect(await main(["config", "set", "output", "json"], r.runtime)).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({ profile: "default", key: "output", value: "json" });

    r = fileRuntime();
    expect(await main(["config", "get", "output"], r.runtime)).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({ profile: "default", key: "output", value: "json" });

    r = fileRuntime();
    expect(await main(["config", "list"], r.runtime)).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({
      profile: "default",
      values: { api_url: null, output: "json", org: null, timeout: null },
    });

    const file = join(dir, "config.json");
    expect(JSON.parse(await readFile(file, "utf8"))).toEqual({ version: 1, profiles: { default: { output: "json" } } });
    if (process.platform !== "win32") expect((await stat(file)).mode & 0o777).toBe(0o600);

    r = fileRuntime();
    expect(await main(["config", "unset", "output"], r.runtime)).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({ profile: "default", key: "output", value: null });
    await expect(stat(file)).rejects.toThrow();
  });

  it("checks and normalizes values", async () => {
    let r = fileRuntime();
    expect(await main(["config", "set", "timeout", "2.5"], r.runtime)).toBe(0);
    expect(JSON.parse(r.stdout.text).value).toBe(2.5);
    r = fileRuntime();
    expect(await main(["config", "set", "api_url", "http://localhost:8000/"], r.runtime)).toBe(0);
    expect(JSON.parse(r.stdout.text).value).toBe("http://localhost:8000");
    for (const [key, value] of [
      ["timeout", "0"],
      ["timeout", "0.0001"],
      ["timeout", "2147484"],
      ["output", "xml"],
      ["api_url", "http://api.example"],
      ["org", " "],
    ]) {
      r = fileRuntime();
      expect(await main(["config", "set", key!, value!], r.runtime)).toBe(2);
      expect(JSON.parse(r.stderr.text).error.code).toBe("usage");
    }
  });

  it("exits 2 on an unknown key", async () => {
    for (const args of [["get", "colour"], ["set", "colour", "red"], ["unset", "colour"]]) {
      const r = fileRuntime();
      expect(await main(["config", ...args], r.runtime)).toBe(2);
      expect(JSON.parse(r.stderr.text).error.code).toBe("usage");
    }
  });

  it("keeps profiles apart and keeps unknown keys", async () => {
    await writeFile(join(dir, "config.json"), JSON.stringify({ version: 1, future: true, profiles: { default: { org: "7", extra: 1 } } }));
    let r = fileRuntime();
    expect(await main(["config", "set", "org", "9", "--profile", "work"], r.runtime)).toBe(0);
    r = fileRuntime({ NOCAL_PROFILE: "work" });
    expect(await main(["config", "get", "org"], r.runtime)).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({ profile: "work", key: "org", value: "9" });
    r = fileRuntime();
    expect(await main(["config", "get", "org"], r.runtime)).toBe(0);
    expect(JSON.parse(r.stdout.text).value).toBe("7");
    const saved = JSON.parse(await readFile(join(dir, "config.json"), "utf8"));
    expect(saved).toEqual({ version: 1, future: true, profiles: { default: { org: "7", extra: 1 }, work: { org: "9" } } });
  });

  it("prints text on a terminal", async () => {
    let r = fileRuntime({}, { tty: true });
    expect(await main(["config", "list"], r.runtime)).toBe(0);
    expect(r.stdout.text).toBe("No settings in profile default.\n");
    r = fileRuntime({}, { tty: true });
    expect(await main(["config", "set", "org", "5"], r.runtime)).toBe(0);
    expect(r.stdout.text).toBe("Set org to 5 in profile default.\n");
    r = fileRuntime({}, { tty: true });
    expect(await main(["config", "list"], r.runtime)).toBe(0);
    expect(r.stdout.text).toBe("org=5\n");
  });

  it("notes when an environment variable wins over the new value", async () => {
    const r = fileRuntime({ NOCAL_TIMEOUT: "5" });
    expect(await main(["config", "set", "timeout", "60"], r.runtime)).toBe(0);
    expect(r.stderr.text).toContain("NOCAL_TIMEOUT is set");
  });

  it("can fix a bad saved value, and other commands name the file", async () => {
    await writeFile(join(dir, "config.json"), JSON.stringify({ version: 1, profiles: { default: { output: "xml", timeout: -1 } } }));
    let r = fileRuntime({ NOCAL_TOKEN: "t" });
    expect(await main(["whoami"], r.runtime)).toBe(2);
    expect(JSON.parse(r.stderr.text).error.message).toMatch(/(output|timeout) in profile default of .*config\.json/);
    r = fileRuntime();
    expect(await main(["config", "set", "timeout", "10"], r.runtime)).toBe(0);
  });

  it("refuses an invalid profile name", async () => {
    const r = fileRuntime();
    expect(await main(["config", "list", "--profile", "../x"], r.runtime)).toBe(2);
    expect(() => resolveProfileName(undefined, { NOCAL_PROFILE: "a b" })).toThrow(/NOCAL_PROFILE/);
    expect(resolveProfileName(undefined, {})).toBe("default");
    expect(resolveProfileName("work", { NOCAL_PROFILE: "home" })).toBe("work");
  });

  it("does not treat Object.prototype names as saved profiles", () => {
    const file = new ConfigFile(join(dir, "config.json"));
    expect(file.profile("constructor", normalizeBaseUrl)).toEqual({});
  });

  it("refuses to change a file from a newer CLI", async () => {
    await writeFile(join(dir, "config.json"), JSON.stringify({ version: 2, profiles: {} }));
    const r = fileRuntime();
    expect(await main(["config", "set", "org", "1"], r.runtime)).toBe(1);
    expect(r.stderr.text).toContain("newer nocal CLI");
  });
});

describe("settings precedence", () => {
  it("api_url: flag, then NOCAL_API_URL, then config, then default", () => {
    const config = "https://config.example";
    expect(resolveEndpoints({ env: {}, apiUrlConfig: config }).apiUrl).toBe(config);
    expect(resolveEndpoints({ env: {}, apiUrlConfig: config }).authUrl).toBe(config);
    expect(resolveEndpoints({ env: { NOCAL_API_URL: "https://env.example" }, apiUrlConfig: config }).apiUrl).toBe("https://env.example");
    expect(resolveEndpoints({ apiUrlFlag: "https://flag.example", env: {}, apiUrlConfig: config }).apiUrl).toBe("https://flag.example");
  });

  it("timeout: NOCAL_TIMEOUT, then config, then 30 seconds", () => {
    expect(requestTimeoutMs({}, 5)).toBe(5000);
    expect(requestTimeoutMs({ NOCAL_TIMEOUT: "2" }, 5)).toBe(2000);
    expect(requestTimeoutMs({})).toBe(30_000);
  });

  it("timeout: refuses values a Node.js timer cannot hold", () => {
    expect(requestTimeoutMs({ NOCAL_TIMEOUT: "0.001" })).toBe(1);
    expect(requestTimeoutMs({ NOCAL_TIMEOUT: "2147483.647" })).toBe(2_147_483_647);
    for (const raw of ["0", "0.0005", "2147484", "1e10", "-1", "abc"]) {
      expect(() => requestTimeoutMs({ NOCAL_TIMEOUT: raw })).toThrow(/NOCAL_TIMEOUT must be a number of seconds from 0.001 to 2147483.647/);
    }
  });

  it("a broken config.json does not stop a command when NOCAL_API_URL and NOCAL_TOKEN name the target", async () => {
    await writeFile(join(dir, "config.json"), "{not json");
    const fetch = mockFetch(() => jsonResponse(200, ME));
    let r = fileRuntime(
      { NOCAL_TOKEN: "t", NOCAL_API_URL: "http://localhost:9999" },
      { fetch: fetch as unknown as typeof globalThis.fetch },
    );
    expect(await main(["whoami"], r.runtime)).toBe(0);
    expect(String(fetch.mock.calls[0]![0])).toBe("http://localhost:9999/me/");
    // Without NOCAL_API_URL, the file may hold the API URL, so it must be read.
    r = fileRuntime({ NOCAL_TOKEN: "t" }, { fetch: fetch as unknown as typeof globalThis.fetch });
    expect(await main(["whoami"], r.runtime)).toBe(1);
    expect(JSON.parse(r.stderr.text).error.message).toContain("config file is not valid JSON");
  });

  it("output: --json, then config, then the terminal check", () => {
    expect(resolveOutputMode({ isTTY: true, preference: "json" })).toBe("json");
    expect(resolveOutputMode({ isTTY: false, preference: "text" })).toBe("human");
    expect(resolveOutputMode({ json: true, preference: "text" })).toBe("json");
    expect(resolveOutputMode({ isTTY: true, preference: "auto" })).toBe("human");
  });

  it("uses the profile's api_url, output and timeout for a request", async () => {
    await writeFile(
      join(dir, "config.json"),
      JSON.stringify({ version: 1, profiles: { staging: { api_url: "https://staging.example", output: "text" } } }),
    );
    const store = new FileTokenStore(join(dir, "credentials.json"), { profile: "staging" });
    await store.set("https://staging.example", { access_token: "stage-tok", token_type: "Bearer" });
    const fetch = mockFetch((url, init) => {
      expect(url.origin).toBe("https://staging.example");
      expect((init.headers as Record<string, string>).Authorization).toBe("Bearer stage-tok");
      return jsonResponse(200, ME);
    });
    const r = fileRuntime({}, { fetch: fetch as unknown as typeof globalThis.fetch });
    expect(await main(["whoami", "--profile", "staging"], r.runtime)).toBe(0);
    expect(r.stdout.text).toBe("Logged in to https://staging.example as Ada <ada@example.com>\n");
  });

  it("ignores NOCAL_TOKEN for a profile api_url on another API, and says how to log in", async () => {
    await writeFile(join(dir, "config.json"), JSON.stringify({ version: 1, profiles: { work: { api_url: "https://other.example" } } }));
    const r = fileRuntime({ NOCAL_TOKEN: "prod-token" });
    expect(await main(["whoami", "--profile", "work"], r.runtime)).toBe(3);
    expect(JSON.parse(r.stderr.text).error.message).toContain("NOCAL_TOKEN is ignored");
  });

  it("says which profile is not logged in", async () => {
    const r = fileRuntime();
    expect(await main(["whoami", "--profile", "work"], r.runtime)).toBe(3);
    expect(JSON.parse(r.stderr.text).error.message).toBe(
      `Not logged in to ${API} in profile work. Run \`nocal login --profile work\`, or set NOCAL_TOKEN.`,
    );
  });

  it("prints errors as text when the profile says output text", async () => {
    await writeFile(join(dir, "config.json"), JSON.stringify({ version: 1, profiles: { default: { output: "text" } } }));
    const r = fileRuntime();
    expect(await main(["nope"], r.runtime)).toBe(2);
    expect(r.stderr.text).toMatch(/^error: /);
  });

  it("team list uses the profile's org when --org is left out", async () => {
    await writeFile(join(dir, "config.json"), JSON.stringify({ version: 1, profiles: { default: { org: "12" } } }));
    const fetch = mockFetch((url) => {
      expect(url.searchParams.get("organization_id")).toBe("12");
      return jsonResponse(200, { organization: { id: 12, name: "Acme" }, members: [] });
    });
    const r = fileRuntime({ NOCAL_TOKEN: "t" }, { fetch: fetch as unknown as typeof globalThis.fetch });
    expect(await main(["team", "list"], r.runtime)).toBe(0);
    expect(fetch).toHaveBeenCalledOnce();
  });

  it("finds --profile in raw arguments", () => {
    expect(profileFromArgv(["x", "--profile", "work"])).toBe("work");
    expect(profileFromArgv(["--profile=home"])).toBe("home");
    expect(profileFromArgv(["--", "--profile", "x"])).toBeUndefined();
  });
});

describe("credentials per profile", () => {
  const tokens = { access_token: "a", token_type: "Bearer" };

  it("reads a file from an older CLI as the default profile, unchanged", async () => {
    const file = join(dir, "credentials.json");
    const original = { version: 1, hosts: { [API]: { ...tokens, refresh_token: "r" } } };
    await writeFile(file, JSON.stringify(original));
    expect(await new FileTokenStore(file).get(API)).toEqual(original.hosts[API]);
    expect(await new FileTokenStore(file, { profile: "default" }).get(API)).toEqual(original.hosts[API]);
    expect(await new FileTokenStore(file, { profile: "work" }).get(API)).toBeNull();
  });

  it("saves a named profile beside the default one, at format version 1", async () => {
    const file = join(dir, "credentials.json");
    await new FileTokenStore(file).set(API, tokens);
    await new FileTokenStore(file, { profile: "work" }).set(API, { ...tokens, access_token: "w" });
    const saved = JSON.parse(await readFile(file, "utf8"));
    expect(saved).toEqual({ version: 1, hosts: { [API]: tokens }, profiles: { work: { hosts: { [API]: { ...tokens, access_token: "w" } } } } });
    // Two accounts on one API.
    expect((await new FileTokenStore(file).get(API))?.access_token).toBe("a");
    expect((await new FileTokenStore(file, { profile: "work" }).get(API))?.access_token).toBe("w");
  });

  it("a default-profile write keeps the named profiles", async () => {
    const file = join(dir, "credentials.json");
    await new FileTokenStore(file, { profile: "work" }).set(API, tokens);
    await new FileTokenStore(file).set(API, { ...tokens, access_token: "d" });
    expect((await new FileTokenStore(file, { profile: "work" }).get(API))?.access_token).toBe("a");
  });

  it("nocal 0.1.0's read-then-write keeps the named profiles", async () => {
    // A copy of FileTokenStore.read() and set() in nocal 0.1.0: spread the
    // parsed file, default version and hosts, merge one entry, write it all.
    async function setLike010(path: string, apiUrl: string, next: Record<string, unknown>) {
      const file = JSON.parse(await readFile(path, "utf8")) as Record<string, unknown>;
      const data = {
        ...file,
        version: typeof file.version === "number" ? file.version : 1,
        hosts: typeof file.hosts === "object" && file.hosts !== null ? (file.hosts as Record<string, Record<string, unknown>>) : {},
      };
      if (data.version > 1) throw new Error("newer format");
      const merged: Record<string, unknown> = { ...data.hosts[apiUrl], ...next };
      for (const key of Object.keys(merged)) if (merged[key] === undefined) delete merged[key];
      data.hosts[apiUrl] = merged;
      await writeFile(path, `${JSON.stringify(data, null, 2)}\n`);
    }
    const file = join(dir, "credentials.json");
    await new FileTokenStore(file, { profile: "work" }).set(API, { ...tokens, access_token: "w" });
    await setLike010(file, API, { ...tokens, access_token: "old-cli", refresh_token: "r2" });
    const saved = JSON.parse(await readFile(file, "utf8"));
    expect(saved.profiles).toEqual({ work: { hosts: { [API]: { ...tokens, access_token: "w" } } } });
    expect((await new FileTokenStore(file, { profile: "work" }).get(API))?.access_token).toBe("w");
    expect((await new FileTokenStore(file).get(API))?.access_token).toBe("old-cli");
  });

  it("two writers on different profiles at once both keep their login", async () => {
    const file = join(dir, "credentials.json");
    const names = Array.from({ length: 8 }, (_, i) => `p${i}`);
    await Promise.all(names.map((name) => new FileTokenStore(file, { profile: name }).set(API, { ...tokens, access_token: name })));
    for (const name of names) {
      expect((await new FileTokenStore(file, { profile: name }).get(API))?.access_token).toBe(name);
    }
    await expect(stat(`${file}.lock`)).rejects.toThrow();
  });

  it("many writers take over one stale lock without losing a login", async () => {
    const file = join(dir, "credentials.json");
    const lock = `${file}.lock`;
    await writeFile(lock, "1");
    const old = new Date(Date.now() - 60_000);
    await utimes(lock, old, old);
    const names = Array.from({ length: 8 }, (_, i) => `p${i}`);
    await Promise.all(names.map((name) => new FileTokenStore(file, { profile: name }).set(API, { ...tokens, access_token: name })));
    for (const name of names) {
      expect((await new FileTokenStore(file, { profile: name }).get(API))?.access_token).toBe(name);
    }
    await expect(stat(lock)).rejects.toThrow();
    expect((await readdir(dir)).filter((f) => f.includes(".lock"))).toEqual([]);
  });

  it("takes over a stale lock and waits for a live one", async () => {
    const file = join(dir, "credentials.json");
    const lock = `${file}.lock`;
    await writeFile(lock, "1");
    const old = new Date(Date.now() - 60_000);
    await utimes(lock, old, old);
    await new FileTokenStore(file).set(API, tokens);
    expect((await new FileTokenStore(file).get(API))?.access_token).toBe("a");

    await writeFile(lock, "1");
    let clock = 0;
    const store = new FileTokenStore(file, { lock: { waitMs: 50, sleep: async () => void (clock += 20), now: () => clock } });
    await expect(store.set(API, { ...tokens, access_token: "b" })).rejects.toThrow(/Another nocal process holds/);
    expect((await new FileTokenStore(file).get(API))?.access_token).toBe("a");
  });

  it("deleting the last login of a profile removes the profile, then the file", async () => {
    const file = join(dir, "credentials.json");
    const work = new FileTokenStore(file, { profile: "work" });
    await work.set(API, tokens);
    expect(await work.delete(API)).toBe(true);
    await expect(stat(file)).rejects.toThrow();
    expect(await work.delete(API)).toBe(false);
  });

  it("does not read Object.prototype names as profiles", async () => {
    const file = join(dir, "credentials.json");
    await writeFile(file, JSON.stringify({ version: 1, hosts: {}, profiles: {} }));
    expect(await new FileTokenStore(file, { profile: "constructor" }).get(API)).toBeNull();
    expect(await new FileTokenStore(file, { profile: "work" }).get("constructor")).toBeNull();
  });

  it("logout --profile removes only that profile's login", async () => {
    const file = join(dir, "credentials.json");
    await new FileTokenStore(file).set(API, tokens);
    await new FileTokenStore(file, { profile: "work" }).set(API, { ...tokens, login_method: "with_token" });
    const r = fileRuntime();
    expect(await main(["logout", "--profile", "work"], r.runtime)).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({ logged_out: true, revoked: false, api_url: API });
    expect(await new FileTokenStore(file).get(API)).toEqual(tokens);
    expect(await new FileTokenStore(file, { profile: "work" }).get(API)).toBeNull();
  });
});
