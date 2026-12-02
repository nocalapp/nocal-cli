import { execFile, spawn } from "node:child_process";
import { homedir } from "node:os";
import { fileURLToPath } from "node:url";
import { createSession, type Session } from "./auth/session.js";
import { FileTokenStore, credentialsPath, type TokenStore } from "./auth/store.js";
import type { TokenClientOptions } from "./auth/oauth.js";
import { authEndpoints, configDir, envTokenIgnoredFor, normalizeBaseUrl, requestTimeoutMs, resolveEndpoints, type Endpoints, type Env } from "./config.js";
import { ApiClient } from "./http.js";
import { Output, resolveOutputMode, type OutStream } from "./output.js";
import { userAgent } from "./version.js";
import type { Exec } from "./agent/service.js";
import { checkHarness, locateHarness, type Located } from "./agent/detect.js";
import type { HarnessId, LocalHarness } from "./agent/types.js";
import { ConfigFile, configPath, resolveProfileName, type ProfileConfig, type Settings } from "./config-file.js";

/** Everything the CLI touches in the outside world. Tests pass fakes. */
export interface Runtime {
  stdout: OutStream;
  stderr: OutStream;
  stdin: NodeJS.ReadableStream;
  env: Env;
  fetch: typeof fetch;
  now: () => number;
  /** Open a URL in the user's browser. Resolves false if it could not. */
  openBrowser: (url: string) => Promise<boolean>;
  /** Overrides config.json (tests). Defaults to the file in the config directory. */
  configFile?: ConfigFile;
  /** Overrides the token store (tests). Defaults to the credentials file. */
  tokenStore?: TokenStore;
  /**
   * This nocal's own files and how to run programs. `nocal setup` and
   * `nocal update` use it. Tests pass a fake; without one, those commands
   * use the real machine.
   */
  host?: Host;
  /** Ask every 4 hours whether a newer nocal is out (see update.ts). Only the real runtime sets it. */
  updateNotice?: boolean;
  /**
   * `nocal agent`, and `setup` and `update` when they touch the companion.
   * Each field defaults to the real thing. Tests pass fakes, so no service is
   * ever registered and no server outlives a test.
   */
  agent?: Partial<AgentRuntime>;
}

/** What `nocal agent` touches outside the process, beyond `Host`. */
export interface AgentRuntime {
  uid: number;
  /** Runs a service command (launchctl, systemctl, schtasks, netstat, taskkill). */
  exec: Exec;
  /** Resolves when the process is told to stop (Ctrl-C, or the service manager). */
  untilStopped: () => Promise<void>;
  /** How long `nocal agent install` waits for the companion to answer. */
  answerWaitMs: number;
  /** `nocal ask`: checks one CLI (installed, version, logged in). */
  checkHarness: (id: HarnessId) => Promise<LocalHarness>;
  /** `nocal ask`: how to start one CLI. See `locateHarness` in detect.ts. */
  locateHarness: (id: HarnessId) => Promise<Located>;
  /** `nocal ask`: calls `stop` on Ctrl-C, SIGTERM or SIGHUP (the terminal closed). Returns a function that stops listening. */
  onInterrupt: (stop: () => void) => () => void;
  /**
   * `nocal ask`: calls `stop` when stdout's reader goes away (EPIPE), in
   * place of exiting at once, so the run can stop and report. Returns a
   * function that stops listening.
   */
  onBrokenPipe: (stop: () => void) => () => void;
}

/** This nocal's own files, and how to run another program. */
export interface Host {
  /** The program that runs: the nocal binary, or node for an npm install. */
  execPath: string;
  /** The JavaScript file that runs (dist/index.js), or a path inside the binary. */
  scriptPath: string;
  /** The first word of the command line, as typed (`nocal` or a path). */
  argv0: string;
  platform: NodeJS.Platform;
  /** `arm64` or `x64`. */
  arch: string;
  /** The home folder. */
  home: string;
  /**
   * Run a program. With `inherit`, it prints to this terminal (stdout and
   * stderr) and `stdout` is empty. It never reads stdin, so what the person
   * types meanwhile stays for the next question. Resolves with exit code -1 when it could
   * not start or ran past `timeoutMs`.
   */
  run(file: string, args: string[], options?: { inherit?: boolean; timeoutMs?: number }): Promise<{ code: number; stdout: string }>;
}

export interface GlobalOptions {
  json?: boolean;
  apiUrl?: string;
  /** `--profile`: picks a profile in config.json and credentials.json. */
  profile?: string;
}

