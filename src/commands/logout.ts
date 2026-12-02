import { revokeToken } from "../auth/oauth.js";
import { ENV_TOKEN_IGNORED, savedAuthUrl } from "../auth/session.js";
import { legacyAuthUrl } from "../config.js";
import { WITH_TOKEN_METHOD } from "./login.js";
import type { CommandModule } from "./types.js";

/** `nocal logout --json` output. Public contract: add fields only. */
export interface LogoutOutput {
  /** True if there was a saved login to remove. */
  logged_out: boolean;
  /**
   * True if the auth server confirmed the refresh token is revoked. Always
   * false for a token saved with `login --with-token`: logout does not revoke it.
   */
  revoked: boolean;
  api_url: string;
}

export const logoutCommand: CommandModule = (program, ctx) => {
  program
    .command("logout")
    .description("Log out and delete the saved login for this API")
    .action(async () => {
      const apiUrl = ctx.endpoints().apiUrl;
      const store = ctx.store();
      const tokens = await store.get(apiUrl);
      let revoked = false;
      // Do not revoke a login we then cannot delete.
      if (tokens) await store.assertWritable();
      if (tokens) {
        // Revoke at the auth server that issued the login, not at whatever
        // NOCAL_AUTH_URL says now. Revoking the refresh token also revokes
        // its access token at the auth server. Logout goes on even if
        // this fails.
        let client;
        try {
          client = ctx.tokenClientFor(savedAuthUrl(tokens) ?? legacyAuthUrl(apiUrl));
        } catch {
          client = undefined;
        }
        // A token saved with --with-token was made elsewhere (and may be
        // in use there). Forget it, but leave revoking it to its owner.
        if (client && tokens.login_method !== WITH_TOKEN_METHOD) {
          revoked = tokens.refresh_token
            ? await revokeToken(client, tokens.refresh_token, "refresh_token")
            : await revokeToken(client, tokens.access_token, "access_token");
        }
      }
      const removed = await store.delete(apiUrl);

      if (ctx.envTokenIgnored()) ctx.output().note(`Note: ${ENV_TOKEN_IGNORED}`);
      if (ctx.envToken()) {
        ctx.output().note("Note: NOCAL_TOKEN is still set. Commands keep using it until you unset it.");
      }
      const result: LogoutOutput = { logged_out: removed, revoked, api_url: apiUrl };
      ctx.output().result(result, (r) => (r.logged_out ? `Logged out of ${r.api_url}` : `Not logged in to ${r.api_url}`));
    });
};
