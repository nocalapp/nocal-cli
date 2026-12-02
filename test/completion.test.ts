import { spawnSync } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { buildProgram, main } from "../src/cli.js";
import { completionTree } from "../src/commands/completion.js";
import { fakeRuntime } from "./helpers.js";

function has(shell: string): boolean {
  return spawnSync(shell, ["-c", "exit 0"]).status === 0;
}

async function script(shell: string): Promise<string> {
  const { runtime, stdout } = fakeRuntime();
  expect(await main(["completion", shell], runtime)).toBe(0);
  return stdout.text;
}

let dir: string;
beforeAll(async () => {
  dir = await mkdtemp(join(tmpdir(), "nocal-cli-completion-"));
});
afterAll(async () => {
  await rm(dir, { recursive: true, force: true });
});

describe("completionTree", () => {
  const nodes = completionTree(buildProgram(fakeRuntime().runtime));
  const node = (path: string) => nodes.find((n) => n.path === path)!;

  it("lists curated and generated commands, and help", () => {
    const root = node("").subcommands.map((s) => s.name);
    expect(root).toEqual(expect.arrayContaining(["notes", "config", "completion", "api", "help"]));
    // `notes delete` is generated; `notes list` is curated.
    expect(node("notes").subcommands.map((s) => s.name)).toEqual(expect.arrayContaining(["list", "delete", "trash"]));
    expect(node("notes trash").subcommands.map((s) => s.name)).toContain("list");
  });

  it("gives each command its flags plus the global ones", () => {
    const names = node("api").options.flatMap((o) => o.names);
    expect(names).toEqual(expect.arrayContaining(["--paginate", "-H", "--header", "--json", "--profile", "--help", "-h"]));
    const input = node("api").options.find((o) => o.names.includes("--input"))!;
    expect(input).toMatchObject({ takesValue: true, file: true });
  });

  it("has the fixed values of arguments", () => {
    expect(node("completion").args).toEqual([["bash", "zsh", "fish"]]);
    expect(node("config get").args).toEqual([["api_url", "output", "org", "timeout"]]);
    expect(node("help").args[0]).toContain("notes");
  });
});

describe("nocal completion", () => {
  it("prints the script as plain text, even when piped", async () => {
    const text = await script("bash");
    expect(text).toMatch(/^# bash completion for nocal/);
    expect(text).toContain("complete -F _nocal nocal");
  });

  it("exits 2 for an unknown shell", async () => {
    const { runtime } = fakeRuntime();
    expect(await main(["completion", "tcsh"], runtime)).toBe(2);
  });

  it("fish: registers commands, flags and values for each path", async () => {
    const text = await script("fish");
    expect(text).toContain("complete -c nocal -f");
    expect(text).toContain("complete -c nocal -l profile -x");
    expect(text).toContain(`complete -c nocal -n '__nocal_is \\'notes\\'' -a 'list'`);
    expect(text).toContain(`-a 'bash zsh fish'`);
    expect(text).toMatch(/-n '__nocal_is \\'api\\'' -l input -r -F/);
  });

  it.skipIf(!has("bash"))("bash: completes commands, flags and values", async () => {
    const file = join(dir, "nocal.bash");
    await writeFile(file, await script("bash"));
    const run = (...words: string[]) => {
      const quoted = words.map((w) => `'${w}'`).join(" ");
      const result = spawnSync(
        "bash",
        ["-c", `source "$0"; COMP_WORDS=(nocal ${quoted}); COMP_CWORD=${words.length}; _nocal; echo "\${COMPREPLY[*]}"`, file],
        { encoding: "utf8" },
      );
      expect(result.stderr).toBe("");
      return result.stdout.trim().split(" ");
    };
    expect(run("no")).toEqual(["notes"]);
    expect(run("notes", "")).toEqual(expect.arrayContaining(["list", "delete", "trash"]));
    expect(run("--profile", "work", "notes", "tr")).toEqual(["trash"]);
    expect(run("completion", "")).toEqual(["bash", "zsh", "fish"]);
    expect(run("config", "set", "out")).toEqual(["output"]);
    expect(run("api", "GET", "/me/", "--pag")).toEqual(["--paginate"]);
    expect(run("help", "wh")).toEqual(["whoami"]);
  });

  it.skipIf(!has("zsh"))("zsh: parses, and completes with the zsh helpers", async () => {
    const file = join(dir, "_nocal");
    await writeFile(file, await script("zsh"));
    expect(spawnSync("zsh", ["-n", file]).status).toBe(0);
    const stubs = `
compdef() { :; }
_describe() { shift 3; print -rl -- \${(P)1}; }
compadd() { shift; print -rl -- \${(P)1}; }
_files() { print files; }
source "$1"
t() { words=(nocal "$@"); CURRENT=\${#words}; _nocal; }
t notes ""; print -r -- SEP
t notes list --qu; print -r -- SEP
t completion ""; print -r -- SEP
t api GET /x --input ""`;
    const result = spawnSync("zsh", ["-f", "-c", stubs, "zsh", file], { encoding: "utf8" });
    expect(result.stderr).toBe("");
    const [notes, flags, shells, input] = result.stdout.split("SEP\n").map((part) => part.trim().split("\n"));
    expect(notes).toContain("list:List your notes");
    expect(flags).toContain("--query:Search notes for this text (title and body)");
    expect(shells).toEqual(["bash", "zsh", "fish"]);
    expect(input).toEqual(["files"]);
  });
});
