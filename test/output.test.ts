import { describe, expect, it } from "vitest";
import { authError } from "../src/errors.js";
import { Output, resolveOutputMode } from "../src/output.js";
import { MemoryStream } from "./helpers.js";

describe("resolveOutputMode", () => {
  it("uses human text on a terminal", () => {
    expect(resolveOutputMode({ isTTY: true })).toBe("human");
  });

  it("uses JSON when stdout is not a terminal", () => {
    expect(resolveOutputMode({ isTTY: false })).toBe("json");
    expect(resolveOutputMode({})).toBe("json");
  });

  it("uses JSON on a terminal when --json is set", () => {
    expect(resolveOutputMode({ json: true, isTTY: true })).toBe("json");
  });
});

describe("Output", () => {
  it("prints compact JSON to a pipe", () => {
    const stdout = new MemoryStream(false);
    new Output("json", stdout, new MemoryStream()).result({ a: 1 }, () => "human");
    expect(stdout.text).toBe('{"a":1}\n');
  });

  it("prints pretty JSON to a terminal", () => {
    const stdout = new MemoryStream(true);
    new Output("json", stdout, new MemoryStream()).result({ a: 1 }, () => "human");
    expect(stdout.text).toBe('{\n  "a": 1\n}\n');
  });

  it("prints human text in human mode", () => {
    const stdout = new MemoryStream(true);
    new Output("human", stdout, new MemoryStream()).result({ a: 1 }, (d) => `a is ${d.a}`);
    expect(stdout.text).toBe("a is 1\n");
  });

  it("prints errors to stderr only: JSON in JSON mode", () => {
    const stdout = new MemoryStream();
    const stderr = new MemoryStream();
    new Output("json", stdout, stderr).error(authError("Not logged in.", "auth_required", 401));
    expect(stdout.text).toBe("");
    expect(JSON.parse(stderr.text)).toEqual({ error: { code: "auth_required", message: "Not logged in.", status: 401 } });
  });

  it("prints errors to stderr only: text in human mode", () => {
    const stdout = new MemoryStream(true);
    const stderr = new MemoryStream(true);
    new Output("human", stdout, stderr).error(new Error("boom"));
    expect(stdout.text).toBe("");
    expect(stderr.text).toBe("error: boom\n");
  });
});
