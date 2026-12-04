import { createInterface } from "node:readline";
import { agentRun } from "../agent-run.js";
import { LONG_TIMEOUT_SECONDS } from "../config.js";
import { agentRuntime, nodeHost, type CommandContext, type Host } from "../context.js";
import { Pen } from "../style.js";
import {
  NPM_UPDATE,
  agentNotAllowed,
  buildName,
  checkPath,
  fetchNewest,
  getFromSite,
  gunzipBuild,
  installMethod,
  ranFile,
  NPX_LATEST,
  isProgram,
  newer,
  parseVersionOutput,
  refusal,
  replaceFile,
  saveCheck,
  sha256Hex,
  sumFor,
  updateFailed,
  updateSite,
  type InstallMethod,
} from "../update.js";
import { VERSION } from "../version.js";
import { serviceRuns, type Service } from "../agent/service.js";
import { companionService } from "./agent.js";
import type { CommandModule } from "./types.js";

/** `nocal update --json` output. Public contract: add fields only. */
export interface UpdateOutput {
  /** The newest version the site names. */
  version: string;
  /** The version that ran this command. */
  was: string;
  /** True when this command put the newest nocal in place. */
  updated: boolean;
  /** How this nocal was installed: `binary` (install.sh or install.ps1) or `npm`. */
  method: Exclude<InstallMethod, "source" | "npx">;
}

export const updateCommand: CommandModule = (program, ctx) => {
  program
    .command("update")
    .description("Get the newest nocal and put it in place of this one")
    .addHelpText(
      "after",
      `
A nocal from install.sh or install.ps1 downloads the newest build from
https://nocal.app (or NOCAL_UPDATE_SITE), gzip-compressed when the release
has it, checks it against the release's SHA256SUMS, runs it once, and only
then puts it in place of this file.
Nothing changes when a step fails.

After an update, a registered agent companion (nocal agent install) is
restarted, so it runs the new nocal.

A nocal from npm updates with npm:

  ${NPM_UPDATE}

At a terminal, nocal offers to run that for you. On Windows it only
prints the command: npm can't replace a nocal.exe that is running.

An AI agent may not run this command (error code agent_not_allowed).`,
    )
    .action(async () => {
      await runUpdate(ctx);
    });
};

