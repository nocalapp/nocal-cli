/**
 * Which web pages may talk to the companion, and which MCP servers a run may
 * use. The origins match the nocal web app's allow-list.
 */
import { DEFAULT_API_URL, isLoopbackHost } from "../config.js";
import { usageError } from "../errors.js";

/** The nocal web app. */
export const PRODUCTION_APP_ORIGIN = "https://go.nocal.app";

/**
 * The origins allowed by default: the web app only. A local web app
 * (for example on http://localhost:5175) must be added with `--app-url` or
 * `--allow-origin`, so no local page can use the companion by default.
 */
export const DEFAULT_ALLOWED_ORIGINS: readonly string[] = [PRODUCTION_APP_ORIGIN];

/** The companion's default port. Not a port any nocal dev server uses. */
export const DEFAULT_COMPANION_PORT = 47821;

/** Parse an exact web origin (`https://host[:port]`, no path). Plain http only for loopback. */
export function parseOrigin(value: string, source: string): string {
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
  if (url.username || url.password) throw usageError(`${source} must not hold a user name or password: ${value}`);
  return url.origin;
}

/** True when `origin` is on the list. Compared exactly: no wildcards. */
export function originAllowed(origin: string | undefined, allowed: ReadonlySet<string>): origin is string {
  return typeof origin === "string" && allowed.has(origin);
}

/**
 * The Host header must name this server on a loopback name. That blocks DNS
 * rebinding, where a page's own host name later points at 127.0.0.1.
 */
export function hostAllowed(host: string | undefined, port: number): boolean {
  if (!host) return false;
  const h = host.toLowerCase();
  return h === `127.0.0.1:${port}` || h === `localhost:${port}`;
}

/**
 * The MCP URL a run may connect to: the `/mcp` path of nocal's API (the
 * default, plus `--api-url` or NOCAL_API_URL). A loopback MCP URL is allowed
 * only when a configured API URL is itself loopback on the same port, so a
 * paired page cannot point the CLI at some other local server.
 */
export function mcpUrlAllowed(value: string, apiUrls: readonly string[]): boolean {
  let url: URL;
  try {
    url = new URL(value);
  } catch {
    return false;
  }
  if (url.username || url.password || url.search || url.hash) return false;
  if (url.pathname !== "/mcp" && url.pathname !== "/mcp/") return false;
  if (url.protocol !== "https:" && url.protocol !== "http:") return false;
  const configured: URL[] = [];
  for (const api of [DEFAULT_API_URL, ...apiUrls]) {
    try {
      configured.push(new URL(api));
    } catch {
      // Skips a bad URL.
    }
  }
  if (isLoopbackHost(url.hostname)) {
    // localhost and 127.0.0.1 name the same server.
    return configured.some((api) => isLoopbackHost(api.hostname) && api.protocol === url.protocol && api.port === url.port);
  }
  return url.protocol === "https:" && configured.some((api) => api.origin === url.origin);
}
