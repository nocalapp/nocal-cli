//! What a command gets (port of `createContext` in `src/context.ts`).
//!
//! Settings resolve in this order: a global flag, then its environment
//! variable, then the profile's value in config.json, then the default.
//! Each piece is read on first use, so `nocal config set` can fix a bad
//! saved value.

use crate::args::{OptMap, OptMapExt};
use crate::auth::oauth::TokenClient;
use crate::auth::session::{Session, StoredSession};
use crate::auth::store::{FileTokenStore, credentials_path};
use crate::config::{
    Endpoints, Env, UrlOptions, config_dir, env_token_ignored_for, env_value, request_timeout_ms,
    resolve_endpoints,
};
use crate::config_file::{ConfigFile, ProfileConfig, config_path, resolve_profile_name};
use crate::errors::Result;
use crate::http::{ApiClient, user_agent};
use crate::output::{Output, resolve_mode, stdout_is_tty};
use std::cell::OnceCell;

pub struct Ctx {
    pub env: Env,
    pub globals: OptMap,
    values: OnceCell<ProfileConfig>,
}

impl Ctx {
    pub fn new(env: Env, globals: OptMap) -> Ctx {
        Ctx {
            env,
            globals,
            values: OnceCell::new(),
        }
    }

    fn api_url_flag(&self) -> Option<&str> {
        self.globals.str("apiUrl")
    }

    pub fn profile(&self) -> Result<String> {
        resolve_profile_name(self.globals.str("profile"), &self.env)
    }

    pub fn config_file(&self) -> ConfigFile {
        ConfigFile::new(config_path(&config_dir(&self.env)))
    }

    /// The profile's saved settings.
    pub fn values(&self) -> Result<&ProfileConfig> {
        if let Some(v) = self.values.get() {
            return Ok(v);
        }
        let values = self.config_file().profile(&self.profile()?)?;
        Ok(self.values.get_or_init(|| values))
    }

    /// NOCAL_API_URL and NOCAL_TOKEN fully name the target (a CI job, say).
    /// Then a broken config.json must not stop the command.
    fn env_target(&self) -> bool {
        self.api_url_flag().filter(|v| !v.is_empty()).is_none()
            && env_value(&self.env, "NOCAL_API_URL").is_some()
            && env_value(&self.env, "NOCAL_TOKEN").is_some()
    }

    /// The saved settings, or empty ones when the env names the target and
    /// the file cannot be read.
    pub fn setting(&self) -> Result<ProfileConfig> {
        match self.values() {
            Ok(v) => Ok(v.clone()),
            Err(_) if self.env_target() => Ok(ProfileConfig::default()),
            Err(e) => Err(e),
        }
    }

    pub fn output(&self) -> Output {
        let saved = self.values().ok().and_then(|v| v.output.clone());
        Output::new(resolve_mode(
            self.globals.flag("json"),
            stdout_is_tty(),
            saved.as_deref(),
        ))
    }

    /// The saved api_url, read only when no flag or NOCAL_API_URL wins.
    fn api_url_config(&self) -> Result<Option<String>> {
        if self.api_url_flag().is_some_and(|v| !v.is_empty())
            || env_value(&self.env, "NOCAL_API_URL").is_some()
        {
            return Ok(None);
        }
        Ok(self.setting()?.api_url)
    }

    fn url_flags(&self) -> Result<(Option<String>, Option<String>)> {
        Ok((
            self.api_url_flag().map(str::to_string),
            self.api_url_config()?,
        ))
    }

    pub fn endpoints(&self) -> Result<Endpoints> {
        let (flag, config) = self.url_flags()?;
        resolve_endpoints(&UrlOptions {
            api_url_flag: flag.as_deref(),
            env: &self.env,
            api_url_config: config.as_deref(),
        })
    }

    /// True when NOCAL_TOKEN must not be sent (`--api-url`, or a profile
    /// `api_url` for another API).
    fn env_token_ignored_for(&self) -> Result<bool> {
        let (flag, config) = self.url_flags()?;
        Ok(env_token_ignored_for(&UrlOptions {
            api_url_flag: flag.as_deref(),
            env: &self.env,
            api_url_config: config.as_deref(),
        }))
    }

