import { homedir } from "node:os";
import { join } from "node:path";
import { usageError } from "./errors.js";

export type Env = Record<string, string | undefined>;

// From the Raycast extension's defaults (nocal-raycast-extension/package.json).
export const DEFAULT_API_URL = "https://api.nocal.app";
export const DEFAULT_AUTH_URL = "https://auth.nocal.app";

export interface Endpoints {
  /** REST API base URL, no trailing slash. */
  apiUrl: string;
  /** OAuth server base URL, no trailing slash. */
  authUrl: string;
  authorizeUrl: string;
  tokenUrl: string;
  revokeUrl: string;
}

/**
 * Resolve the API and auth URLs.
 *
 * API URL: `--api-url`, then `NOCAL_API_URL`, then the profile's `api_url`
 * in config.json, then the default.
 * Auth URL: `NOCAL_AUTH_URL`, then the API URL if it was overridden (a local
 * or staging API serves `/oauth/` itself), then the default.
 */
export function resolveEndpoints(options: { apiUrlFlag?: string; env: Env; apiUrlConfig?: string }): Endpoints {
  // The profile's api_url is already checked (see config-file.ts).
  const override = options.apiUrlFlag || options.env.NOCAL_API_URL || options.apiUrlConfig || undefined;
  const apiUrl = override
    ? normalizeBaseUrl(
        override,
        options.apiUrlFlag ? "--api-url" : options.env.NOCAL_API_URL ? "NOCAL_API_URL" : "api_url in config.json",
      )
    : DEFAULT_API_URL;
  const authOverride = options.env.NOCAL_AUTH_URL || undefined;
  const authUrl = authOverride
    ? normalizeBaseUrl(authOverride, "NOCAL_AUTH_URL")
    : override
      ? apiUrl
      : DEFAULT_AUTH_URL;
  return { apiUrl, ...authEndpoints(authUrl) };
}

/**
 * The auth server for a saved login that has no `auth_url` (saved by an
 * early build). It never comes from NOCAL_AUTH_URL: production logins use
 * the production auth server, others the API URL itself.
 */
export function legacyAuthUrl(apiUrl: string): string {
  return apiUrl === DEFAULT_API_URL ? DEFAULT_AUTH_URL : apiUrl;
}

/** The OAuth endpoints under an auth server base URL. */
export function authEndpoints(authUrl: string): Omit<Endpoints, "apiUrl"> {
  return {
    authUrl,
    authorizeUrl: `${authUrl}/oauth/authorize/`,
    tokenUrl: `${authUrl}/oauth/token/`,
    revokeUrl: `${authUrl}/oauth/revoke_token/`,
  };
}

/**
 * Check and normalize an API or auth base URL. It must be https. Plain http
 * is allowed only for a loopback host, so tokens never cross a network in
 * clear text.
 */
export function normalizeBaseUrl(value: string, source: string): string {
  let url: URL;
  try {
    url = new URL(value);
  } catch {
    throw usageError(`${source} is not a valid URL: ${value}`);
  }
  if (url.protocol !== "https:" && url.protocol !== "http:") {
    throw usageError(`${source} must be an http or https URL: ${value}`);
  }
  if (url.protocol === "http:" && !isLoopbackHost(url.hostname)) {
    throw usageError(`${source} must use https. Plain http is allowed only for localhost and 127.0.0.1: ${value}`);
  }
  return url.toString().replace(/\/+$/, "");
}

/** localhost, 127.0.0.0/8 and ::1. */
export function isLoopbackHost(hostname: string): boolean {
  const host = hostname.toLowerCase();
  if (host === "localhost" || host === "[::1]") return true;
  return /^127\.\d{1,3}\.\d{1,3}\.\d{1,3}$/.test(host);
}

export const DEFAULT_TIMEOUT_SECONDS = 30;

/**
 * The least time a file upload or download gets (`notes import`,
 * `notes export`, `nocal api --output`): 10 minutes. A longer
 * `NOCAL_TIMEOUT` wins.
 */
export const LONG_TIMEOUT_SECONDS = 600;

/**
 * How long one HTTP request may take, in milliseconds. `NOCAL_TIMEOUT` (in
 * seconds), then the profile's `timeout` (seconds), then 30 seconds.
 */
export function requestTimeoutMs(env: Env, configSeconds?: number): number {
  const raw = env.NOCAL_TIMEOUT;
  if (raw === undefined || raw === "") return Math.round((configSeconds ?? DEFAULT_TIMEOUT_SECONDS) * 1000);
  const seconds = Number(raw);
  if (!isValidTimeoutSeconds(seconds)) throw usageError(`NOCAL_TIMEOUT ${TIMEOUT_RULE}: ${raw}`);
  return Math.round(seconds * 1000);
}

/** The longest timeout Node.js timers allow, in milliseconds (2^31 - 1). */
export const MAX_TIMEOUT_MS = 2_147_483_647;

/** What a timeout must be, for error messages. */
export const TIMEOUT_RULE = `must be a number of seconds from 0.001 to ${MAX_TIMEOUT_MS / 1000}`;

/**
 * True for a timeout in seconds that a Node.js timer can hold: at least
 * 1 millisecond and at most 2^31 - 1 milliseconds (about 24.8 days). A
 * larger value makes setTimeout fire at once.
 */
export function isValidTimeoutSeconds(seconds: unknown): seconds is number {
  if (typeof seconds !== "number" || !Number.isFinite(seconds)) return false;
  const ms = seconds * 1000;
  return ms >= 1 && ms <= MAX_TIMEOUT_MS;
}

/**
 * The directory for CLI config and credentials.
 * `NOCAL_CONFIG_DIR`, then `$XDG_CONFIG_HOME/nocal`, then `%APPDATA%\nocal`
 * on Windows, then `~/.config/nocal`.
 */
export function configDir(env: Env, platform: string = process.platform, home: string = homedir()): string {
  if (env.NOCAL_CONFIG_DIR) return env.NOCAL_CONFIG_DIR;
  if (env.XDG_CONFIG_HOME) return join(env.XDG_CONFIG_HOME, "nocal");
  if (platform === "win32" && env.APPDATA) return join(env.APPDATA, "nocal");
  return join(home, ".config", "nocal");
}

/**
 * True when NOCAL_TOKEN must not be sent: it belongs to the API in
 * NOCAL_API_URL (or the default API), so `--api-url`, or a profile
 * `api_url` for another API, turns it off.
 */
export function envTokenIgnoredFor(options: { apiUrlFlag?: string; env: Env; apiUrlConfig?: string }): boolean {
  if (options.apiUrlFlag) return true;
  if (options.env.NOCAL_API_URL) return false;
  return options.apiUrlConfig !== undefined && options.apiUrlConfig !== DEFAULT_API_URL;
}