/** What a command gets. Each piece is built on first use. */
export interface CommandContext {
  readonly runtime: Runtime;
  output(): Output;
  endpoints(): Endpoints;
  store(): TokenStore;
  /** Token client for the configured auth server. Use for a new login only. */
  tokenClient(): TokenClientOptions;
  /** Token client for a given auth server, such as the one a saved login came from. */
  tokenClientFor(authUrl: string): TokenClientOptions;
  /** Per-request timeout in milliseconds (`NOCAL_TIMEOUT`, in seconds). */
  timeoutMs(): number;
  /**
   * NOCAL_TOKEN, if it applies. It belongs to the API in NOCAL_API_URL (or
   * the default API), so `--api-url` turns it off, like gh ties GH_TOKEN to
   * its host.
   */
  envToken(): string | undefined;
  /** True when NOCAL_TOKEN is set but `--api-url` turns it off. */
  envTokenIgnored(): boolean;
  session(): Session;
  api(): ApiClient;
  /** The profile (`--profile`, `NOCAL_PROFILE`, `default`) and its config.json settings. */
  settings(): Settings;
  /**
   * One saved setting of the profile, read on first use. When NOCAL_API_URL
   * and NOCAL_TOKEN name the target, a config.json that cannot be read
   * gives undefined instead of an error.
   */
  setting<K extends keyof ProfileConfig>(key: K): ProfileConfig[K];
}

export function createContext(runtime: Runtime, globals: () => GlobalOptions): CommandContext {
  const memo = <T>(make: () => T): (() => T) => {
    let value: T | undefined;
    let made = false;
    return () => {
      if (!made) {
        value = make();
        made = true;
      }
      return value as T;
    };
  };

  // Settings resolve in this order: a global flag, then its environment
  // variable, then the profile's value in config.json, then the built-in
  // default. For example `--api-url`, then NOCAL_API_URL, then api_url,
  // then https://api.nocal.app. See resolveEndpoints().
  const ua = userAgent();
  const settings = memo((): Settings => {
    const profile = resolveProfileName(globals().profile, runtime.env);
    const file = runtime.configFile ?? new ConfigFile(configPath(configDir(runtime.env)));
    // Read on first use, so `nocal config set` can fix a bad saved value.
    const values = memo(() => file.profile(profile, normalizeBaseUrl));
    return {
      profile,
      file,
      get values() {
        return values();
      },
    };
  });
  // NOCAL_API_URL and NOCAL_TOKEN fully name the target (a CI job, say).
  // Then config.json only adds preferences, and a broken file must not
  // stop the command: its values fall back to the defaults.
  const envTarget = () => !globals().apiUrl && Boolean(runtime.env.NOCAL_API_URL) && Boolean(runtime.env.NOCAL_TOKEN);
  const setting = <K extends keyof ProfileConfig>(key: K): ProfileConfig[K] => {
    try {
      return settings().values[key];
    } catch (err) {
      if (envTarget()) return undefined;
      throw err;
    }
  };
  // Read api_url only when no flag or NOCAL_API_URL wins over it.
  const urlOptions = () => ({
    apiUrlFlag: globals().apiUrl,
    env: runtime.env,
    get apiUrlConfig() {
      return globals().apiUrl || runtime.env.NOCAL_API_URL ? undefined : setting("api_url");
    },
  });
  // A bad saved value must not stop errors (or `nocal config set`) from printing.
  const savedOutput = () => {
    try {
      return settings().values.output;
    } catch {
      return undefined;
    }
  };
  const output = memo(
    () =>
      new Output(
        resolveOutputMode({ json: globals().json, isTTY: runtime.stdout.isTTY, preference: savedOutput() }),
        runtime.stdout,
        runtime.stderr,
      ),
  );
  const endpoints = memo(() => resolveEndpoints(urlOptions()));
  const store = memo(
    () => runtime.tokenStore ?? new FileTokenStore(credentialsPath(configDir(runtime.env)), { profile: settings().profile }),
  );
  // NOCAL_TIMEOUT wins, so the file is read only without it.
  const timeoutMs = memo(() => requestTimeoutMs(runtime.env, runtime.env.NOCAL_TIMEOUT ? undefined : setting("timeout")));
  const envToken = () => (envTokenIgnoredFor(urlOptions()) ? undefined : runtime.env.NOCAL_TOKEN || undefined);
  const envTokenIgnored = () => Boolean(envTokenIgnoredFor(urlOptions()) && runtime.env.NOCAL_TOKEN);
  const tokenClientFor = (authUrl: string): TokenClientOptions => {
    const urls = authEndpoints(authUrl);
    return { fetch: runtime.fetch, tokenUrl: urls.tokenUrl, revokeUrl: urls.revokeUrl, userAgent: ua, timeoutMs: timeoutMs() };
  };
  const tokenClient = memo(() => tokenClientFor(endpoints().authUrl));
  const session = memo(() =>
    createSession({
      apiUrl: endpoints().apiUrl,
      envToken: envToken(),
      envTokenIgnored: envTokenIgnored(),
      store: store(),
      tokenClientFor,
      now: runtime.now,
      profile: settings().profile,
    }),
  );
  const api = memo(
    () =>
      new ApiClient({
        baseUrl: endpoints().apiUrl,
        session: session(),
        fetch: runtime.fetch,
        userAgent: ua,
        timeoutMs: timeoutMs(),
      }),
  );

  return { runtime, output, endpoints, store, tokenClient, tokenClientFor, timeoutMs, envToken, envTokenIgnored, session, api, settings, setting };
}

