#!/usr/bin/env node
// A fake `claude` for tests. It never calls a model. FAKE_CLAUDE_MODE picks
// what it does; FAKE_CLAUDE_OUT gets its argv, cwd and stdin as JSON.
import { readFileSync, writeFileSync } from "node:fs";
import { spawn } from "node:child_process";

const args = process.argv.slice(2);
if (args[0] === "--version") {
  console.log("2.1.333 (Claude Code)");
  process.exit(0);
}
if (args[0] === "auth") {
  console.log(JSON.stringify({ loggedIn: process.env.FAKE_CLAUDE_LOGGED_IN !== "false" }));
  process.exit(0);
}
const mode = process.env.FAKE_CLAUDE_MODE || "ok";
let stdin = "";
process.stdin.on("data", (c) => (stdin += c));
process.stdin.on("end", () => {
  if (process.env.FAKE_CLAUDE_OUT) {
    const i = args.indexOf("--mcp-config");
    writeFileSync(
      process.env.FAKE_CLAUDE_OUT,
      JSON.stringify({
        args,
        cwd: process.cwd(),
        stdin,
        mcp: JSON.parse(readFileSync(args[i + 1], "utf8")),
        disableClaudeMds: process.env.CLAUDE_CODE_DISABLE_CLAUDE_MDS ?? null,
      }),
    );
  }
  const out = (v) => process.stdout.write(JSON.stringify(v) + "\n");
  if (mode === "ok") {
    out({ type: "system", subtype: "init", model: "claude-test" });
    out({ type: "assistant", message: { content: [{ type: "text", text: "First." }, { type: "tool_use", name: "x" }] } });
    process.stdout.write("not json\n");
    out({ type: "assistant", message: { content: [{ type: "text", text: "Second." }] } });
    out({ type: "result", subtype: "success", is_error: false, result: "Second.", usage: { input_tokens: 10, output_tokens: 5 } });
    process.exit(0);
  }
  if (mode === "fail") {
    process.stderr.write("line 1\nNot logged in. Please run /login\n");
    process.exit(1);
  }
  if (mode === "hang") {
    out({ type: "system", subtype: "init", model: "claude-test" });
    // A child in the same group, which a stop must also end.
    const child = spawn(process.execPath, ["-e", "setInterval(() => {}, 1000)"], { stdio: "ignore" });
    if (process.env.FAKE_CLAUDE_CHILD) writeFileSync(process.env.FAKE_CLAUDE_CHILD, String(child.pid));
    setInterval(() => {}, 1000);
  }
});
