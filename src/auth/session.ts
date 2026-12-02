import { legacyAuthUrl, normalizeBaseUrl } from "../config.js";
import { authError } from "../errors.js";
import { OAuthTokenError, refreshTokens, toStoredTokens, type StoredTokens, type TokenClientOptions } from "./oauth.js";
import type { TokenStore } from "./store.js";

/** Refresh this long before the access token expires, to allow for clock skew. */
const EXPIRY_MARGIN_MS = 60 * 1000;

/**
 * After the auth server rejects our refresh token, re-read the store this
 * many times, this far apart (about 1 second in all). Another nocal process
 * may be mid-refresh with the same token and about to save the new one.
 */
const ROTATION_RETRIES = 5;
const ROTATION_RETRY_DELAY_MS = 200;

export const ENV_TOKEN_IGNORED =
  "NOCAL_TOKEN is ignored with --api-url or a profile api_url. Set NOCAL_API_URL instead, or run `nocal login`.";

export type CredentialSource = "env" | "login";

/** Gives the API client a bearer token and refreshes it when the API says it is stale. */
export interface Session {
  readonly source: CredentialSource;
  getAccessToken(): Promise<string>;
  /** Get a new access token after a 401. Returns null if refresh is not possible. */
  refreshAfterUnauthorized(rejectedToken: string): Promise<string | null>;
  /**
   * The scopes the saved login was granted, or undefined when unknown (no
   * saved scope, or a NOCAL_TOKEN).
   */
  grantedScopes?(): Promise<string[] | undefined>;
}

export interface SessionOptions {
  apiUrl: string;
  /** `NOCAL_TOKEN`. When set, it wins over saved credentials and is never refreshed. */
  envToken?: string;
  /** NOCAL_TOKEN is set but ignored because of `--api-url`. Changes the not-logged-in hint. */
  envTokenIgnored?: boolean;
  store: TokenStore;
  /**
   * The token client for an auth server base URL. The session passes the
   * auth URL saved with the login, so refresh never goes to another server.
   */
  tokenClientFor: (authUrl: string) => TokenClientOptions;
  now: () => number;
  /** The profile, for the not-logged-in hint. Default: `default`. */
  profile?: string;
  /** Waits between store re-reads. Tests pass a fast one. */
  sleep?: (ms: number) => Promise<void>;
}

/** A session for a token we already hold. It never refreshes. */
export function fixedTokenSession(token: string, source: CredentialSource): Session {
  return {
    source,
    getAccessToken: async () => token,
    refreshAfterUnauthorized: async () => null,
  };
}

export function createSession(options: SessionOptions): Session {
  if (options.envToken) return fixedTokenSession(options.envToken, "env");
  return new StoredSession(options);
}

const defaultSleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

class StoredSession implements Session {
  readonly source = "login" as const;

  constructor(private readonly options: SessionOptions) {}

  async getAccessToken(): Promise<string> {
    const tokens = await this.load();
    if (tokens.refresh_token && tokens.expires_at !== undefined && this.options.now() >= tokens.expires_at - EXPIRY_MARGIN_MS) {
      return this.refresh(tokens);
    }
    return tokens.access_token;
  }

  async refreshAfterUnauthorized(rejectedToken: string): Promise<string | null> {
    const tokens = await this.options.store.get(this.options.apiUrl);
    if (!tokens) return null;
    // Another nocal process may have refreshed already.
    if (tokens.access_token !== rejectedToken) return tokens.access_token;
    if (!tokens.refresh_token) return null;
    return this.refresh(tokens);
  }

  async grantedScopes(): Promise<string[] | undefined> {
    const tokens = await this.options.store.get(this.options.apiUrl);
    const scope = typeof tokens?.scope === "string" ? tokens.scope.trim() : "";
    return scope ? scope.split(/\s+/) : undefined;
  }

  private async load(): Promise<StoredTokens> {
    const tokens = await this.options.store.get(this.options.apiUrl);
    if (!tokens) {
      const profile = this.options.profile;
      const named = profile !== undefined && profile !== "default";
      const where = named ? `${this.options.apiUrl} in profile ${profile}` : this.options.apiUrl;
      const login = named ? `nocal login --profile ${profile}` : "nocal login";
      throw authError(
        this.options.envTokenIgnored
          ? `Not logged in to ${where}. ${ENV_TOKEN_IGNORED}`
          : `Not logged in to ${where}. Run \`${login}\`, or set NOCAL_TOKEN.`,
      );
    }
    return tokens;
  }

  private async refresh(tokens: StoredTokens): Promise<string> {
    const refreshToken = tokens.refresh_token as string;
    const authUrl = savedAuthUrl(tokens) ?? legacyAuthUrl(this.options.apiUrl);
    // A refresh rotates the refresh token on the server. If we cannot save
    // the new one, the login would be dead, so check first.
    await this.options.store.assertWritable();
    try {
      const response = await refreshTokens(this.options.tokenClientFor(authUrl), refreshToken);
      const next = toStoredTokens(response, this.options.now(), refreshToken);
      // The store merges, so auth_url, user and unknown fields stay.
      await this.options.store.set(this.options.apiUrl, { ...next, auth_url: authUrl });
      return next.access_token;
    } catch (err) {
      if (err instanceof OAuthTokenError) {
        // Refresh tokens rotate. If another process used ours first, it
        // saves a new one; use that instead of failing.
        const latest = await this.waitForRotation(refreshToken);
        if (latest) return latest.access_token;
        throw authError("Your nocal login has expired. Run `nocal login`.", "auth_expired");
      }
      throw err;
    }
  }

  private async waitForRotation(usedRefreshToken: string): Promise<StoredTokens | null> {
    const sleep = this.options.sleep ?? defaultSleep;
    for (let attempt = 0; attempt <= ROTATION_RETRIES; attempt++) {
      if (attempt > 0) await sleep(ROTATION_RETRY_DELAY_MS);
      const latest = await this.options.store.get(this.options.apiUrl);
      if (!latest) return null;
      if (latest.refresh_token && latest.refresh_token !== usedRefreshToken) return latest;
    }
    return null;
  }
}

/** The auth server a saved login came from, checked like a configured URL. */
export function savedAuthUrl(tokens: StoredTokens): string | undefined {
  if (typeof tokens.auth_url !== "string" || !tokens.auth_url) return undefined;
  return normalizeBaseUrl(tokens.auth_url, "The auth_url saved with this login");
}