/** The real runtime: process streams, global fetch, and the OS browser opener. */
export function nodeRuntime(): Runtime {
  return {
    stdout: process.stdout,
    stderr: process.stderr,
    stdin: process.stdin,
    env: process.env,
    fetch: globalThis.fetch.bind(globalThis),
    now: () => Date.now(),
    openBrowser,
    host: nodeHost(),
    updateNotice: true,
  };
}

/** The real host: this process and child_process. */
export function nodeHost(): Host {
  let scriptPath = process.argv[1] ?? "";
  try {
    scriptPath = fileURLToPath(import.meta.url);
  } catch {
    // A path that is not a file URL (inside a compiled binary): keep argv[1].
  }
  return {
    execPath: process.execPath,
    scriptPath,
    argv0: process.argv0,
    platform: process.platform,
    arch: process.arch,
    home: homedir(),
    run: runProgram,
  };
}

/** The real `nocal agent` runtime, with any fields a test overrides. */
export function agentRuntime(overrides: Partial<AgentRuntime> = {}): AgentRuntime {
  return {
    uid: typeof process.getuid === "function" ? process.getuid() : 0,
    exec: (command, args) =>
      new Promise((resolve) => {
        execFile(command, [...args], { timeout: 30_000, windowsHide: true }, (error, stdout, stderr) => {
          const code = error ? (typeof error.code === "number" ? error.code : 1) : 0;
          resolve({ code, stdout: String(stdout), stderr: String(stderr) });
        });
      }),
    untilStopped: () =>
      new Promise((resolve) => {
        process.once("SIGINT", () => resolve());
        process.once("SIGTERM", () => resolve());
      }),
    answerWaitMs: 10_000,
    checkHarness: (id) => checkHarness(id),
    locateHarness: (id) => locateHarness(id),
    onInterrupt: (stop) => {
      const signals = ["SIGINT", "SIGTERM", "SIGHUP"] as const;
      for (const signal of signals) process.on(signal, stop);
      return () => {
        for (const signal of signals) process.off(signal, stop);
      };
    },
    onBrokenPipe: (stop) => deferBrokenPipe(stop),
    ...overrides,
  };
}

function runProgram(
  file: string,
  args: string[],
  options: { inherit?: boolean; timeoutMs?: number } = {},
): Promise<{ code: number; stdout: string }> {
  return new Promise((resolve) => {
    let stdout = "";
    try {
      const child = spawn(file, args, {
        stdio: options.inherit ? ["ignore", "inherit", "inherit"] : ["ignore", "pipe", "ignore"],
        // npm is npm.cmd on Windows, which needs a shell.
        shell: process.platform === "win32" && !/\.exe$/i.test(file),
        windowsHide: true,
      });
      const timer = options.timeoutMs ? setTimeout(() => child.kill(), options.timeoutMs) : undefined;
      child.stdout?.on("data", (chunk: Buffer) => {
        if (stdout.length < 10_000) stdout += chunk.toString("utf8");
      });
      child.once("error", () => {
        if (timer) clearTimeout(timer);
        resolve({ code: -1, stdout });
      });
      child.once("close", (code) => {
        if (timer) clearTimeout(timer);
        resolve({ code: code ?? -1, stdout });
      });
    } catch {
      resolve({ code: -1, stdout });
    }
  });
}

function openBrowser(url: string): Promise<boolean> {
  const [command, args] =
    process.platform === "darwin"
      ? ["open", [url]]
      : process.platform === "win32"
        ? ["rundll32", ["url.dll,FileProtocolHandler", url]]
        : ["xdg-open", [url]];
  return new Promise((resolve) => {
    try {
      const child = spawn(command, args as string[], { stdio: "ignore", detached: true });
      child.once("error", () => resolve(false));
      child.once("spawn", () => {
        child.unref();
        resolve(true);
      });
    } catch {
      resolve(false);
    }
  });
}

let brokenPipeHandler: (() => void) | null = null;

/**
 * While a run is active, a broken pipe calls `stop` instead of exiting at
 * once (see `exitQuietlyOnBrokenPipe`). Returns a function that ends it.
 */
export function deferBrokenPipe(stop: () => void): () => void {
  brokenPipeHandler = stop;
  return () => {
    if (brokenPipeHandler === stop) brokenPipeHandler = null;
  };
}

/**
 * When the reader of a pipe goes away (`nocal ... | head -1`), writes fail
 * with EPIPE. Exit quietly with the current exit code instead of crashing
 * with a stack trace, or, while a run is active, stop the run first (see
 * `deferBrokenPipe`). Other stream errors are rethrown.
 */
export function exitQuietlyOnBrokenPipe(
  streams: Array<{ on(event: "error", listener: (err: NodeJS.ErrnoException) => void): unknown }>,
  exit: (code: number) => void,
  currentExitCode: () => number = () => Number(process.exitCode ?? 0),
): void {
  for (const stream of streams) {
    stream.on("error", (err) => {
      // EIO: the terminal went away (after SIGHUP). Only a run stops for it.
      if (brokenPipeHandler && (err.code === "EPIPE" || err.code === "EIO")) {
        brokenPipeHandler();
        return;
      }
      if (err.code === "EPIPE") {
        exit(currentExitCode());
        return;
      }
      throw err;
    });
  }
}
