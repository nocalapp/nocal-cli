import { chmod, mkdir, mkdtemp, readFile, readdir, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { FileTokenStore } from "../src/auth/store.js";
import { configDir, isLoopbackHost, requestTimeoutMs, resolveEndpoints } from "../src/config.js";

let dir: string;
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "nocal-cli-test-"));
});
afterEach(async () => {
  await rm(dir, { recursive: true, force: true });
});

const tokens = { access_token: "a", refresh_token: "r", token_type: "Bearer" };

describe("FileTokenStore", () => {
  it("returns null when there is no file", async () => {
    expect(await new FileTokenStore(join(dir, "nocal", "credentials.json")).get("https://api.nocal.app")).toBeNull();
  });

  it("saves per API URL with 0600 file and 0700 directory permissions", async () => {
    const file = join(dir, "nocal", "credentials.json");
    const store = new FileTokenStore(file);
    await store.set("https://api.nocal.app", tokens);
    await store.set("http://localhost:8000", { ...tokens, access_token: "local" });
    expect(await store.get("https://api.nocal.app")).toEqual(tokens);
    expect((await store.get("http://localhost:8000"))?.access_token).toBe("local");
    if (process.platform !== "win32") {
      expect((await stat(file)).mode & 0o777).toBe(0o600);
      expect((await stat(join(dir, "nocal"))).mode & 0o777).toBe(0o700);
    }
    expect(JSON.parse(await readFile(file, "utf8")).version).toBe(1);
  });

  it("deletes one entry, then the file when empty", async () => {
    const file = join(dir, "credentials.json");
    const store = new FileTokenStore(file);
    await store.set("https://a", tokens);
    await store.set("https://b", tokens);
    expect(await store.delete("https://a")).toBe(true);
    expect(await store.get("https://b")).toEqual(tokens);
    expect(await store.delete("https://b")).toBe(true);
    await expect(stat(file)).rejects.toThrow();
    expect(await store.delete("https://b")).toBe(false);
  });
});

describe("FileTokenStore forward compatibility", () => {
  it("keeps unknown top-level keys and unknown entry fields on set()", async () => {
    const file = join(dir, "credentials.json");
    await writeFile(
      file,
      JSON.stringify({
        version: 1,
        default_profile: "work",
        hosts: { "https://api.nocal.app": { ...tokens, org_id: 9, user: { id: 1, login_email: "a@b.c" } } },
      }),
    );
    const store = new FileTokenStore(file);
    await store.set("https://api.nocal.app", { access_token: "new", token_type: "Bearer", refresh_token: undefined });
    const saved = JSON.parse(await readFile(file, "utf8"));
    expect(saved.default_profile).toBe("work");
    expect(saved.hosts["https://api.nocal.app"]).toEqual({
      access_token: "new",
      token_type: "Bearer",
      org_id: 9,
      user: { id: 1, login_email: "a@b.c" },
    });
  });

  it("refuses to write a file from a newer CLI, but still reads it", async () => {
    const file = join(dir, "credentials.json");
    const original = JSON.stringify({ version: 2, hosts: { "https://a": tokens } });
    await writeFile(file, original);
    const store = new FileTokenStore(file);
    expect(await store.get("https://a")).toEqual(tokens);
    await expect(store.set("https://a", tokens)).rejects.toThrow(/newer nocal CLI.*Upgrade nocal/);
    await expect(store.delete("https://a")).rejects.toThrow(/Upgrade nocal/);
    expect(await readFile(file, "utf8")).toBe(original);
  });
});

