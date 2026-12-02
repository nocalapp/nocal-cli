import { Readable } from "node:stream";
import { vi } from "vitest";
import type { StoredTokens } from "../src/auth/oauth.js";
import { mergeEntry, type TokenStore } from "../src/auth/store.js";
import { ConfigFile } from "../src/config-file.js";
import type { Runtime } from "../src/context.js";

export class MemoryStream {
  chunks: string[] = [];
  constructor(public isTTY = false) {}
  write(chunk: string) {
    this.chunks.push(chunk);
    return true;
  }
  get text() {
    return this.chunks.join("");
  }
}

export class MemoryTokenStore implements TokenStore {
  hosts = new Map<string, StoredTokens>();
  /** Set to make the store act like a file saved by a newer CLI. */
  readOnly = false;
  async assertWritable() {
    if (this.readOnly) throw new Error("saved by a newer nocal CLI. Upgrade nocal to change your login.");
  }
  async get(apiUrl: string) {
    return this.hosts.get(apiUrl) ?? null;
  }
  async set(apiUrl: string, tokens: StoredTokens) {
    await this.assertWritable();
    this.hosts.set(apiUrl, mergeEntry(this.hosts.get(apiUrl), tokens));
  }
  async delete(apiUrl: string) {
    await this.assertWritable();
    return this.hosts.delete(apiUrl);
  }
}

export function jsonResponse(status: number, body: unknown): Response {
  return new Response(body === undefined ? null : JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

export type FetchHandler = (url: URL, init: RequestInit) => Response | Promise<Response>;

/** A fetch mock that records calls. No real network. */
export function mockFetch(handler: FetchHandler) {
  return vi.fn(async (input: string | URL | Request, init: RequestInit = {}) =>
    handler(new URL(input instanceof Request ? input.url : input.toString()), init),
  );
}

export function fakeRuntime(overrides: Partial<Runtime> & { tty?: boolean } = {}) {
  const stdout = new MemoryStream(overrides.tty ?? false);
  const stderr = new MemoryStream(overrides.tty ?? false);
  const store = new MemoryTokenStore();
  const runtime: Runtime = {
    stdout,
    stderr,
    stdin: Readable.from([]),
    env: {},
    fetch: mockFetch(() => {
      throw new Error("unexpected fetch");
    }) as unknown as typeof fetch,
    now: () => 1_000_000,
    openBrowser: async () => false,
    tokenStore: store,
    // A path that never exists, so tests never read the real config.json.
    configFile: new ConfigFile("/nonexistent/nocal-cli-test/config.json"),
    // Never the real launchctl, systemctl or schtasks: every service command fails.
    agent: { uid: 501, exec: async () => ({ code: 1, stdout: "", stderr: "not in tests" }), untilStopped: async () => undefined },
    ...overrides,
  };
  return { runtime, stdout, stderr, store };
}

export const API = "https://api.nocal.app";
export const AUTH = "https://auth.nocal.app";
