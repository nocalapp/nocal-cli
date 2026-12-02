import { Command } from "commander";
import { describe, expect, it } from "vitest";
import { GLOBAL_FLAGS, RUNTIME_FLAGS } from "../scripts/reserved-flags.mjs";
import { buildProgram } from "../src/cli.js";
import { createContext } from "../src/context.js";
import { registerSpecCommands } from "../src/spec/run.js";
import type { CommandSpec } from "../src/spec/types.js";
import { fakeRuntime } from "./helpers.js";

// The generator refuses a schema field whose flag the CLI already uses. Its
// list lives in scripts/reserved-flags.mjs. These tests build the real
// program, so a new global or runtime flag fails here until the list has it.

const longNames = (command: Command) => command.options.map((o) => o.long?.replace(/^--/, "")).filter((n): n is string => !!n);

describe("reserved flags", () => {
  it("GLOBAL_FLAGS is exactly the nocal program's own flags", () => {
    const program = buildProgram(fakeRuntime().runtime);
    // Commander adds --help itself, outside program.options.
    expect([...longNames(program), "help"].sort()).toEqual([...GLOBAL_FLAGS].sort());
  });

  it("RUNTIME_FLAGS is exactly the flags a generated command adds itself", () => {
    // A spec with every runtime feature: a page, a JSON body, a download and a confirm.
    const spec: CommandSpec = {
      operationId: "thing_all",
      command: ["things", "all"],
      method: "POST",
      path: "/things/",
      summary: "All.",
      description: "All.",
      scopes: ["notes:write"],
      pathParams: [],
      query: [],
      body: { contentType: "json", required: false, inputOnly: false, fields: [] },
      response: { kind: "page" },
      destructive: true,
    };
    const binary: CommandSpec = { ...spec, operationId: "thing_file", command: ["things", "file"], body: null, response: { kind: "binary" }, destructive: false };
    const program = new Command("nocal");
    registerSpecCommands(program, createContext(fakeRuntime().runtime, () => ({})), [spec, binary]);
    const things = program.commands.find((c) => c.name() === "things")!;
    const flags = new Set(things.commands.flatMap(longNames));
    expect([...flags].sort()).toEqual([...RUNTIME_FLAGS].sort());
  });
});
