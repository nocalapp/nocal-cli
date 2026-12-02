import { Command, CommanderError } from "commander";
import { commands } from "./commands/index.js";
import type { CommandModule } from "./commands/types.js";
import { createContext, type GlobalOptions, type Runtime } from "./context.js";
import { CliError, ExitCode, SilentExit, usageError } from "./errors.js";
import { Output, resolveOutputMode, toCliError } from "./output.js";
import { specCommands } from "./spec/run.js";
import { startNotice } from "./update.js";
import { VERSION } from "./version.js";
import { configDir, normalizeBaseUrl } from "./config.js";
import { ConfigFile, configPath, profileFromArgv, resolveProfileName, type OutputPreference } from "./config-file.js";

export interface ProgramOptions {
  /**
   * The command modules to register. Default: every curated command, then
   * the generated commands (they join curated nouns, so they come last).
   * Tests pass their own.
   */
  modules?: CommandModule[];
  /** Where Commander writes help it prints for an error. Default: stderr. */
  writeErr?: (text: string) => void;
}

export function buildProgram(runtime: Runtime, options: ProgramOptions = {}): Command {
  const program = new Command("nocal");
  const ctx = createContext(runtime, () => program.opts<GlobalOptions>());

  program
    .description("Use nocal from the command line: for scripts and coding agents.")
    .version(VERSION, "--version", "Print the CLI version")
    .option("--json", "Print JSON (the default when stdout is not a terminal)")
    .option("--api-url <url>", "API base URL (or set NOCAL_API_URL)")
    .option("--profile <name>", "Use this profile's login and settings (or set NOCAL_PROFILE; default: default)")
    .helpOption("-h, --help", "Show help")
    .helpCommand("help [command]", "Show help for a command")
    .showSuggestionAfterError(true)
    .configureHelp({ showGlobalOptions: true })
    .exitOverride()
    .configureOutput({
      writeOut: (s) => runtime.stdout.write(s),
      writeErr: options.writeErr ?? ((s) => runtime.stderr.write(s)),
      // main() prints usage errors itself, so JSON mode gets JSON.
      outputError: () => undefined,
    })
    .addHelpText(
      "after",
      `
Environment:
  NOCAL_TOKEN      Use this OAuth access token instead of a saved login (CI, SSH).
                   It applies to the default API or NOCAL_API_URL, not --api-url.
  NOCAL_API_URL    API base URL (default https://api.nocal.app)
  NOCAL_AUTH_URL   OAuth server base URL for new logins (default https://auth.nocal.app,
                   or the API URL when NOCAL_API_URL is set)
  NOCAL_PROFILE    Profile to use when --profile is not given (default: default)
  NOCAL_CONFIG_DIR Where config.json and the saved logins live (default
                   $XDG_CONFIG_HOME/nocal, else ~/.config/nocal)
  NOCAL_TIMEOUT    Seconds to wait for each HTTP request (default 30; file
                   uploads and downloads wait at least 10 minutes)
  NOCAL_NO_UPDATE_CHECK  Set to 1 to turn off the update notice
  NOCAL_UPDATE_SITE      Where nocal update gets builds (default https://nocal.app)
  NOCAL_AGENT      Set when an AI agent runs nocal: no update notice, and
                   no nocal update or setup --yes. NOCAL_AGENT=0 says a
                   person runs it, and wins over other agent variables

Settings come from a flag, then its environment variable, then the
profile's config.json (see \`nocal config --help\`), then the default.

Exit codes:
  0 ok, 1 error, 2 usage, 3 auth, 4 API error, 5 network, 6 conflict

Start with \`nocal setup\`. At a terminal, every 4 hours, nocal asks
https://nocal.app whether a newer nocal is out, and says so after a command.
It sends only the nocal version. Turn it off with NOCAL_NO_UPDATE_CHECK=1.
Update with \`nocal update\`.`,
    );

  for (const register of options.modules ?? [...commands, specCommands]) register(program, ctx);
  return program;
}

/** Run the CLI with user arguments (no `node` or script path). Returns the exit code. */
export async function main(argv: string[], runtime: Runtime, options: Omit<ProgramOptions, "writeErr"> = {}): Promise<number> {
  // The update notice: checks in the background, prints after the command.
  const notice = startNotice(runtime, argv);
  try {
    return await run(argv, runtime, options);
  } finally {
    await notice?.finish();
  }
}

async function run(argv: string[], runtime: Runtime, options: Omit<ProgramOptions, "writeErr">): Promise<number> {
  // Commander prints help to stderr when a command is missing. Hold it, so
  // JSON mode prints only the JSON error.
  let errorHelp = "";
  const program = buildProgram(runtime, { ...options, writeErr: (s) => void (errorHelp += s) });
  const output = () =>
    new Output(
      resolveOutputMode({ json: argv.includes("--json"), isTTY: runtime.stdout.isTTY, preference: savedOutput(argv, runtime) }),
      runtime.stdout,
      runtime.stderr,
    );
  try {
    // `nocal help help`: Commander has no "help" subcommand to find, so
    // it would report an unknown command. Show the help instead.
    if (argv.length === 0 || (argv[0] === "help" && argv.slice(1).every((arg) => arg === "help"))) {
      program.outputHelp();
      return ExitCode.Ok;
    }
    await program.parseAsync(argv, { from: "user" });
    return ExitCode.Ok;
  } catch (err) {
    if (err instanceof SilentExit) return err.exitCode;
    const out = output();
    if (err instanceof CommanderError) {
      if (err.exitCode === 0) return ExitCode.Ok; // --help, --version, help
      if (err.code === "commander.help") {
        // No command given (`nocal --json`, a bare command group) or
        // `nocal help <unknown>`. Commander's message is "(outputHelp)".
        if (out.mode === "human") runtime.stderr.write(errorHelp);
        out.error(missingCommandError(program, argv));
        return ExitCode.Usage;
      }
      out.error(usageError(commanderMessage(err.message)));
      return ExitCode.Usage;
    }
    const cli = toCliError(err);
    out.error(cli);
    return cli.exitCode;
  }
}

/** "error: unknown option '--x'\n(Did you mean --y?)" -> "Unknown option '--x' (Did you mean --y?)" */
export function commanderMessage(message: string): string {
  const text = message
    .replace(/^error: /, "")
    .replace(/\s*\n\s*/g, " ")
    .trim();
  return text.charAt(0).toUpperCase() + text.slice(1);
}

function missingCommandError(program: Command, argv: string[]): CliError {
  const words = argv.filter((arg) => !arg.startsWith("-"));
  if (words[0] === "help" && words.length > 1) {
    return usageError(`Unknown command "${words.slice(1).join(" ")}". Run \`nocal --help\` to see the commands.`);
  }
  // Find the deepest command group the arguments name, for the hint.
  const path: string[] = [];
  let current = program;
  for (const word of words) {
    const next = current.commands.find((c) => c.name() === word || c.aliases().includes(word));
    if (!next) break;
    path.push(next.name());
    current = next;
  }
  const helpCommand = ["nocal", ...path, "--help"].join(" ");
  return usageError(`Pass a command. Run \`${helpCommand}\` to see them.`);
}

/** The profile's `output` setting for printing an error, or undefined if it cannot be read. */
function savedOutput(argv: string[], runtime: Runtime): OutputPreference | undefined {
  try {
    const profile = resolveProfileName(profileFromArgv(argv), runtime.env);
    const file = runtime.configFile ?? new ConfigFile(configPath(configDir(runtime.env)));
    return file.profile(profile, normalizeBaseUrl).output;
  } catch {
    return undefined;
  }
}
