import { readFileSync } from "node:fs";
import { rm } from "node:fs/promises";
import { join } from "node:path";
import { TIMEOUT_RULE, isValidTimeoutSeconds, type Env } from "./config.js";
import { CliError, ExitCode, usageError } from "./errors.js";
import { hasOwn, isRecord } from "./json.js";
import { writePrivateJson, type PrivateFileOptions } from "./private-file.js";

/**
 * `config.json`: settings per profile, next to `credentials.json`.
 *
 * ```json
 * {"version": 1, "profiles": {"default": {"output": "json"}, "work": {"api_url": "https://..."}}}
 * ```
 *
 * Settings resolve in this order: a flag, then its environment variable,
 * then the profile's value in this file, then the built-in default.
 */

export const DEFAULT_PROFILE = "default";
export const CONFIG_FILE_NAME = "config.json";
export const CONFIG_FILE_VERSION = 1;

/** The keys `nocal config` knows. Public contract: add keys only. */
export const CONFIG_KEYS = ["api_url", "output", "org", "timeout"] as const;
export type ConfigKey = (typeof CONFIG_KEYS)[number];

export const OUTPUT_PREFERENCES = ["json", "text", "auto"] as const;
export type OutputPreference = (typeof OUTPUT_PREFERENCES)[number];

/** One profile's settings. A key that is not set is missing. */
export interface ProfileConfig {
  api_url?: string;
  output?: OutputPreference;
  org?: string;
  timeout?: number;
}

/** What each key does, for help text. */
export const CONFIG_KEY_HELP: Record<ConfigKey, string> = {
  api_url: "API base URL. NOCAL_API_URL and --api-url win over it.",
  output: "json, text or auto (the default: text on a terminal, JSON otherwise). --json wins over it.",
  org: "Organization id that commands with --org use when you leave out --org.",
  timeout: "Seconds to wait for each HTTP request. NOCAL_TIMEOUT wins over it.",
};

const PROFILE_NAME = /^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$/;

export function configPath(configDirectory: string): string {
  return join(configDirectory, CONFIG_FILE_NAME);
}

/** The profile name: `--profile`, then `NOCAL_PROFILE`, then `default`. */
export function resolveProfileName(flag: string | undefined, env: Env): string {
  const fromFlag = flag !== undefined;
  const name = fromFlag ? flag : env.NOCAL_PROFILE || DEFAULT_PROFILE;
  if (!PROFILE_NAME.test(name)) {
    throw usageError(
      `${fromFlag ? "--profile" : "NOCAL_PROFILE"} must be a profile name: letters, digits, - and _, starting with a letter or digit, at most 64 characters. Got: ${JSON.stringify(name)}`,
    );
  }
  return name;
}

export function isConfigKey(key: string): key is ConfigKey {
  return (CONFIG_KEYS as readonly string[]).includes(key);
}

/** A usage error (exit 2) for a key `nocal config` does not know. */
export function unknownKeyError(key: string): CliError {
  return usageError(`Unknown config key ${JSON.stringify(key)}. Use one of: ${CONFIG_KEYS.join(", ")}.`);
}

/**
 * Check a value for a key and return what to save. `source` names where it
 * came from, for the error message. `normalizeUrl` checks an `api_url`
 * (passed in to keep this module free of the URL rules).
 */
export function parseConfigValue(
  key: ConfigKey,
  raw: unknown,
  source: string,
  normalizeUrl: (value: string, source: string) => string,
): string | number {
  switch (key) {
    case "api_url":
      if (typeof raw !== "string" || !raw) throw usageError(`${source} must be a URL.`);
      return normalizeUrl(raw, source);
    case "output":
      if (typeof raw !== "string" || !(OUTPUT_PREFERENCES as readonly string[]).includes(raw)) {
        throw usageError(`${source} must be one of: ${OUTPUT_PREFERENCES.join(", ")}.`);
      }
      return raw;
    case "org": {
      const value = typeof raw === "number" ? String(raw) : raw;
      if (typeof value !== "string" || !value.trim()) throw usageError(`${source} must be an organization id.`);
      return value.trim();
    }
    case "timeout": {
      const value = typeof raw === "string" && raw.trim() !== "" ? Number(raw) : raw;
      if (!isValidTimeoutSeconds(value)) throw usageError(`${source} ${TIMEOUT_RULE}.`);
      return value;
    }
  }
}

interface ConfigData {
  version: number;
  profiles: Record<string, Record<string, unknown>>;
  [key: string]: unknown;
}

