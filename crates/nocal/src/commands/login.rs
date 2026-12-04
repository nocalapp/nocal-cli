//! `nocal login` (port of `src/commands/login.ts`).

use super::whoami::{describe_user, to_user_output};
use crate::args::{Action, Cmd, Opt, OptMap, OptMapExt};
use crate::auth::loopback::{LOGIN_TIMEOUT, LoopbackServer};
use crate::auth::oauth::{authorize_url, build_authorize_url, exchange_code};
use crate::auth::pkce::{code_challenge_s256, generate_code_verifier, generate_state};
use crate::auth::session::{ENV_TOKEN_IGNORED, Session, now_ms, to_stored_tokens};
use crate::config::DEFAULT_API_URL;
use crate::context::Ctx;
use crate::errors::{EXIT_AUTH, EXIT_NETWORK, Result, auth_error, usage_error};
use crate::http::{ApiClient, ApiRequest};
use crate::input::read_text_input;
use serde_json::{Map, Value, json};
use std::io::IsTerminal;

/// What `--with-token` saves as `login_method`, so logout does not revoke
/// a token it did not issue.
pub const WITH_TOKEN_METHOD: &str = "with_token";

const AFTER: &str = "
The browser must run on this machine: it sends the login back to a server
the CLI runs on 127.0.0.1. The login times out after 5 minutes.

Over SSH or on a machine without a browser, save a token with --with-token:

  nocal login --with-token < token.txt

It reads one token from stdin, checks it with the API, and saves it. nocal
does not refresh it: when it expires, run this again. An OAuth access token
lasts about 30 minutes. A nocal app token is not limited by OAuth scopes.
nocal 0.1.0 does not know a pasted token: its `nocal logout` revokes it,
so the token stops working everywhere. Log out with this CLI or later.
Or set NOCAL_TOKEN for one shell. NOCAL_TOKEN applies to the default API or
NOCAL_API_URL, not to --api-url.

Each profile has its own login: nocal login --profile work.";

pub fn command() -> Cmd {
    const _: () = assert!(LOGIN_TIMEOUT.as_secs() == 5 * 60);
    Cmd::new("login", "Log in to nocal in a browser on this machine")
        .option(Opt::new(
            "--no-browser",
            "Print the login URL instead of opening a browser (open it on this machine)",
        ))
        .option(Opt::new(
            "--with-token",
            "Read an access token from stdin and save it, instead of the browser login",
        ))
        .after(AFTER)
        .action(Action::Run(run))
}

fn run(ctx: &Ctx, _: &[Vec<String>], opts: &OptMap) -> Result<()> {
    let out = ctx.output();
    // Fail before the browser flow if the login cannot be saved.
    ctx.store()?.assert_writable()?;

    if ctx.env_token_ignored()? {
        out.note(&format!("Note: {ENV_TOKEN_IGNORED}"));
    }
    if ctx.env_token()?.is_some() {
        out.note(
            "Note: NOCAL_TOKEN is set. Commands use it instead of this login until you unset it.",
        );
    }

    if opts.flag("withToken") {
        return login_with_token(ctx);
    }
    // `--no-browser` stores browser = false; the default is true.
    let open = !matches!(
        opts.get("browser"),
        Some(crate::args::OptValue::Bool(false))
    );
    let result = browser_login(ctx, open)?;
    print_login(ctx, &result)
}

/// The browser login: open the sign-in page, wait for the loopback
/// callback, save the tokens, and load the account. Notes go to stderr;
/// the caller prints the result.
pub fn browser_login(ctx: &Ctx, open_browser: bool) -> Result<Value> {
    let out = ctx.output();
    let endpoints = ctx.endpoints()?;
    let store = ctx.store()?;
    store.assert_writable()?;

    let verifier = generate_code_verifier();
    let state = generate_state();
    let server = LoopbackServer::start(&state, LOGIN_TIMEOUT)?;
    let url = build_authorize_url(
        &authorize_url(&endpoints.auth_url),
        &server.redirect_uri,
        &state,
        &code_challenge_s256(&verifier),
    );
    let opened = open_browser && crate::browser::open_browser(&url);
    out.note(&if opened {
        format!("Opened your browser to log in. If it did not open, go to:\n{url}")
    } else {
        format!("Open this URL in your browser to log in:\n{url}")
    });
    out.note("Waiting for you to finish in the browser...");
    let code = server.wait_for_code();
    server.close();
    let code = code?;

    let client = ctx.token_client_for(&endpoints.auth_url)?;
    let tokens = exchange_code(&client, &code, &verifier, &server.redirect_uri)?;
    // Bind the login to the auth server that issued it. Refresh and revoke
    // use this URL, whatever NOCAL_AUTH_URL says later. Clearing `user`
    // drops the account of an earlier login, and clearing `login_method`
    // an earlier --with-token login, so logout revokes this one.
    let mut update = to_stored_tokens(&tokens, now_ms(), None);
    update.retain(|(k, _)| !matches!(k.as_str(), "auth_url" | "login_method" | "user"));
    update.push((
        "auth_url".into(),
        Some(Value::String(endpoints.auth_url.clone())),
    ));
    update.push(("login_method".into(), None));
    update.push(("user".into(), None));
    store.set(&endpoints.api_url, &update)?;

    // Ask with the new token directly, even when NOCAL_TOKEN is set.
    let access = tokens
        .get("access_token")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let user = ctx
        .fixed_token_api(Session::Login(access), &endpoints.api_url)
        .and_then(|api| fetch_me(&api))
        .ok();
    if let Some(user) = &user
        && store.get(&endpoints.api_url)?.is_some()
    {
        store.set(
            &endpoints.api_url,
            &vec![("user".into(), Some(saved_user(user)))],
        )?;
    }
    Ok(login_output(&endpoints.api_url, user))
}

