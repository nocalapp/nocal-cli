/**
 * Reports one local run to the API for `nocal ask`: each model text, a
 * heartbeat every 15 s, and the end, to `POST /agent/runs/<id>/report/`
 * with the run token. The nocal web app does the same for the companion's
 * runs. The user's nocal login is never used here.
 */
import type { components } from "../generated/api.js";
import { CliError } from "../errors.js";
import type { ApiClient } from "../http.js";
import { request } from "../request.js";
import { CODE_STOPPED, type LocalAgentEvent } from "./types.js";

type Finish = components["schemas"]["LocalRunFinish"];
type ReportBody = components["schemas"]["LocalRunReport"];

/** How often a running local run tells the API it is alive. The API's beat is 15 s. */
export const HEARTBEAT_MS = 15_000;

/** The finish for a `done` event. A stop reports `cancelled`. */
export function finishFor(event: Extract<LocalAgentEvent, { type: "done" }>, model: string | null): Finish {
  const usage = {
    ...(model ? { model } : {}),
    input_tokens: event.inputTokens ?? 0,
    output_tokens: event.outputTokens ?? 0,
  };
  if (event.ok) return { status: "completed", ...usage };
  if (event.errorCode === CODE_STOPPED) return { status: "cancelled", ...usage };
  return {
    status: "failed",
    error_code: event.errorCode || "harness_failed",
    ...(event.error ? { message: event.error.slice(0, 2000) } : {}),
    ...usage,
  };
}

/** The most texts one report may carry (the API's limit). */
export const MAX_TEXTS_PER_REPORT = 20;
/** The longest one report may take. Reports are small; a hung API must not hold the CLI. */
export const REPORT_TIMEOUT_MS = 10_000;
/**
 * How long `flush` waits for the last reports once the run ended: longer
 * than one report's timeout, so a slow but working API still gets the
 * finish. A second Ctrl-C stops the wait at once.
 */
export const FLUSH_MS = REPORT_TIMEOUT_MS + 2_000;

/**
 * Sends reports in order, one at a time. Calls `stop` when the API says the
 * run ended (401, 404 or 409: a stop from another device, or the run's time
 * ran out) or asks it to cancel.
 *
 * A text that can't reach the API stays queued and goes with the next
 * report (the finish too), up to `MAX_TEXTS_PER_REPORT` per report. A
 * heartbeat is skipped while a report is on its way, so a hung API does not
 * pile them up.
 */
export class RunReporter {
  private chain: Promise<void> = Promise.resolve();
  private timer: ReturnType<typeof setInterval> | null = null;
  private dead = false;
  private inFlight = false;
  private pending: string[] = [];
  private finishBody: Finish | null = null;
  private abandon: (() => void) | null = null;
  /** True once the API took the finish. */
  finished = false;

  constructor(
    /** An API client that sends the run token. */
    private readonly api: ApiClient,
    private readonly runId: string,
    private readonly stop: () => void,
    private readonly heartbeatMs = HEARTBEAT_MS,
    private readonly flushMs = FLUSH_MS,
  ) {}

  /** Texts the API has not taken yet. */
  get unsent(): number {
    return this.pending.length;
  }

  startHeartbeat(): void {
    if (this.timer || this.dead) return;
    this.timer = setInterval(() => {
      if (!this.inFlight) this.schedule(true);
    }, this.heartbeatMs);
    this.timer.unref?.();
  }

  text(text: string): void {
    this.pending.push(text);
    this.schedule(false);
  }

  finish(finish: Finish): void {
    this.stopHeartbeat();
    this.finishBody = finish;
    this.schedule(false);
  }

  /**
   * Resolves when every report is done, or after `flushMs`, or at once
   * after `abandonFlush()`. Sends once more what an earlier report could
   * not.
   */
  async flush(): Promise<void> {
    this.stopHeartbeat();
    if (this.pending.length > 0 || (this.finishBody && !this.finished)) this.schedule(false);
    let timer: ReturnType<typeof setTimeout> | undefined;
    await Promise.race([
      this.chain,
      new Promise<void>((resolve) => {
        timer = setTimeout(resolve, this.flushMs);
        timer.unref?.();
        this.abandon = resolve;
      }),
    ]);
    if (timer) clearTimeout(timer);
    this.abandon = null;
  }

  /** Stop waiting in `flush` (a second Ctrl-C). */
  abandonFlush(): void {
    this.abandon?.();
  }

  private schedule(beat: boolean): void {
    this.chain = this.chain.then(() => this.send(beat));
  }

  private async send(beat: boolean): Promise<void> {
    this.inFlight = true;
    try {
      for (;;) {
        if (this.dead) return;
        const texts = this.pending.slice(0, MAX_TEXTS_PER_REPORT);
        const finish = this.finishBody && this.pending.length <= MAX_TEXTS_PER_REPORT ? this.finishBody : null;
        if (texts.length === 0 && !finish && !beat) return;
        beat = false;
        const body: ReportBody = { ...(texts.length ? { texts } : {}), ...(finish ? { finish } : {}) };
        let result: { cancel_requested?: boolean } | undefined;
        try {
          result = await request(this.api, "post", "/agent/runs/{run_id}/report/", { path: { run_id: this.runId }, body });
        } catch (error) {
          const status = error instanceof CliError ? error.status : undefined;
          if (status === 401 || status === 404 || status === 409) {
            // The run token is dead or the run is over: nothing more is taken.
            this.dead = true;
            this.stopHeartbeat();
            this.stop();
          }
          // Otherwise offline for a moment: the texts stay queued.
          return;
        }
        this.pending.splice(0, texts.length);
        if (finish) {
          this.finished = true;
          this.dead = true;
        }
        if (result?.cancel_requested) this.stop();
      }
    } finally {
      this.inFlight = false;
    }
  }

  private stopHeartbeat(): void {
    if (this.timer) clearInterval(this.timer);
    this.timer = null;
  }
}