/**
 * Reads and writes `config.json`. Reads are synchronous, so the per-command
 * context can resolve settings on first use. Unknown top-level keys,
 * profiles and profile keys are kept on write, so an older CLI does not
 * drop what a newer one saved.
 */
export class ConfigFile {
  constructor(
    readonly filePath: string,
    private readonly options: PrivateFileOptions = {},
  ) {}

  /**
   * A profile's settings, checked. A value that is not valid (an edited
   * file) is a usage error that names the file. A missing profile has no
   * settings.
   */
  profile(name: string, normalizeUrl: (value: string, source: string) => string): ProfileConfig {
    const saved = this.savedProfile(this.read(), name);
    const config: Record<string, unknown> = {};
    for (const key of CONFIG_KEYS) {
      if (!hasOwn(saved, key) || saved[key] === null || saved[key] === undefined) continue;
      config[key] = parseConfigValue(key, saved[key], `${key} in profile ${name} of ${this.filePath}`, normalizeUrl);
    }
    return config as ProfileConfig;
  }

  /** Save one value. `value` must already be checked with `parseConfigValue`. */
  async set(profile: string, key: ConfigKey, value: string | number): Promise<void> {
    const data = this.read();
    this.assertVersion(data);
    if (!hasOwn(data.profiles, profile) || !isRecord(data.profiles[profile])) data.profiles[profile] = {};
    data.profiles[profile]![key] = value;
    await writePrivateJson(this.filePath, data, this.options);
  }

  /** Remove one value. Returns true if it was set. Deletes the file when nothing is left. */
  async unset(profile: string, key: ConfigKey): Promise<boolean> {
    const data = this.read();
    const saved = this.savedProfile(data, profile);
    if (!hasOwn(saved, key)) return false;
    this.assertVersion(data);
    delete saved[key];
    if (Object.keys(saved).length === 0) delete data.profiles[profile];
    const otherKeys = Object.keys(data).filter((k) => k !== "version" && k !== "profiles");
    if (Object.keys(data.profiles).length === 0 && otherKeys.length === 0) {
      await rm(this.filePath, { force: true });
    } else {
      await writePrivateJson(this.filePath, data, this.options);
    }
    return true;
  }

  private savedProfile(data: ConfigData, name: string): Record<string, unknown> {
    return hasOwn(data.profiles, name) && isRecord(data.profiles[name]) ? data.profiles[name]! : {};
  }

  private read(): ConfigData {
    let text: string;
    try {
      text = readFileSync(this.filePath, "utf8");
    } catch (err) {
      if ((err as NodeJS.ErrnoException).code === "ENOENT") return { version: CONFIG_FILE_VERSION, profiles: {} };
      throw err;
    }
    let parsed: unknown;
    try {
      parsed = JSON.parse(text);
    } catch {
      throw new CliError(`The config file is not valid JSON: ${this.filePath}. Fix it or delete it.`, {
        code: "error",
        exitCode: ExitCode.Error,
      });
    }
    if (!isRecord(parsed)) {
      throw new CliError(`The config file is not a JSON object: ${this.filePath}. Fix it or delete it.`, {
        code: "error",
        exitCode: ExitCode.Error,
      });
    }
    return {
      ...parsed,
      version: typeof parsed.version === "number" ? parsed.version : CONFIG_FILE_VERSION,
      profiles: isRecord(parsed.profiles) ? (parsed.profiles as ConfigData["profiles"]) : {},
    };
  }

  /** A newer CLI wrote a format this one does not know. Do not overwrite it. */
  private assertVersion(data: ConfigData): void {
    if (data.version > CONFIG_FILE_VERSION) {
      throw new CliError(
        `The config file ${this.filePath} was saved by a newer nocal CLI (format ${data.version}). Upgrade nocal to change it.`,
        { code: "error", exitCode: ExitCode.Error },
      );
    }
  }
}

/** A profile and its checked settings, as one command sees them. */
export interface Settings {
  profile: string;
  /** Read and checked on first use; a bad saved value throws a usage error. */
  readonly values: ProfileConfig;
  file: ConfigFile;
}

/** Find `--profile <name>` or `--profile=<name>` in raw arguments (for errors printed before parsing ends). */
export function profileFromArgv(argv: readonly string[]): string | undefined {
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i]!;
    if (arg === "--") return undefined;
    if (arg === "--profile") return argv[i + 1];
    if (arg.startsWith("--profile=")) return arg.slice("--profile=".length);
  }
  return undefined;
}