async function runUpdate(ctx: CommandContext): Promise<void> {
  const { runtime } = ctx;
  const out = ctx.output();
  const json = out.mode === "json";
  const pen = Pen.for(runtime.stdout, runtime.env);
  const marker = agentRun(runtime.env);
  if (marker) throw agentNotAllowed("nocal update", marker);
  const host = runtime.host ?? nodeHost();
  const method = installMethod(host);
  if (method === "npx") {
    // npx's cache is not an install: replacing it would change nothing the person runs next.
    throw updateFailed(
      `This nocal runs from npx (or pnpm dlx, yarn dlx or bunx), so there is nothing to update. Run the newest with ${NPX_LATEST}, or install it: ${NPM_UPDATE}`,
    );
  }
  if (method === "source") {
    throw updateFailed(
      `This nocal runs from a source checkout (${host.scriptPath}). Update it with git pull, then npm run build.`,
    );
  }
  const site = updateSite(runtime.env);
  let binaryFile: string | undefined;
  let build: string | undefined;
  if (method === "binary") {
    // Check before any download: a link or a read-only file can't be replaced.
    const ran = ranFile(host, runtime.env.PATH);
    for (const file of [ran, host.execPath]) {
      const why = file && (file === host.execPath || isLink(file)) ? refusal(file) : undefined;
      if (why) throw updateFailed(why);
    }
    binaryFile = host.execPath;
    build = buildName(host.platform, host.arch);
    if (!build) throw updateFailed(`There is no nocal build for this computer (${host.platform} ${host.arch}).`);
  }

  const newest = await fetchNewest(runtime.fetch, site, ctx.timeoutMs());
  if (!newest) throw updateFailed(`${site} did not send a nocal version. Try again later.`);
  saveCheck(checkPath(runtime.env), { checked: Math.floor(runtime.now() / 1000), newest });

  const result = (updated: boolean, text: string) =>
    out.result<UpdateOutput>({ version: newest, was: VERSION, updated, method }, () => pen.ok(text));

  if (!newer(newest, VERSION)) {
    result(false, `nocal ${VERSION} is the newest.`);
    return;
  }

  if (method === "npm") {
    if (await npmUpdate(ctx, host, newest, json, pen)) await restartCompanion(ctx, await companion(ctx, host, host.scriptPath));
    return;
  }

  const name = build!;
  const longMs = Math.max(ctx.timeoutMs(), LONG_TIMEOUT_SECONDS * 1000);
  const sumsReply = await getFromSite(runtime.fetch, `${site}/cli/SHA256SUMS`, ctx.timeoutMs());
  const sums = sumsReply.ok ? await sumsReply.text() : "";
  const bytes = (await downloadGzip(ctx, site, name, sums, longMs)) ?? (await downloadRaw(ctx, site, name, sums, longMs));

  const check = async (file: string) => {
    const ran = await host.run(file, ["--version"], { timeoutMs: 30_000 });
    const said = ran.stdout.trim();
    if (ran.code !== 0 || parseVersionOutput(said) !== newest) {
      throw updateFailed(
        ran.code === -1
          ? "The new nocal did not run on this computer. Nothing was changed."
          : `The new nocal did not run as it should (it said ${JSON.stringify(said.slice(0, 80))}). Nothing was changed.`,
      );
    }
  };
  const service = await companion(ctx, host, binaryFile!);
  // Windows: the companion may still run from nocal.exe.old, which can't be
  // removed while it runs. Stop it just before the swap; it starts again below.
  let stopped = false;
  const beforeSwap = service?.stop
    ? async () => {
        stopped = true;
        await service.stop!().catch(() => undefined);
      }
    : undefined;
  try {
    await replaceFile(binaryFile!, bytes, host.platform, check, beforeSwap);
  } catch (err) {
    // The update failed after the companion was stopped: start it again.
    if (stopped) await restartCompanion(ctx, service);
    throw err;
  }
  result(true, `Updated nocal from ${VERSION} to ${newest}.`);
  await restartCompanion(ctx, service);
}

/**
 * The build from its `.gz` file, checked against SHA256SUMS and unpacked.
 * Undefined when the release has no `.gz` (a release before 0.2.3), the
 * site does not serve it, or it does not unpack to a program: then the
 * caller gets the raw build.
 */
async function downloadGzip(ctx: CommandContext, site: string, name: string, sums: string, longMs: number): Promise<Uint8Array | undefined> {
  const gzName = `${name}.gz`;
  const want = sumFor(sums, gzName);
  if (!want) return undefined;
  const reply = await getFromSite(ctx.runtime.fetch, `${site}/cli/${gzName}`, longMs);
  if (reply.status === 404) return undefined;
  if (!reply.ok) throw updateFailed(`Can't get nocal from ${site} (HTTP ${reply.status}). Try again later.`);
  const packed = new Uint8Array(await reply.arrayBuffer());
  if (want !== sha256Hex(packed)) {
    throw updateFailed(`The nocal build from ${site} does not match its SHA256SUMS. Nothing was changed. Try again later.`);
  }
  // The .gz matched its checksum, so a failed unpack is this program's zlib,
  // not a bad download: get the raw build, which is checked on its own.
  const bytes = gunzipBuild(packed);
  return bytes && isProgram(bytes) ? bytes : undefined;
}

/** The raw (not compressed) build, checked against SHA256SUMS. */
async function downloadRaw(ctx: CommandContext, site: string, name: string, sums: string, longMs: number): Promise<Uint8Array> {
  const reply = await getFromSite(ctx.runtime.fetch, `${site}/cli/${name}`, longMs);
  if (reply.status === 404) throw updateFailed(`${site} has no nocal build for this computer (${name}).`);
  if (!reply.ok) throw updateFailed(`Can't get nocal from ${site} (HTTP ${reply.status}). Try again later.`);
  const bytes = new Uint8Array(await reply.arrayBuffer());
  if (!isProgram(bytes)) throw updateFailed(`${site} did not send a nocal program. Nothing was changed.`);
  const want = sumFor(sums, name);
  if (!want) throw updateFailed(`${site} has no checksum for ${name}. Nothing was changed. Try again later.`);
  if (want !== sha256Hex(bytes)) {
    throw updateFailed(`The nocal build from ${site} does not match its SHA256SUMS. Nothing was changed. Try again later.`);
  }
  return bytes;
}

