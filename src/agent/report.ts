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

/**
 * Sends reports in order, on one promise chain. Calls `stop` when the API
 * says the run ended (401, 404 or 409: a stop from another device, or the
 * run's time ran out) or asks it to cancel. A report that can't reach the
 * API is skipped: the next one tries again, and the API ends a run that
 * stays silent.
 */
export class RunReporter {
  private chain: Promise<void> = Promise.resolve();
  private timer: ReturnType<typeof setInterval> | null = null;
  private dead = false;
  /** True once the API took the finish. */
  finished = false;

  constructor(
    /** An API client that sends the run token. */
    private readonly api: ApiClient,
    private readonly runId: string,
    private readonly stop: () => void,
    private readonly heartbeatMs = HEARTBEAT_MS,
  ) {}

  startHeartbeat(): void {
    if (this.timer || this.dead) return;
    this.timer = setInterval(() => this.post({}), this.heartbeatMs);
    this.timer.unref?.();
  }

  text(text: string): void {
    this.post({ texts: [text] });
  }

  finish(finish: Finish): void {
    this.stopHeartbeat();
    this.post({ finish }, true);
  }

  /** Resolves when every report sent so far is done. */
  async flush(): Promise<void> {
    this.stopHeartbeat();
    await this.chain;
  }

  private post(body: ReportBody, isFinish = false): void {
    this.chain = this.chain.then(async () => {
      if (this.dead) return;
      try {
        const result = await request(this.api, "post", "/agent/runs/{run_id}/report/", { path: { run_id: this.runId }, body });
        if (isFinish) {
          this.finished = true;
          this.dead = true;
        }
        if (result?.cancel_requested) this.stop();
      } catch (error) {
        const status = error instanceof CliError ? error.status : undefined;
        if (status === 401 || status === 404 || status === 409) {
          // The run token is dead or the run is over: nothing more is taken.
          this.dead = true;
          this.stopHeartbeat();
          this.stop();
        }
        // Otherwise offline for a moment: the next report tries again.
      }
    });
  }

  private stopHeartbeat(): void {
    if (this.timer) clearInterval(this.timer);
    this.timer = null;
  }
}
