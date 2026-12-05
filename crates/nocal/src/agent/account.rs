//! Account pairing: the page and the companion prove to the nocal API that
//! they act for the same nocal user.
//!
//! The page gets a one-time code from the API. The companion trades it at
//! `POST /agent/companion/pair-codes/redeem/` with the CLI's own saved
//! login, and sends the sha256 of the new pairing token with it. The API
//! answers with the origin of the page that made the code. The code and
//! the token are never logged.

use crate::errors::EXIT_AUTH;
use crate::http::{ApiClient, ApiRequest, RequestBody};
use serde_json::{Value, json};

pub const REDEEM_PATH: &str = "/agent/companion/pair-codes/redeem/";

/// An API client with the CLI's saved login, made fresh for each request.
pub type ApiFn = dyn Fn() -> crate::errors::Result<ApiClient> + Send + Sync;

/// Why account pairing failed. Each is one companion error code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountError {
    /// No saved login, or the API rejected it (401, or 403 for scope).
    NotLoggedIn,
    /// Another nocal user made the code.
    AccountMismatch,
    /// The code is unknown, expired, used, or for another origin.
    InvalidCode,
    /// The API did not answer, or answered with something else.
    ApiUnreachable,
}

impl AccountError {
    /// The HTTP status, error code and message the companion answers with.
    pub fn answer(self) -> (u16, &'static str, &'static str) {
        match self {
            AccountError::NotLoggedIn => (
                409,
                "not_logged_in",
                "The nocal CLI on this computer is not logged in. Run `nocal login`.",
            ),
            AccountError::AccountMismatch => (
                403,
                "account_mismatch",
                "The nocal CLI on this computer is logged in to another nocal account.",
            ),
            AccountError::InvalidCode => (
                400,
                "invalid_pair_code",
                "This pair code is wrong, used or expired.",
            ),
            AccountError::ApiUnreachable => (
                502,
                "api_unreachable",
                "The companion could not reach the nocal API.",
            ),
        }
    }

    /// A short reason for the log.
    pub fn reason(self) -> &'static str {
        self.answer().1
    }
}

/// The API's `error_code`, in either error body shape.
fn api_error_code(data: Option<&Value>) -> Option<String> {
    crate::errors::first_api_error(data)?
        .code?
        .as_str()
        .map(str::to_string)
}

/// Redeems `code` with the CLI's login. Returns the origin the API stored
/// with the code. The caller pairs only when it equals the request's origin.
pub fn redeem(api: &ApiFn, code: &str, token_sha256: &str) -> Result<String, AccountError> {
    let from_cli_error = |err: crate::errors::CliError| {
        if err.exit_code == EXIT_AUTH {
            AccountError::NotLoggedIn
        } else {
            AccountError::ApiUnreachable
        }
    };
    let client = api().map_err(from_cli_error)?;
    let mut req = ApiRequest::new("POST", REDEEM_PATH);
    req.body = RequestBody::Json(json!({ "code": code, "token_sha256": token_sha256 }));
    // `request` refreshes an OAuth login on a 401 and tries once more.
    let response = client.request(&req).map_err(from_cli_error)?;
    match response.status {
        200 => response
            .data
            .as_ref()
            .and_then(|d| d.get("origin"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or(AccountError::ApiUnreachable),
        401 => Err(AccountError::NotLoggedIn),
        403 if api_error_code(response.data.as_ref()).as_deref() == Some("account_mismatch") => {
            Err(AccountError::AccountMismatch)
        }
        // insufficient_scope and the like: the login can't do this.
        403 => Err(AccountError::NotLoggedIn),
        400 | 404 => Err(AccountError::InvalidCode),
        _ => Err(AccountError::ApiUnreachable),
    }
}
