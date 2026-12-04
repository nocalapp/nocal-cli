//! `nocal logout` (port of `src/commands/logout.ts`).

use super::login::WITH_TOKEN_METHOD;
use crate::args::{Action, Cmd, OptMap};
use crate::auth::oauth::revoke_token;
use crate::auth::session::{ENV_TOKEN_IGNORED, saved_auth_url};
use crate::config::legacy_auth_url;
use crate::context::Ctx;
use crate::errors::Result;
use serde_json::{Value, json};

pub fn command() -> Cmd {
    Cmd::new("logout", "Log out and delete the saved login for this API")
        .action(Action::Run(|ctx, _, _: &OptMap| run(ctx)))
}

fn run(ctx: &Ctx) -> Result<()> {
    let api_url = ctx.endpoints()?.api_url;
    let store = ctx.store()?;
    let tokens = store.get(&api_url)?;
    let mut revoked = false;
    if let Some(tokens) = &tokens {
        // Do not revoke a login we then cannot delete.
        store.assert_writable()?;
        // Revoke at the auth server that issued the login, not at whatever
        // NOCAL_AUTH_URL says now. Revoking the refresh token also revokes
        // its access token. Logout goes on even if this fails.
        let client = saved_auth_url(tokens)
            .ok()
            .map(|saved| saved.unwrap_or_else(|| legacy_auth_url(&api_url).to_string()))
            .and_then(|auth| ctx.token_client_for(&auth).ok());
        // A token saved with --with-token was made elsewhere (and may be in
        // use there). Forget it, but leave revoking it to its owner.
        let with_token =
            tokens.get("login_method").and_then(Value::as_str) == Some(WITH_TOKEN_METHOD);
        if let Some(client) = client
            && !with_token
        {
            let field = |k: &str| {
                tokens
                    .get(k)
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            };
            revoked = match field("refresh_token") {
                Some(refresh) => revoke_token(&client, refresh, "refresh_token"),
                None => revoke_token(
                    &client,
                    &tokens
                        .get("access_token")
                        .map(crate::js::to_js_string)
                        .unwrap_or_else(|| "undefined".into()),
                    "access_token",
                ),
            };
        }
    }
    let removed = store.delete(&api_url)?;

    let out = ctx.output();
    if ctx.env_token_ignored()? {
        out.note(&format!("Note: {ENV_TOKEN_IGNORED}"));
    }
    if ctx.env_token()?.is_some() {
        out.note("Note: NOCAL_TOKEN is still set. Commands keep using it until you unset it.");
    }
    let result = json!({ "logged_out": removed, "revoked": revoked, "api_url": api_url });
    out.result(&result, |r| {
        if r["logged_out"] == Value::Bool(true) {
            format!("Logged out of {api_url}")
        } else {
            format!("Not logged in to {api_url}")
        }
    });
    Ok(())
}
