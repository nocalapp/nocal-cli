import { LOGIN_TIMEOUT_MS, startLoopbackServer } from "../auth/loopback.js";
import { ENV_TOKEN_IGNORED, fixedTokenSession } from "../auth/session.js";
import { DEFAULT_API_URL } from "../config.js";
import { CliError, ExitCode, authError, usageError } from "../errors.js";
import { ApiClient } from "../http.js";
import { readTextInput } from "../input.js";
import type { CommandContext } from "../context.js";
import { userAgent } from "../version.js";
import { buildAuthorizeUrl, exchangeCode, toStoredTokens } from "../auth/oauth.js";
import { codeChallengeS256, generateCodeVerifier, generateState } from "../auth/pkce.js";
import type { CommandModule } from "./types.js";
import { describeUser, fetchMe, type UserOutput } from "./user.js";

/** `nocal login --json` output. Public contract: add fields only. */
export interface LoginOutput {
  logged_in: true;
  api_url: string;
  /** Null if the CLI could not load the account right after login. */
  user: UserOutput | null;
}

export const loginCommand: CommandModule = (program, ctx) => {
  program
    .command("login")
    .description("Log in to nocal in a browser on this machine")
    .option("--no-browser", "Print the login URL instead of opening a browser (open it on this machine)")
    .option("--with-token", "Read an access token from stdin and save it, instead of the browser login")
    .addHelpText(
      "after",
      `
The browser must run on this machine: it sends the login back to a server
the CLI runs on 127.0.0.1. The login times out after ${LOGIN_TIMEOUT_MS / 60000} minutes.

Over SSH or on a machine without a browser, save a token with --with-token:

  nocal login --with-token < token.txt

It reads one token from stdin, checks it with the API, and saves it. nocal
does not refresh it: when it expires, run this again. An OAuth access token
lasts about 30 minutes. A nocal app token is not limited by OAuth scopes.
nocal 0.1.0 does not know a pasted token: its \`nocal logout\` revokes it,
so the token stops working everywhere. Log out with this CLI or later.
Or set NOCAL_TOKEN for one shell. NOCAL_TOKEN applies to the default API or
NOCAL_API_URL, not to --api-url.

Each profile has its own login: nocal login --profile work.`,
    )
    .action(async (options: { browser: boolean; withToken?: boolean }) => {
      const out = ctx.output();
      const endpoints = ctx.endpoints();

      // Fail before the browser flow if the login cannot be saved.
      await ctx.store().assertWritable();

      if (ctx.envTokenIgnored()) out.note(`Note: ${ENV_TOKEN_IGNORED}`);
      if (ctx.envToken()) {
        out.note("Note: NOCAL_TOKEN is set. Commands use it instead of this login until you unset it.");
      }

      if (options.withToken) {
        await loginWithToken(ctx);
        return;
      }

      printLogin(ctx, await browserLogin(ctx, options.browser));
    });
};

/**
 * The browser login: open the sign-in page, wait for the loopback callback,
 * save the tokens, and load the account. `nocal setup` uses it too. Notes go
 * to stderr; the caller prints the result.
 */
export async function browserLogin(ctx: CommandContext, openBrowser = true): Promise<LoginOutput> {
  const out = ctx.output();
  const endpoints = ctx.endpoints();
  await ctx.store().assertWritable();

  const verifier = generateCodeVerifier();
  const state = generateState();
  const server = await startLoopbackServer({ expectedState: state });
  let code: string;
  try {
    const url = buildAuthorizeUrl({
      authorizeUrl: endpoints.authorizeUrl,
      redirectUri: server.redirectUri,
      state,
      codeChallenge: codeChallengeS256(verifier),
    });
    const opened = openBrowser ? await ctx.runtime.openBrowser(url) : false;
    out.note(
      opened
        ? `Opened your browser to log in. If it did not open, go to:\n${url}`
        : `Open this URL in your browser to log in:\n${url}`,
    );
    out.note("Waiting for you to finish in the browser...");
    code = await server.waitForCode();
  } finally {
    await server.close();
  }

  const tokens = await exchangeCode(ctx.tokenClient(), {
    code,
    codeVerifier: verifier,
    redirectUri: server.redirectUri,
  });
  // Bind the login to the auth server that issued it. Refresh and
  // revoke use this URL, whatever NOCAL_AUTH_URL says later.
  // `user: undefined` clears the account of an earlier login, and
  // `login_method: undefined` clears an earlier --with-token login, so
  // logout revokes this one.
  const store = ctx.store();
  await store.set(endpoints.apiUrl, {
    ...toStoredTokens(tokens, ctx.runtime.now()),
    auth_url: endpoints.authUrl,
    login_method: undefined,
    user: undefined,
  });

  // Ask with the new token directly, even when NOCAL_TOKEN is set.
  let user: UserOutput | null = null;
  try {
    const api = new ApiClient({
      baseUrl: endpoints.apiUrl,
      session: fixedTokenSession(tokens.access_token, "login"),
      fetch: ctx.runtime.fetch,
      userAgent: userAgent(),
      timeoutMs: ctx.timeoutMs(),
    });
    user = await fetchMe(api);
  } catch {
    user = null;
  }
  if (user) {
    const saved = await store.get(endpoints.apiUrl);
    if (saved) await store.set(endpoints.apiUrl, { ...saved, user: { id: user.id, login_email: user.login_email } });
  }

  return { logged_in: true, api_url: endpoints.apiUrl, user };
}

