import { DEFAULT_TIMEOUT_SECONDS } from "../config.js";
import { isRecord } from "../json.js";
import { CliError, ExitCode, apiError, authError, networkError, stripControl } from "../errors.js";

/** The CLI's public OAuth client. It has no secret; PKCE protects the code exchange. */
export const CLIENT_ID = "nocal-cli";

/*
 * The CLI does not send `scope` in the authorize request. The auth server
 * then grants the default scopes it sets for the `nocal-cli` client. The
 * server can widen or narrow that cap without a CLI release. The CLI saves
 * the scope the token response grants.
 *
 * That default includes `agent:run` (for `nocal ask`) on an API that has
 * it. The CLI does not name the scope in the request: an auth server that
 * does not know a requested scope refuses the whole login
 * (`invalid_scope`), so naming it would break `nocal login` against an
 * older API. A login saved before the API added `agent:run` lacks it;
 * `nocal ask` then gets `insufficient_scope`, whose message says to run
 * `nocal login` once.
 */

/** The token endpoint response (RFC 6749 section 5.1). */
export interface TokenResponse {
  access_token: string;
  token_type?: string;
  expires_in?: number;
  refresh_token?: string;
  scope?: string;
}

/** The account a login belongs to, saved at login. */
export interface StoredUser {
  id: number;
  login_email: string;
}

/**
 * One saved login. The store keeps fields it does not know (a newer CLI may
 * have written them), so add fields here; never rename one.
 */
export interface StoredTokens {
  access_token: string;
  token_type: string;
  /** Unix time in milliseconds when the access token expires, if the server said. */
  expires_at?: number;
  refresh_token?: string;
  scope?: string;
  /**
   * The auth server this login came from. Refresh and revoke always use it,
   * so a changed NOCAL_AUTH_URL never receives this login's tokens.
   */
  auth_url?: string;
  user?: StoredUser;
  [key: string]: unknown;
}

/** The token endpoint answered with an OAuth error (RFC 6749 section 5.2). */
export class OAuthTokenError extends CliError {
  constructor(
    readonly oauthError: string,
    readonly description: string | undefined,
    status: number,
  ) {
    super(`The nocal auth server refused the request: ${stripControl(oauthError)}${description ? ` (${stripControl(description)})` : ""}`, {
      code: "auth_failed",
      exitCode: ExitCode.Auth,
      status,
    });
  }
}

export type FetchFn = typeof fetch;

export interface TokenClientOptions {
  fetch: FetchFn;
  tokenUrl: string;
  revokeUrl: string;
  userAgent: string;
  /** Per-request timeout in milliseconds. Default: 30 seconds. */
  timeoutMs?: number;
}

export function buildAuthorizeUrl(options: {
  authorizeUrl: string;
  redirectUri: string;
  state: string;
  codeChallenge: string;
  /** Leave unset to get the server's cap for this client. */
  scope?: string;
  clientId?: string;
}): string {
  const url = new URL(options.authorizeUrl);
  url.searchParams.set("response_type", "code");
  url.searchParams.set("client_id", options.clientId ?? CLIENT_ID);
  url.searchParams.set("redirect_uri", options.redirectUri);
  if (options.scope) url.searchParams.set("scope", options.scope);
  url.searchParams.set("state", options.state);
  url.searchParams.set("code_challenge", options.codeChallenge);
  url.searchParams.set("code_challenge_method", "S256");
  return url.toString();
}

export async function exchangeCode(
  client: TokenClientOptions,
  params: { code: string; codeVerifier: string; redirectUri: string },
): Promise<TokenResponse> {
  return tokenRequest(client, {
    grant_type: "authorization_code",
    client_id: CLIENT_ID,
    code: params.code,
    code_verifier: params.codeVerifier,
    redirect_uri: params.redirectUri,
  });
}

/** Refresh tokens rotate: the response carries a new refresh token that replaces the old one. */
export async function refreshTokens(client: TokenClientOptions, refreshToken: string): Promise<TokenResponse> {
  return tokenRequest(client, {
    grant_type: "refresh_token",
    client_id: CLIENT_ID,
    refresh_token: refreshToken,
  });
}

/** Revoke a token (RFC 7009). Returns false on any failure; logout goes on regardless. */
export async function revokeToken(
  client: TokenClientOptions,
  token: string,
  hint: "access_token" | "refresh_token",
): Promise<boolean> {
  try {
    const response = await client.fetch(client.revokeUrl, {
      method: "POST",
      headers: formHeaders(client.userAgent),
      body: new URLSearchParams({ token, token_type_hint: hint, client_id: CLIENT_ID }).toString(),
      signal: timeoutSignal(client),
      // Never follow a redirect with a token in the body.
      redirect: "error",
    });
    // Read the body so the connection is released; its content does not matter.
    await response.text().catch(() => undefined);
    return response.ok;
  } catch {
    return false;
  }
}

/**
 * Convert a token response to what we save. Keep the old refresh token if the
 * server sent none. Token fields the response lacks are set to undefined, so
 * a merge into the saved entry clears stale values (JSON drops undefined).
 */
export function toStoredTokens(tokens: TokenResponse, now: number, previousRefreshToken?: string): StoredTokens {
  return {
    access_token: tokens.access_token,
    token_type: tokens.token_type ?? "Bearer",
    expires_at: typeof tokens.expires_in === "number" ? now + tokens.expires_in * 1000 : undefined,
    refresh_token: tokens.refresh_token ?? previousRefreshToken ?? undefined,
    scope: tokens.scope || undefined,
  };
}

async function tokenRequest(client: TokenClientOptions, form: Record<string, string>): Promise<TokenResponse> {
  let response: Response;
  try {
    response = await client.fetch(client.tokenUrl, {
      method: "POST",
      headers: formHeaders(client.userAgent),
      body: new URLSearchParams(form).toString(),
      signal: timeoutSignal(client),
      // Never follow a redirect with a code or refresh token in the body.
      redirect: "error",
    });
  } catch (err) {
    throw networkError(client.tokenUrl, err);
  }

  let text: string;
  try {
    text = await response.text();
  } catch (err) {
    throw networkError(client.tokenUrl, err);
  }
  let body: unknown;
  try {
    body = text ? JSON.parse(text) : undefined;
  } catch {
    body = undefined;
  }

  if (!response.ok) {
    // Only a 400 or 401 with an OAuth error body (RFC 6749 section 5.2) is
    // the server refusing these credentials. Anything else (a 5xx, a proxy's
    // HTML page) means the auth server is not working right now.
    if ((response.status === 400 || response.status === 401) && isRecord(body) && typeof body.error === "string") {
      const description = typeof body.error_description === "string" ? body.error_description : undefined;
      throw new OAuthTokenError(body.error, description, response.status);
    }
    throw apiError(
      response.status >= 500
        ? `The nocal auth server is unavailable (HTTP ${response.status} from ${client.tokenUrl}). Try again later.`
        : `The nocal auth server returned an unexpected response (HTTP ${response.status} from ${client.tokenUrl}).`,
      response.status,
    );
  }

  if (!isRecord(body) || typeof body.access_token !== "string") {
    throw authError("The nocal auth server returned a token response without an access token.", "auth_failed");
  }
  return body as unknown as TokenResponse;
}

function timeoutSignal(client: TokenClientOptions): AbortSignal {
  return AbortSignal.timeout(client.timeoutMs ?? DEFAULT_TIMEOUT_SECONDS * 1000);
}

function formHeaders(userAgent: string): Record<string, string> {
  return {
    "Content-Type": "application/x-www-form-urlencoded",
    Accept: "application/json",
    "User-Agent": userAgent,
  };
}
