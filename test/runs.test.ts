import { describe, expect, it } from "vitest";
import { main } from "../src/cli.js";
import { fakeRuntime, jsonResponse, mockFetch, type FetchHandler } from "./helpers.js";

// `nocal runs list`, `get` and `cancel` are generated commands. These tests
// pin what the manifest adds: the list columns, the paths and the errors.

const RUN = "a".repeat(32);

function run(argv: string[], handler: FetchHandler, tty = false) {
  const fetch = mockFetch(handler);
  const env = fakeRuntime({ env: { NOCAL_TOKEN: "t" }, fetch: fetch as unknown as typeof globalThis.fetch, tty });
  return { ...env, fetch, code: main(argv, env.runtime) };
}

describe("nocal runs", () => {
  it("list prints id, status, kind, start and title on a terminal", async () => {
    const r = run(
      ["runs", "list"],
      (url) => {
        expect(url.pathname).toBe("/agent/runs/");
        return jsonResponse(200, {
          runs: [{ id: RUN, kind: "ask", status: "completed", title: "What is on today?", started_at: "2026-12-02T08:00:00Z" }],
          has_more: false,
        });
      },
      true,
    );
    expect(await r.code).toBe(0);
    expect(r.stdout.text).toBe(`${RUN}  completed  ask  2026-12-02T08:00:00Z  What is on today?\n`);
  });

  it("get prints the run as the API sends it", async () => {
    const body = {
      id: RUN,
      kind: "brief",
      status: "completed",
      error_code: "",
      started_at: "2026-12-02T08:00:00Z",
      finished_at: "2026-12-02T08:01:00Z",
      output_text: "Done.",
      proposal_ids: [],
      brief_id: "b1",
      sources: [],
    };
    const r = run(["runs", "get", RUN], (url) => {
      expect(url.pathname).toBe(`/agent/runs/${RUN}/`);
      return jsonResponse(200, body);
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual(body);
  });

  it("cancel posts to the cancel route without asking", async () => {
    const r = run(["runs", "cancel", RUN], (url, init) => {
      expect(init.method).toBe("POST");
      expect(url.pathname).toBe(`/agent/runs/${RUN}/cancel/`);
      return jsonResponse(202, { id: RUN, status: "running", cancel_requested: true });
    });
    expect(await r.code).toBe(0);
    expect(JSON.parse(r.stdout.text)).toEqual({ id: RUN, status: "running", cancel_requested: true });
  });

  it("cancel exits 4 with the API's error when the run already ended", async () => {
    const r = run(["runs", "cancel", RUN], () => jsonResponse(409, { error_code: "run_not_running", message: "The run already ended." }));
    expect(await r.code).toBe(4);
    expect(JSON.parse(r.stderr.text).error).toMatchObject({ status: 409 });
  });

  it("has no start command: the CLI does not run nocal's cloud agent", async () => {
    const r = run(["runs", "start"], () => jsonResponse(200, {}));
    expect(await r.code).toBe(2);
    expect(r.fetch).not.toHaveBeenCalled();
  });
});
