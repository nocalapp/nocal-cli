declare const __NOCAL_CLI_VERSION__: string;

/** The CLI version. The build injects it from package.json. */
export const VERSION: string = __NOCAL_CLI_VERSION__;

/** The User-Agent sent on every request, e.g. `nocal-cli/0.1.0 (darwin; node 20.11.0)`. */
export function userAgent(
  platform: string = process.platform,
  nodeVersion: string = process.versions.node,
): string {
  return `nocal-cli/${VERSION} (${platform}; node ${nodeVersion})`;
}
