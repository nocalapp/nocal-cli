import { CliError, ExitCode } from "./errors.js";

/**
 * The CLI never approves or rejects agent proposals (AGENTS.md rule 5). The
 * person decides in nocal. OAuth tokens cannot approve, but an app token in
 * NOCAL_TOKEN could, and an OAuth token with agent:write can reject. So the
 * API client refuses, for every command and every method, each path that
 * can decide a proposal:
 *
 * - The API's REST approve routes:
 *   `/agent/proposals/{id}/approve-all/` and
 *   `/agent/proposals/{id}/items/{item_id}/approve/`.
 * - The REST reject route: `/agent/proposals/{id}/items/{item_id}/reject/`.
 * - The REST undo route: `/agent/proposals/{id}/items/{item_id}/undo/`. It
 *   reverses a decision, so it is a decision too.
 * - The API's MCP endpoint `/mcp`. Its
 *   `proposal_decide` tool approves for an app caller. The CLI is not an MCP
 *   client, so it refuses the whole endpoint.
 */
const REFUSED_ROUTES = [
  /\/agent\/proposals\/[^/]+\/(?:approve-all|items\/[^/]+\/(?:approve|reject|undo))\/?$/,
  /\/mcp\/?$/,
];

/** Rounds of percent-decoding before we give up and refuse the path. */
export const MAX_DECODE_ROUNDS = 8;

/**
 * Percent-decode until the path stops changing. Returns undefined when it
 * still changes after `MAX_DECODE_ROUNDS` rounds.
 */
export function decodeUntilStable(path: string): string | undefined {
  let current = path;
  for (let round = 0; round <= MAX_DECODE_ROUNDS; round++) {
    const decoded = current.replace(/%([0-9a-f]{2})/gi, (_, hex: string) => String.fromCharCode(parseInt(hex, 16)));
    if (decoded === current) return current;
    current = decoded;
  }
  return undefined;
}

/**
 * Lowercase the path, treat `\` as `/`, drop empty and `.` segments, and
 * resolve `..`. The result starts with `/` and has no trailing slash. A
 * decoded `?` or `#` stays part of the path, as it would on the server.
 */
export function normalizeSegments(path: string): string {
  const segments: string[] = [];
  for (const segment of path.toLowerCase().replace(/\\/g, "/").split("/")) {
    if (segment === "" || segment === ".") continue;
    if (segment === "..") segments.pop();
    else segments.push(segment);
  }
  return `/${segments.join("/")}`;
}

/**
 * True when `pathname` (a URL path with no query or fragment) can approve
 * an agent proposal. It errs on the side of refusing: a path that does not
 * settle after `MAX_DECODE_ROUNDS` rounds of decoding counts as refused. The
 * match ignores case, takes an optional trailing slash, and allows a path
 * prefix.
 */
export function isApproveRoute(pathname: string): boolean {
  const decoded = decodeUntilStable(pathname);
  if (decoded === undefined) return true;
  const path = normalizeSegments(decoded);
  return REFUSED_ROUTES.some((route) => route.test(path));
}

/** Throw `approve_requires_nocal` (exit 2) when `url` can approve an agent proposal. */
export function assertNotApproveRoute(url: URL): void {
  if (!isApproveRoute(url.pathname)) return;
  throw new CliError(
    "The nocal CLI cannot approve or reject agent proposals. Approve or reject proposals in nocal. Give the user the review link.",
    { code: "approve_requires_nocal", exitCode: ExitCode.Usage },
  );
}
