import { afterEach, describe, expect, it } from "vitest";
import {
  CALLBACK_PATH,
  FIXED_LOOPBACK_PORTS,
  OAuthCallbackError,
  candidatePorts,
  startLoopbackServer,
  type LoopbackServer,
} from "../src/auth/loopback.js";
import { ExitCode } from "../src/errors.js";

const servers: LoopbackServer[] = [];
afterEach(async () => {
  await Promise.all(servers.splice(0).map((s) => s.close()));
});

async function start(state = "expected-state", timeoutMs?: number) {
  const server = await startLoopbackServer({ expectedState: state, timeoutMs });
  servers.push(server);
  return server;
}

// These requests go to the local callback server only (127.0.0.1).
async function hit(server: LoopbackServer, query: string, path = CALLBACK_PATH) {
  return fetch(`http://127.0.0.1:${server.port}${path}?${query}`);
}

describe("candidatePorts", () => {
  it("asks the OS for any free port by default", () => {
    expect(candidatePorts({ kind: "any" })).toEqual([0]);
  });

  it("tries the fixed ports in order", () => {
    expect(candidatePorts({ kind: "fixed", ports: FIXED_LOOPBACK_PORTS })).toEqual([53682, 53683, 53684]);
  });
});

describe("loopback callback server", () => {
  it("listens on 127.0.0.1 and builds the redirect URI", async () => {
    const server = await start();
    expect(server.port).toBeGreaterThan(0);
    expect(server.redirectUri).toBe(`http://127.0.0.1:${server.port}/callback`);
  });

  it("resolves with the code when the state matches", async () => {
    const server = await start();
    const response = await hit(server, "code=abc123&state=expected-state");
    expect(response.status).toBe(200);
    await expect(server.waitForCode()).resolves.toBe("abc123");
  });

  it("answers 400 to a wrong state and keeps waiting", async () => {
    const server = await start();
    const response = await hit(server, "code=abc123&state=attacker");
    expect(response.status).toBe(400);
    const good = await hit(server, "code=real&state=expected-state");
    expect(good.status).toBe(200);
    await expect(server.waitForCode()).resolves.toBe("real");
  });

  it("answers 400 to a missing state and keeps waiting", async () => {
    const server = await start();
    expect((await hit(server, "code=abc123")).status).toBe(400);
    expect((await hit(server, "error=access_denied")).status).toBe(400);
    await hit(server, "code=real&state=expected-state");
    await expect(server.waitForCode()).resolves.toBe("real");
  });

  it("still times out after only wrong-state callbacks", async () => {
    const server = await start("expected-state", 50);
    expect((await hit(server, "code=abc123&state=attacker")).status).toBe(400);
    await expect(server.waitForCode()).rejects.toMatchObject({ code: "login_timeout" });
  });

  it("surfaces the error param", async () => {
    const server = await start();
    const response = await hit(server, "error=invalid_scope&error_description=Bad%20scope&state=expected-state");
    expect(response.status).toBe(400);
    const err = await server.waitForCode().catch((e: unknown) => e);
    expect(err).toBeInstanceOf(OAuthCallbackError);
    expect((err as OAuthCallbackError).oauthError).toBe("invalid_scope");
    expect((err as OAuthCallbackError).message).toBe("Login failed: invalid_scope (Bad scope)");
    expect((err as OAuthCallbackError).exitCode).toBe(ExitCode.Auth);
  });

  it("strips control characters (ANSI) from the error and description", async () => {
    const server = await start();
    await hit(server, "error=bad%1B%5B31m&error_description=x%1B%5B2Jy%0A&state=expected-state");
    const err = (await server.waitForCode().catch((e: unknown) => e)) as OAuthCallbackError;
    expect(err.oauthError).toBe("bad[31m");
    expect(err.message).toBe("Login failed: bad[31m (x[2Jy )");
  });

  it("says the login was canceled on access_denied", async () => {
    const server = await start();
    await hit(server, "error=access_denied&state=expected-state");
    await expect(server.waitForCode()).rejects.toThrow("Login was canceled in the browser.");
  });

  it("rejects a callback with no code", async () => {
    const server = await start();
    await hit(server, "state=expected-state");
    await expect(server.waitForCode()).rejects.toThrow(/no authorization code/);
  });

  it("ignores other paths and keeps waiting", async () => {
    const server = await start();
    const response = await hit(server, "", "/favicon.ico");
    expect(response.status).toBe(404);
    await hit(server, "code=later&state=expected-state");
    await expect(server.waitForCode()).resolves.toBe("later");
  });

  it("uses the first result and ignores later callbacks", async () => {
    const server = await start();
    await hit(server, "code=first&state=expected-state");
    const second = await hit(server, "code=second&state=expected-state");
    expect(second.status).toBe(400);
    await expect(server.waitForCode()).resolves.toBe("first");
  });

  it("times out", async () => {
    const server = await start("s", 20);
    await expect(server.waitForCode()).rejects.toMatchObject({ code: "login_timeout", exitCode: ExitCode.Auth });
  });
});