fn fetch_me(api: &ApiClient) -> Result<Value> {
    let me = api
        .request_json(&ApiRequest::new("GET", "/me/"), false)?
        .unwrap_or(Value::Null);
    Ok(to_user_output(&me))
}

fn saved_user(user: &Value) -> Value {
    let mut saved = Map::new();
    for key in ["id", "login_email"] {
        if let Some(v) = user.get(key) {
            saved.insert(key.into(), v.clone());
        }
    }
    Value::Object(saved)
}

fn login_output(api_url: &str, user: Option<Value>) -> Value {
    json!({ "logged_in": true, "api_url": api_url, "user": user.unwrap_or(Value::Null) })
}

fn print_login(ctx: &Ctx, result: &Value) -> Result<()> {
    let profile = ctx.profile()?;
    let suffix = if profile == "default" {
        String::new()
    } else {
        format!(" (profile {profile})")
    };
    ctx.output().result(result, |r| {
        let api_url = crate::js::to_js_string(&r["api_url"]);
        if r["user"].is_null() {
            format!("Logged in to {api_url}{suffix}")
        } else {
            format!(
                "Logged in to {api_url} as {}{suffix}",
                describe_user(&r["user"])
            )
        }
    });
    Ok(())
}

/// `nocal login --with-token`: read one token from stdin, check it with
/// GET /me/, and save it for this profile and API. A 401 saves nothing.
fn login_with_token(ctx: &Ctx) -> Result<()> {
    let out = ctx.output();
    let api_url = ctx.endpoints()?.api_url;
    if api_url != DEFAULT_API_URL {
        out.note(&format!("Checking the token with {api_url}"));
    }
    if std::io::stdin().is_terminal() {
        out.note("Paste the token, then press Enter and Ctrl-D.");
    }
    let input = read_text_input("-", "--with-token")?;
    let token = input.trim();
    if token.is_empty() {
        return Err(usage_error(
            "--with-token reads the token from stdin, but stdin was empty. Example: nocal login --with-token < token.txt",
        ));
    }
    if !token.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err(usage_error(
            "--with-token takes one token on stdin, with no spaces or line breaks.",
        ));
    }

    let mut problem = None;
    let user = match ctx
        .fixed_token_api(Session::Login(token.to_string()), &api_url)
        .and_then(|api| fetch_me(&api))
    {
        Ok(user) => Some(user),
        Err(err) if err.exit_code == EXIT_AUTH => {
            return Err(auth_error(
                format!("The API at {api_url} rejected this token. Nothing was saved."),
                "auth_failed",
            )
            .with_status(401));
        }
        Err(err) if err.exit_code == EXIT_NETWORK => return Err(err),
        Err(err) => {
            problem = Some(err.message);
            None
        }
    };

    // Replace the whole saved login: clear the fields of an earlier one.
    ctx.store()?.set(
        &api_url,
        &vec![
            (
                "access_token".into(),
                Some(Value::String(token.to_string())),
            ),
            ("token_type".into(), Some(Value::String("Bearer".into()))),
            (
                "login_method".into(),
                Some(Value::String(WITH_TOKEN_METHOD.into())),
            ),
            ("expires_at".into(), None),
            ("refresh_token".into(), None),
            ("scope".into(), None),
            ("auth_url".into(), None),
            ("user".into(), user.as_ref().map(saved_user)),
        ],
    )?;

    if let Some(problem) = problem {
        out.note(&format!(
            "Note: saved the token, but could not load the account: {problem}"
        ));
    }
    out.note("Note: nocal does not refresh a token saved with --with-token. An OAuth access token stops working after about 30 minutes; then run this again or use `nocal login`. A nocal app token is not limited by OAuth scopes: it can do anything your account can, except that the CLI never approves or rejects agent proposals.");
    print_login(ctx, &login_output(&api_url, user))
}