function printLogin(ctx: CommandContext, result: LoginOutput): void {
  const profile = ctx.settings().profile;
  const suffix = profile === "default" ? "" : ` (profile ${profile})`;
  ctx
    .output()
    .result(result, (r) => (r.user ? `Logged in to ${r.api_url} as ${describeUser(r.user)}${suffix}` : `Logged in to ${r.api_url}${suffix}`));
}

/** What `--with-token` saves as `login_method`, so logout does not revoke a token it did not issue. */
export const WITH_TOKEN_METHOD = "with_token";

/**
 * `nocal login --with-token`: read one token from stdin, check it with
 * GET /me/, and save it for this profile and API. A 401 saves nothing.
 */
async function loginWithToken(ctx: CommandContext): Promise<void> {
  const out = ctx.output();
  const { apiUrl } = ctx.endpoints();
  if (apiUrl !== DEFAULT_API_URL) out.note(`Checking the token with ${apiUrl}`);
  const stdin = ctx.runtime.stdin as NodeJS.ReadableStream & { isTTY?: boolean };
  if (stdin.isTTY) out.note("Paste the token, then press Enter and Ctrl-D.");
  const token = (await readTextInput("-", stdin, "--with-token")).trim();
  if (!token) throw usageError("--with-token reads the token from stdin, but stdin was empty. Example: nocal login --with-token < token.txt");
  if (!/^[\x21-\x7e]+$/.test(token)) throw usageError("--with-token takes one token on stdin, with no spaces or line breaks.");

  let user: UserOutput | null = null;
  let problem: string | undefined;
  try {
    const api = new ApiClient({
      baseUrl: apiUrl,
      session: fixedTokenSession(token, "login"),
      fetch: ctx.runtime.fetch,
      userAgent: userAgent(),
      timeoutMs: ctx.timeoutMs(),
    });
    user = await fetchMe(api);
  } catch (err) {
    if (err instanceof CliError && (err.exitCode === ExitCode.Auth || err.exitCode === ExitCode.Network)) {
      throw err.exitCode === ExitCode.Auth
        ? authError(`The API at ${apiUrl} rejected this token. Nothing was saved.`, "auth_failed", 401)
        : err;
    }
    problem = err instanceof Error ? err.message : String(err);
  }

  // Replace the whole saved login: clear the fields of an earlier one.
  await ctx.store().set(apiUrl, {
    access_token: token,
    token_type: "Bearer",
    login_method: WITH_TOKEN_METHOD,
    expires_at: undefined,
    refresh_token: undefined,
    scope: undefined,
    auth_url: undefined,
    user: user ? { id: user.id, login_email: user.login_email } : undefined,
  });

  if (problem) out.note(`Note: saved the token, but could not load the account: ${problem}`);
  out.note(
    "Note: nocal does not refresh a token saved with --with-token. An OAuth access token stops working after about 30 minutes; then run this again or use `nocal login`. A nocal app token is not limited by OAuth scopes: it can do anything your account can, except that the CLI never approves or rejects agent proposals.",
  );
  printLogin(ctx, { logged_in: true, api_url: apiUrl, user });
}