describe("FileTokenStore file safety", () => {
  it("writes through a fresh, randomly named temp file and leaves none behind", async () => {
    const file = join(dir, "credentials.json");
    const store = new FileTokenStore(file);
    await store.set("https://a", tokens);
    await store.set("https://b", tokens);
    expect(await readdir(dir)).toEqual(["credentials.json"]);
  });

  it.skipIf(process.platform === "win32")("closes a group- or world-writable directory it owns", async () => {
    const sub = join(dir, "nocal");
    await mkdir(sub);
    await chmod(sub, 0o777);
    await new FileTokenStore(join(sub, "credentials.json")).set("https://a", tokens);
    expect((await stat(sub)).mode & 0o777).toBe(0o700);
  });

  it("retries a rename that Windows blocks for a moment", async () => {
    const file = join(dir, "credentials.json");
    let calls = 0;
    const { rename } = await import("node:fs/promises");
    const store = new FileTokenStore(file, {
      platform: "win32",
      sleep: async () => undefined,
      rename: async (from, to) => {
        calls++;
        if (calls < 3) throw Object.assign(new Error("busy"), { code: "EBUSY" });
        await rename(from, to);
      },
    });
    await store.set("https://a", tokens);
    expect(calls).toBe(3);
    expect(await store.get("https://a")).toEqual(tokens);
  });

  it("does not retry a failed rename on other platforms, and removes the temp file", async () => {
    const file = join(dir, "credentials.json");
    const store = new FileTokenStore(file, {
      platform: "linux",
      rename: async () => {
        throw Object.assign(new Error("busy"), { code: "EBUSY" });
      },
    });
    await expect(store.set("https://a", tokens)).rejects.toThrow("busy");
    expect(await readdir(dir)).toEqual([]);
  });
});

describe("config", () => {
  it("uses the production URLs by default", () => {
    expect(resolveEndpoints({ env: {} })).toEqual({
      apiUrl: "https://api.nocal.app",
      authUrl: "https://auth.nocal.app",
      authorizeUrl: "https://auth.nocal.app/oauth/authorize/",
      tokenUrl: "https://auth.nocal.app/oauth/token/",
      revokeUrl: "https://auth.nocal.app/oauth/revoke_token/",
    });
  });

  it("uses an overridden API URL for auth too, unless NOCAL_AUTH_URL is set", () => {
    expect(resolveEndpoints({ env: { NOCAL_API_URL: "http://localhost:8000/" } }).authUrl).toBe("http://localhost:8000");
    expect(
      resolveEndpoints({ env: { NOCAL_API_URL: "http://localhost:8000", NOCAL_AUTH_URL: "http://127.0.0.1:9000" } })
        .tokenUrl,
    ).toBe("http://127.0.0.1:9000/oauth/token/");
  });

  it("prefers --api-url over NOCAL_API_URL", () => {
    expect(resolveEndpoints({ apiUrlFlag: "https://flag.example", env: { NOCAL_API_URL: "https://env.example" } }).apiUrl).toBe(
      "https://flag.example",
    );
  });

  it("refuses plain http unless the host is loopback", () => {
    expect(() => resolveEndpoints({ env: { NOCAL_API_URL: "http://api.example" } })).toThrow(/must use https/);
    expect(() => resolveEndpoints({ apiUrlFlag: "http://10.0.0.5:8000", env: {} })).toThrow(/must use https/);
    expect(() =>
      resolveEndpoints({ env: { NOCAL_API_URL: "http://localhost:8000", NOCAL_AUTH_URL: "http://auth.example" } }),
    ).toThrow(/NOCAL_AUTH_URL must use https/);
    expect(resolveEndpoints({ env: { NOCAL_API_URL: "http://[::1]:8000" } }).apiUrl).toBe("http://[::1]:8000");
    expect(isLoopbackHost("127.0.0.2")).toBe(true);
    expect(isLoopbackHost("127.0.0.1.evil.example")).toBe(false);
    expect(isLoopbackHost("localhost.evil.example")).toBe(false);
  });

  it("reads NOCAL_TIMEOUT in seconds", () => {
    expect(requestTimeoutMs({})).toBe(30_000);
    expect(requestTimeoutMs({ NOCAL_TIMEOUT: "2.5" })).toBe(2500);
    expect(() => requestTimeoutMs({ NOCAL_TIMEOUT: "0" })).toThrow(/NOCAL_TIMEOUT/);
    expect(() => requestTimeoutMs({ NOCAL_TIMEOUT: "soon" })).toThrow(/NOCAL_TIMEOUT/);
  });

  it("finds the config dir", () => {
    expect(configDir({ NOCAL_CONFIG_DIR: "/x" })).toBe("/x");
    expect(configDir({ XDG_CONFIG_HOME: "/xdg" }, "linux")).toBe(join("/xdg", "nocal"));
    expect(configDir({}, "darwin", "/home/u")).toBe(join("/home/u", ".config", "nocal"));
  });
});