    /// NOCAL_TOKEN, if it applies. It belongs to the API in NOCAL_API_URL
    /// (or the default API), so `--api-url` turns it off.
    pub fn env_token(&self) -> Result<Option<String>> {
        if self.env_token_ignored_for()? {
            return Ok(None);
        }
        Ok(env_value(&self.env, "NOCAL_TOKEN").map(str::to_string))
    }

    /// True when NOCAL_TOKEN is set but `--api-url` turns it off.
    pub fn env_token_ignored(&self) -> Result<bool> {
        Ok(self.env_token_ignored_for()? && env_value(&self.env, "NOCAL_TOKEN").is_some())
    }

    /// The profile's saved logins.
    pub fn store(&self) -> Result<FileTokenStore> {
        Ok(FileTokenStore::new(
            credentials_path(&config_dir(&self.env)),
            &self.profile()?,
        ))
    }

    /// The token client for an auth server, such as the one a saved login came from.
    pub fn token_client_for(&self, auth_url: &str) -> Result<TokenClient> {
        Ok(TokenClient::for_auth_url(
            auth_url,
            &user_agent(),
            self.timeout_ms()?,
        ))
    }

    /// An API client for a token we already hold (a login in progress, or
    /// a run token). It never refreshes and never reads the saved login.
    pub fn fixed_token_api(&self, session: Session, api_url: &str) -> Result<ApiClient> {
        Ok(ApiClient {
            base_url: api_url.to_string(),
            session,
            user_agent: user_agent(),
            timeout_ms: self.timeout_ms()?,
        })
    }

    /// NOCAL_TIMEOUT wins, so the file is read only without it.
    pub fn timeout_ms(&self) -> Result<u64> {
        let saved = if env_value(&self.env, "NOCAL_TIMEOUT").is_some() {
            None
        } else {
            self.setting()?.timeout
        };
        request_timeout_ms(&self.env, saved)
    }

    pub fn api(&self) -> Result<ApiClient> {
        let endpoints = self.endpoints()?;
        let ignored = self.env_token_ignored_for()?;
        let env_token = self.env_token()?;
        // As the TS CLI: a bad --profile or NOCAL_PROFILE is a usage error
        // even when NOCAL_TOKEN means no profile is read.
        let profile = self.profile()?;
        let timeout_ms = self.timeout_ms()?;
        let session = match env_token {
            Some(token) => Session::Env(token),
            None => Session::Stored(StoredSession {
                api_url: endpoints.api_url.clone(),
                env_token_ignored: ignored && env_value(&self.env, "NOCAL_TOKEN").is_some(),
                store: FileTokenStore::new(credentials_path(&config_dir(&self.env)), &profile),
                profile,
                user_agent: user_agent(),
                timeout_ms,
            }),
        };
        Ok(ApiClient {
            base_url: endpoints.api_url,
            session,
            user_agent: user_agent(),
            timeout_ms,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::args::OptValue;

    #[test]
    fn bad_profile_fails_even_with_an_env_token() {
        let env: Env = [
            ("NOCAL_TOKEN", "t"),
            ("NOCAL_API_URL", "http://127.0.0.1:9"),
            ("NOCAL_CONFIG_DIR", "/nonexistent-nocal-test"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let mut globals = OptMap::new();
        globals.insert("profile".into(), OptValue::Str("bad/x".into()));
        let err = Ctx::new(env.clone(), globals).api().err().unwrap();
        assert_eq!(err.code, "usage");
        assert!(err.message.starts_with("--profile must be a profile name"));

        let mut env = env;
        env.insert("NOCAL_PROFILE".into(), "a b".into());
        let err = Ctx::new(env.clone(), OptMap::new()).api().err().unwrap();
        assert!(
            err.message
                .starts_with("NOCAL_PROFILE must be a profile name")
        );

        env.insert("NOCAL_PROFILE".into(), "work".into());
        assert!(Ctx::new(env, OptMap::new()).api().is_ok());
    }
}