/**
 * The registered agent companion service, when it runs `file` (this binary,
 * or this npm install's script), or null. Every nocal on the computer shares
 * the service's name, so a companion that runs another nocal is left alone.
 * The service file is read first, so the service manager is asked only
 * about this nocal's companion. Never fails the update.
 */
async function companion(ctx: CommandContext, host: Host, file: string | undefined): Promise<Service | null> {
  try {
    const agent = agentRuntime(ctx.runtime.agent);
    const service = companionService(ctx, agent, host);
    if (!service || !file || !(await serviceRuns(service, file))) return null;
    return (await service.registered()) ? service : null;
  } catch {
    return null;
  }
}

/** Restarts the companion so it runs the new nocal. A failure is a note, not an error. */
async function restartCompanion(ctx: CommandContext, service: Service | null): Promise<void> {
  if (!service) return;
  const pen = Pen.for(ctx.runtime.stderr, ctx.runtime.env);
  try {
    await service.restart();
    ctx.output().note("Restarted the nocal agent companion, so it runs the new nocal.");
  } catch (err) {
    ctx.output().note(
      pen.caution(`Could not restart the nocal agent companion: ${(err as Error).message}. Run \`nocal agent install\` to start it again.`),
    );
  }
}

function isLink(file: string): boolean {
  return refusal(file)?.includes(" is a link to ") ?? false;
}

/**
 * An npm install: never replace files npm owns. Run npm after a yes at a
 * terminal, else print the command. True when npm updated it.
 */
async function npmUpdate(ctx: CommandContext, host: Host, newest: string, json: boolean, pen: Pen): Promise<boolean> {
  const { runtime } = ctx;
  const out = ctx.output();
  const stdinTTY = Boolean((runtime.stdin as { isTTY?: boolean }).isTTY);
  const canAsk = !json && !runtime.env.CI && stdinTTY && Boolean(runtime.stdout.isTTY);
  const result = (updated: boolean, text: string) =>
    out.result<UpdateOutput>({ version: newest, was: VERSION, updated, method: "npm" }, () => text);
  if (canAsk) {
    runtime.stdout.write(`${pen.bold(`nocal ${newest} is out`)} ${pen.dim(`(you have ${VERSION}). This nocal came from npm.`)}\n`);
    runtime.stdout.write(`${pen.cmd(NPM_UPDATE)}\n${pen.dim("Type y to run it. Enter skips.")}\n${pen.prompt()} `);
    const answer = await readLine(runtime.stdin);
    if (/^(y|yes)$/i.test(answer.trim())) {
      const ran = await host.run("npm", ["install", "-g", "@nocal/cli@latest"], { inherit: true });
      if (ran.code !== 0) throw updateFailed(`npm did not finish (exit ${ran.code}). Run it yourself: ${NPM_UPDATE}`);
      result(true, pen.ok(`Updated nocal from ${VERSION} to ${newest}.`));
      return true;
    }
  }
  result(false, `${pen.caution(`nocal ${newest} is out (you have ${VERSION}). This nocal came from npm. Update it with:`)}\n${pen.cmd(NPM_UPDATE)}`);
  return false;
}

function readLine(stdin: NodeJS.ReadableStream): Promise<string> {
  const rl = createInterface({ input: stdin, terminal: false });
  return new Promise((resolve) => {
    let done = false;
    const finish = (line: string) => {
      if (done) return;
      done = true;
      rl.close();
      resolve(line);
    };
    rl.once("line", finish);
    rl.once("close", () => finish(""));
  });
}
