import { EventEmitter } from "node:events";
import { afterEach, describe, expect, it, vi } from "vitest";
import { runTokenClient } from "../src/agent/ask.js";
import { MAX_TEXTS_PER_REPORT, RunReporter } from "../src/agent/report.js";
import { agentRuntime, deferBrokenPipe, exitQuietlyOnBrokenPipe } from "../src/context.js";
import { jsonResponse, mockFetch, type FetchHandler } from "./helpers.js";

// The run reporter of `nocal ask`, and the signal and broken-pipe hooks.

const RUN = "r".repeat(32);
const TOKEN = `nocal_run_${"x".repeat(20)}`;

function reporter(handler: FetchHandler, options: { heartbeatMs?: number; flushMs?: number } = {}) {
  const bodies: Array<Record<string, unknown>> = [];
  const fetch = mockFetch(async (url, init) => {
    bodies.push(JSON.parse(String(init.body)) as Record<string, unknown>);
    return handler(url, init);
  });
  const stop = vi.fn();
  const api = runTokenClient({ baseUrl: "https://api.nocal.app", fetch: fetch as unknown as typeof globalThis.fetch, userAgent: "t", timeoutMs: 5000 }, TOKEN);
  const r = new RunReporter(api, RUN, stop, options.heartbeatMs ?? 60_000, options.flushMs ?? 2_000);
  return { r, stop, bodies, fetch };
}

const finish = { status: "completed" as const, input_tokens: 0, output_tokens: 0 };

describe("RunReporter", () => {
  for (const status of [401, 404, 409]) {
    it(`stops the run and sends nothing more after a ${status}`, async () => {
      const { r, stop, bodies } = reporter(() => jsonResponse(status, { detail: "over" }));
      r.text("a");
      r.text("b");
      r.finish(finish);
      await r.flush();
      expect(stop).toHaveBeenCalled();
      expect(bodies).toHaveLength(1);
      expect(r.finished).toBe(false);
    });
  }

  it("stops the run when the API asks to cancel", async () => {
    const { r, stop } = reporter(() => jsonResponse(200, { cancel_requested: true }));
    r.text("a");
    await r.flush();
    expect(stop).toHaveBeenCalled();
  });

  it("keeps texts that failed to send and sends them with the finish", async () => {
    let n = 0;
    const { r, bodies } = reporter(() => (n++ === 0 ? jsonResponse(503, {}) : jsonResponse(200, { cancel_requested: false })));
    r.text("a");
    await new Promise((resolve) => setTimeout(resolve, 20));
    r.text("b");
    r.finish(finish);
    await r.flush();
    expect(bodies).toEqual([{ texts: ["a"] }, { texts: ["a", "b"], finish }]);
    expect(r.finished).toBe(true);
    expect(r.unsent).toBe(0);
  });

  it("sends at most MAX_TEXTS_PER_REPORT texts per report", async () => {
    const { r, bodies } = reporter(() => jsonResponse(200, {}));
    const texts = Array.from({ length: MAX_TEXTS_PER_REPORT + 5 }, (_, i) => `t${i}`);
    for (const t of texts) r.text(t);
    r.finish(finish);
    await r.flush();
    expect(bodies.flatMap((b) => (b.texts as string[]) ?? [])).toEqual(texts);
    expect(bodies.every((b) => ((b.texts as string[] | undefined)?.length ?? 0) <= MAX_TEXTS_PER_REPORT)).toBe(true);
    expect(bodies.at(-1)?.finish).toEqual(finish);
  });

  it("counts texts still unsent at the end", async () => {
    const { r } = reporter(() => jsonResponse(503, {}));
    r.text("a");
    r.finish(finish);
    await r.flush();
    expect(r.unsent).toBe(1);
    expect(r.finished).toBe(false);
  });

  it("skips a heartbeat while a report is on its way", async () => {
    let release!: () => void;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    let first = true;
    const { r, bodies } = reporter(
      async () => {
        if (first) {
          first = false;
          await held;
        }
        return jsonResponse(200, {});
      },
      { heartbeatMs: 10 },
    );
    r.startHeartbeat();
    await new Promise((resolve) => setTimeout(resolve, 15));
    expect(bodies).toEqual([{}]);
    // The API hangs: no heartbeats pile up meanwhile.
    await new Promise((resolve) => setTimeout(resolve, 80));
    expect(bodies).toEqual([{}]);
    release();
    await r.flush();
  });

  it("flush gives up after its deadline, and at once when abandoned", async () => {
    const hang = () => new Promise<Response>(() => undefined);
    const slow = reporter(hang, { flushMs: 50 });
    slow.r.finish(finish);
    const t0 = Date.now();
    await slow.r.flush();
    expect(Date.now() - t0).toBeLessThan(1_000);

    const abandoned = reporter(hang, { flushMs: 60_000 });
    abandoned.r.finish(finish);
    const done = abandoned.r.flush();
    setTimeout(() => abandoned.r.abandonFlush(), 20);
    await done;
    expect(abandoned.r.finished).toBe(false);
  });
});

describe("signals and broken pipes", () => {
  afterEach(() => vi.restoreAllMocks());

  it("the real onInterrupt listens for SIGHUP, SIGINT and SIGTERM, stops the run on SIGHUP, and stops listening", () => {
    const stop = vi.fn();
    const unlisten = agentRuntime().onInterrupt(stop);
    // Only SIGHUP is emitted: the test runner has its own SIGINT and SIGTERM handlers.
    for (const signal of ["SIGHUP", "SIGINT", "SIGTERM"] as const) expect(process.listeners(signal)).toContain(stop);
    process.emit("SIGHUP", "SIGHUP");
    expect(stop).toHaveBeenCalledTimes(1);
    unlisten();
    for (const signal of ["SIGHUP", "SIGINT", "SIGTERM"] as const) expect(process.listeners(signal)).not.toContain(stop);
  });

  it("a broken pipe during a run stops the run instead of exiting", () => {
    const stream = new EventEmitter();
    const exit = vi.fn();
    exitQuietlyOnBrokenPipe([stream], exit, () => 0);
    const stop = vi.fn();
    const end = deferBrokenPipe(stop);
    stream.emit("error", Object.assign(new Error("pipe"), { code: "EPIPE" }));
    expect(stop).toHaveBeenCalledTimes(1);
    expect(exit).not.toHaveBeenCalled();
    end();
    stream.emit("error", Object.assign(new Error("pipe"), { code: "EPIPE" }));
    expect(exit).toHaveBeenCalledWith(0);
  });
});
