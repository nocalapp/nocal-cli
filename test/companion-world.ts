import { vi } from "vitest";
import { pairCodeProofs } from "../src/agent/pairing.js";
import { jsonResponse, mockFetch } from "./helpers.js";

/**
 * A fake computer for `nocal agent` tests: the service manager (launchctl,
 * systemctl, schtasks, netstat, taskkill) and whatever listens on the
 * companion's port. No real service command ever runs.
 */
export interface World {
  /**
   * Who answers on the port: nothing; this nocal's companion (it reads the
   * same state file, so it gives the pair-code proof); another program (an
   * HTTP 404); or an impostor that says it is a nocal companion but has no
   * proof; or a program that takes the connection and never answers.
   */
  listener: "none" | "ours" | "other" | "impostor" | "hung";
  /** The OS knows the service. */
  registered: boolean;
  /** Starting the service brings the companion up. False: it never answers. */
  starts: boolean;
  /** Results for one command, by `launchctl bootstrap`, `systemctl enable`, `schtasks /Create`, ... */
  fail: Record<string, { code: number; stderr: string }>;
}

const ok = { code: 0, stdout: "", stderr: "" };

export function companionWorld(configDir: string, now: number, start: Partial<World> = {}) {
  const world: World = { listener: "none", registered: false, starts: true, fail: {}, ...start };
  const up = () => {
    if (world.starts) world.listener = "ours";
  };
  const exec = vi.fn(async (command: string, args: readonly string[]) => {
    const verb = command === "systemctl" ? args[1]! : args[0]!;
    const failure = world.fail[`${command} ${verb}`];
    if (failure) return { ...failure, stdout: "" };
    if (command === "launchctl") {
      if (verb === "print") return { ...ok, code: world.registered ? 0 : 113 };
      if (verb === "bootout") {
        if (!world.registered) return { ...ok, code: 3 };
        world.registered = false;
        if (world.listener === "ours") world.listener = "none";
        return ok;
      }
      if (verb === "bootstrap") {
        world.registered = true;
        up();
        return ok;
      }
      if (verb === "kickstart") {
        up();
        return ok;
      }
    }
    if (command === "systemctl") {
      if (verb === "is-enabled") return { ...ok, code: world.registered ? 0 : 1 };
      if (verb === "enable") {
        world.registered = true;
        up();
      }
      if (verb === "restart") up();
      if (verb === "disable") {
        const was = world.registered;
        world.registered = false;
        if (world.listener === "ours") world.listener = "none";
        return { ...ok, code: was ? 0 : 1 };
      }
      return ok;
    }
    if (command === "schtasks") {
      if (verb === "/Query") return { ...ok, code: world.registered ? 0 : 1 };
      if (verb === "/Create") world.registered = true;
      if (verb === "/Run") up();
      if (verb === "/Delete") {
        const was = world.registered;
        world.registered = false;
        return { ...ok, code: was ? 0 : 1 };
      }
      return ok;
    }
    if (command === "netstat") {
      return { ...ok, stdout: world.listener === "none" ? "" : "  TCP    127.0.0.1:47821        0.0.0.0:0              LISTENING       4242\r\n" };
    }
    if (command === "taskkill") {
      world.listener = "none";
      return ok;
    }
    return ok;
  });
  const fetch = mockFetch(async (url) => {
    if (url.hostname !== "127.0.0.1" || url.pathname !== "/v1/status") throw new Error(`unexpected fetch: ${url.toString()}`);
    if (world.listener === "none") throw new TypeError("fetch failed");
    if (world.listener === "hung") throw new DOMException("The operation was aborted due to timeout", "TimeoutError");
    if (world.listener === "other") return jsonResponse(404, { detail: "Not found" });
    if (world.listener === "impostor") return jsonResponse(200, { companion: "nocal", version: "9.9.9", paired: false, pairProofs: [] });
    const pairNonce = url.searchParams.get("pairNonce");
    return jsonResponse(200, {
      companion: "nocal",
      version: "0.1.0",
      paired: false,
      ...(pairNonce ? { pairProofs: await pairCodeProofs(configDir, pairNonce, now) } : {}),
    });
  });
  return { world, exec, fetch };
}
