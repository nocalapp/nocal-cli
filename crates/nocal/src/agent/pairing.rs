//! Pairing: how a web page earns the right to start runs on the
//! companion.
//!
//! 1. A one-time pair code `<A>.<B>`: two halves of 16 random bytes each,
//!    base64url. Only the sha256 (hex) of each half is saved, in
//!    `<config dir>/agent-companion.json` (mode 0600), with a 10 minute expiry.
//! 2. The page checks `pairProofs` (HMAC keyed by sha256(B)) before it sends A.
//! 3. `POST /v1/pair` trades A for a long-lived token tied to the origin.
//!    Only the token's hash is saved.
//! 4. `proofs` (HMAC keyed by sha256(token)) prove the companion before the
//!    page sends its token.
//!
//! Account pairing (`POST /v1/pair/account`) and the Allow prompt
//! (`POST /v1/pair/prompt`) skip the pair code: they make a token with
//! [`new_token`] and save it with [`save_token`], the same way.
//!
//! Random bytes, SHA-256 and HMAC come from `ring`.

use crate::auth::pkce::{random_bytes, sha256 as sha256_bytes};
use crate::errors::{Result, plain_error};
use crate::js::{base64url_encode, json_number};
use crate::private_file::{with_file_lock, write_private_json};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

pub const STATE_FILE: &str = "agent-companion.json";
pub const PAIR_CODE_TTL_MS: f64 = 10.0 * 60.0 * 1000.0;
/// Wrong codes allowed before the code is dropped.
pub const MAX_PAIR_ATTEMPTS: f64 = 5.0;
/// Paired pages kept; the oldest goes first.
const MAX_TOKENS: usize = 20;
const TOKEN_PREFIX: &str = "nca_";

#[derive(Debug, Clone, PartialEq)]
pub struct PendingCode {
    /// sha256 (hex) of half A, the half the page sends to `POST /v1/pair`.
    pub a_hash: String,
    /// sha256 (hex) of half B, the key of the `pairProofs` HMAC.
    pub b_hash: String,
    pub expires_at: f64,
    /// Wrong codes tried against this code.
    pub attempts: f64,
}

/// The state file. `tokens` keep the saved objects as they are
/// (`{hash, origin, created_at}`), like the 0.3.x npm build.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CompanionState {
    pub tokens: Vec<Map<String, Value>>,
    pub pending: Option<PendingCode>,
}

fn token_field<'a>(token: &'a Map<String, Value>, key: &str) -> &'a str {
    token.get(key).and_then(Value::as_str).unwrap_or("")
}

/// sha256 of `text`, in hex.
pub fn sha256(text: &str) -> String {
    sha256_bytes(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Constant-time compare of two hashes. Both go through HMAC under a fresh
/// random key, and `ring::hmac::verify` compares the tags in constant time
/// (ring's own `constant_time` module is deprecated). The tags have a fixed
/// length, so the compare does not leak the inputs' lengths either.
fn same_hash(a: &str, b: &str) -> bool {
    let rng = ring::rand::SystemRandom::new();
    let Ok(key) = ring::hmac::Key::generate(ring::hmac::HMAC_SHA256, &rng) else {
        return false;
    };
    let tag = ring::hmac::sign(&key, b.as_bytes());
    ring::hmac::verify(&key, a.as_bytes(), tag.as_ref()).is_ok()
}

pub fn state_path(config_dir: &Path) -> PathBuf {
    config_dir.join(STATE_FILE)
}

/// Reads the state file. A missing file or one that is not JSON reads as
/// empty. Any other error is returned, so a read that fails never looks
/// like "not paired" and never leads to a write over the file.
pub fn read_state(config_dir: &Path) -> Result<CompanionState> {
    let path = state_path(config_dir);
    let text = match std::fs::read(&path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(CompanionState::default()),
        Err(e) => {
            return Err(plain_error(crate::input::node_message(
                &e,
                "open",
                &path.to_string_lossy(),
            )));
        }
    };
    let Some(Value::Object(value)) = crate::js::parse(&text) else {
        return Ok(CompanionState::default());
    };
    let tokens = match value.get("tokens") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_object)
            .filter(|t| {
                t.get("hash").is_some_and(Value::is_string)
                    && t.get("origin").is_some_and(Value::is_string)
            })
            .cloned()
            .collect(),
        _ => vec![],
    };
    let pending = value
        .get("pending")
        .and_then(Value::as_object)
        .and_then(|p| {
            Some(PendingCode {
                a_hash: p.get("a_hash")?.as_str()?.to_string(),
                b_hash: p.get("b_hash")?.as_str()?.to_string(),
                expires_at: p.get("expires_at")?.as_f64()?,
                attempts: p.get("attempts").and_then(Value::as_f64).unwrap_or(0.0),
            })
        });
    Ok(CompanionState { tokens, pending })
}

/// The file as the 0.3.x npm build writes it too: `{version, tokens, pending}`.
pub fn write_state(config_dir: &Path, state: &CompanionState) -> Result<()> {
    let pending = match &state.pending {
        None => Value::Null,
        Some(p) => json!({
            "a_hash": p.a_hash,
            "b_hash": p.b_hash,
            "expires_at": json_number(p.expires_at),
            "attempts": json_number(p.attempts),
        }),
    };
    let tokens: Vec<Value> = state.tokens.iter().cloned().map(Value::Object).collect();
    write_private_json(
        &state_path(config_dir),
        &json!({ "version": 1, "tokens": tokens, "pending": pending }),
    )
}

/// One read-change-write of the state file at a time, across processes.
pub fn with_state_lock<T>(config_dir: &Path, work: impl FnOnce() -> Result<T>) -> Result<T> {
    with_file_lock(&state_path(config_dir), work)
}

/// One half of a pair code: 16 random bytes in base64url (22 characters).
fn half() -> String {
    base64url_encode(&random_bytes(16))
}

fn is_half(text: &str) -> bool {
    text.len() == 22
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Splits `<A>.<B>`. None when it is not a pair code.
pub fn split_pair_code(code: &str) -> Option<(&str, &str)> {
    let (a, b) = code.split_once('.')?;
    (is_half(a) && is_half(b)).then_some((a, b))
}

/// Makes a new one-time pair code `<A>.<B>` and saves the hash of each
/// half. It replaces any open code.
pub fn new_pair_code(config_dir: &Path, now: f64) -> Result<String> {
    let a = half();
    let b = half();
    with_state_lock(config_dir, || {
        let mut state = read_state(config_dir)?;
        state.pending = Some(PendingCode {
            a_hash: sha256(&a),
            b_hash: sha256(&b),
            expires_at: now + PAIR_CODE_TTL_MS,
            attempts: 0.0,
        });
        write_state(config_dir, &state)
    })?;
    Ok(format!("{a}.{b}"))
}

/// Removes every paired page and any open pair code. Returns how many pages
/// were paired.
pub fn revoke_all(config_dir: &Path) -> Result<usize> {
    with_state_lock(config_dir, || {
        let count = read_state(config_dir)?.tokens.len();
        write_state(config_dir, &CompanionState::default())?;
        Ok(count)
    })
}

/// The web app URL that pairs it with the companion on `port`.
pub fn pair_url(app_url: &str, port: u16, code: &str) -> String {
    let hash = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("nocal-agent-pair", code)
        .append_pair("nocal-agent-port", &port.to_string())
        .finish();
    match url::Url::parse(app_url) {
        Ok(mut url) => {
            url.set_fragment(Some(&hash));
            url.to_string()
        }
        Err(_) => format!("{app_url}#{hash}"),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum PairResult {
    Ok(String),
    NoCode,
    Expired,
    WrongCode,
}

impl PairResult {
    /// The reason, as a short code.
    pub fn reason(&self) -> &'static str {
        match self {
            PairResult::Ok(_) => "ok",
            PairResult::NoCode => "no_code",
            PairResult::Expired => "expired",
            PairResult::WrongCode => "wrong_code",
        }
    }
}

/// Trades half A of a pair code for a token tied to `origin`. The code works
/// once. After MAX_PAIR_ATTEMPTS wrong codes, the code is dropped.
pub fn redeem_pair_code(config_dir: &Path, a: &str, origin: &str, now: f64) -> Result<PairResult> {
    with_state_lock(config_dir, || {
        let mut state = read_state(config_dir)?;
        let Some(pending) = state.pending.as_mut() else {
            return Ok(PairResult::NoCode);
        };
        if pending.expires_at <= now {
            state.pending = None;
            write_state(config_dir, &state)?;
            return Ok(PairResult::Expired);
        }
        if !same_hash(&sha256(a), &pending.a_hash) {
            pending.attempts += 1.0;
            if pending.attempts >= MAX_PAIR_ATTEMPTS {
                state.pending = None;
            }
            write_state(config_dir, &state)?;
            return Ok(PairResult::WrongCode);
        }
        let token = new_token();
        state.pending = None;
        add_token(&mut state, &token, origin, now);
        write_state(config_dir, &state)?;
        Ok(PairResult::Ok(token))
    })
}

/// A new pairing token: `nca_` and 32 random bytes in base64url.
pub fn new_token() -> String {
    format!("{TOKEN_PREFIX}{}", base64url_encode(&random_bytes(32)))
}

/// Adds `token` for `origin` to the state, and drops the oldest past
/// MAX_TOKENS. Only the token's hash is kept.
fn add_token(state: &mut CompanionState, token: &str, origin: &str, now: f64) {
    let mut entry = Map::new();
    entry.insert("hash".into(), Value::String(sha256(token)));
    entry.insert("origin".into(), Value::String(origin.to_string()));
    entry.insert("created_at".into(), Value::String(iso_string(now)));
    state.tokens.push(entry);
    if state.tokens.len() > MAX_TOKENS {
        let drop = state.tokens.len() - MAX_TOKENS;
        state.tokens.drain(..drop);
    }
}

/// Saves a token made with [`new_token`] for `origin`, as `POST /v1/pair`
/// does. For account pairing and the Allow prompt. Any open pair code
/// stays.
pub fn save_token(config_dir: &Path, token: &str, origin: &str, now: f64) -> Result<()> {
    with_state_lock(config_dir, || {
        let mut state = read_state(config_dir)?;
        add_token(&mut state, token, origin, now);
        write_state(config_dir, &state)
    })
}

/// True when `token` was paired for exactly this origin.
pub fn token_valid(config_dir: &Path, token: Option<&str>, origin: &str) -> Result<bool> {
    let Some(token) = token.filter(|t| t.starts_with(TOKEN_PREFIX) && t.len() <= 200) else {
        return Ok(false);
    };
    let hash = sha256(token);
    Ok(read_state(config_dir)?
        .tokens
        .iter()
        .any(|t| token_field(t, "origin") == origin && same_hash(token_field(t, "hash"), &hash)))
}

/// Bearer token from an Authorization header (`^Bearer ([A-Za-z0-9_-]+)$`).
pub fn bearer(header: Option<&str>) -> Option<&str> {
    let token = header?.strip_prefix("Bearer ")?;
    (!token.is_empty()
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
    .then_some(token)
}

/// A nonce the page sends to `GET /v1/status`: `^[A-Za-z0-9_-]{16,128}$`.
pub fn nonce_ok(nonce: &str) -> bool {
    (16..=128).contains(&nonce.len())
        && nonce
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// HMAC-SHA256 keyed by a sha256 hex text, over the nonce, in hex.
pub fn proof_for(key_hash: &str, nonce: &str) -> String {
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, key_hash.as_bytes());
    ring::hmac::sign(&key, nonce.as_bytes())
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Proofs for every token paired for `origin`.
pub fn pairing_proofs(config_dir: &Path, origin: &str, nonce: &str) -> Result<Vec<String>> {
    Ok(read_state(config_dir)?
        .tokens
        .iter()
        .filter(|t| token_field(t, "origin") == origin)
        .map(|t| proof_for(token_field(t, "hash"), nonce))
        .collect())
}

/// `pairProofs`: one proof per open pair code (keyed by sha256 of half B).
pub fn pair_code_proofs(config_dir: &Path, nonce: &str, now: f64) -> Result<Vec<String>> {
    Ok(match read_state(config_dir)?.pending {
        Some(p) if p.expires_at > now => vec![proof_for(&p.b_hash, nonce)],
        _ => vec![],
    })
}

/// The proof the page (and the CLI) expects for pair code `code` and `nonce`.
pub fn expected_pair_proof(code: &str, nonce: &str) -> Option<String> {
    let (_, b) = split_pair_code(code)?;
    Some(proof_for(&sha256(b), nonce))
}

/// `new Date(ms).toISOString()`.
pub fn iso_string(ms: f64) -> String {
    let ms = ms as i64;
    let (days, rem) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000));
    // Days to civil date (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3_600_000,
        rem / 60_000 % 60,
        rem / 1000 % 60,
        rem % 1000
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_hash_compares_exactly() {
        let h = sha256("a");
        assert!(same_hash(&h, &h.clone()));
        assert!(!same_hash(&h, &sha256("b")));
        assert!(!same_hash(&h, &h[..63]));
        assert!(!same_hash("", &h));
        assert!(same_hash("", ""));
    }

    pub struct TempDir(pub PathBuf);
    impl TempDir {
        pub fn new() -> TempDir {
            let dir = std::env::temp_dir().join(format!(
                "nocal-pairing-{}-{}",
                std::process::id(),
                crate::private_file::random_hex(6)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const NOW: f64 = 1_700_000_000_000.0;

    #[test]
    fn hmac_and_sha256_known_answers() {
        // node: crypto.createHmac("sha256", "key").update("nonce").digest("hex")
        assert_eq!(
            proof_for("key", "nonce"),
            "70b679792b5c61aa28ed9db27d5d9b9d43c3afde0804ce1524823f13e2945ece"
        );
        assert_eq!(
            proof_for(&sha256("tok"), "abcdefghijklmnop"),
            "135a02383951b21bdc9dbb160c1c4aad5329ccd799acc7583fe7ac65c7e0b6af"
        );
        assert_eq!(
            sha256("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn iso_dates() {
        assert_eq!(iso_string(0.0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_string(NOW + 123.0), "2023-11-14T22:13:20.123Z");
        assert_eq!(iso_string(951_782_400_000.0), "2000-02-29T00:00:00.000Z");
    }

    #[test]
    fn pair_code_flow() {
        let dir = TempDir::new();
        let code = new_pair_code(&dir.0, NOW).unwrap();
        let (a, b) = split_pair_code(&code).unwrap();
        assert_eq!((a.len(), b.len()), (22, 22));
        // pairProofs match what the page expects; expired codes give none.
        let nonce = "n".repeat(16);
        assert_eq!(
            pair_code_proofs(&dir.0, &nonce, NOW).unwrap(),
            vec![expected_pair_proof(&code, &nonce).unwrap()]
        );
        assert!(
            pair_code_proofs(&dir.0, &nonce, NOW + PAIR_CODE_TTL_MS)
                .unwrap()
                .is_empty()
        );

        let origin = "https://go.nocal.app";
        assert_eq!(
            redeem_pair_code(&dir.0, b, origin, NOW).unwrap(),
            PairResult::WrongCode
        );
        let PairResult::Ok(token) = redeem_pair_code(&dir.0, a, origin, NOW).unwrap() else {
            panic!("not paired");
        };
        assert!(token.starts_with("nca_") && token.len() == 47);
        // Once only.
        assert_eq!(
            redeem_pair_code(&dir.0, a, origin, NOW).unwrap(),
            PairResult::NoCode
        );
        assert!(token_valid(&dir.0, Some(&token), origin).unwrap());
        assert!(!token_valid(&dir.0, Some(&token), "https://other.app").unwrap());
        assert!(!token_valid(&dir.0, Some("nca_x"), origin).unwrap());
        assert!(!token_valid(&dir.0, None, origin).unwrap());
        assert_eq!(
            pairing_proofs(&dir.0, origin, &nonce).unwrap(),
            vec![proof_for(&sha256(&token), &nonce)]
        );
        assert!(
            pairing_proofs(&dir.0, "https://other.app", &nonce)
                .unwrap()
                .is_empty()
        );

        // The file, as the 0.3.x npm build writes it.
        let text = std::fs::read_to_string(state_path(&dir.0)).unwrap();
        let expected = format!(
            "{{\n  \"version\": 1,\n  \"tokens\": [\n    {{\n      \"hash\": \"{}\",\n      \"origin\": \"https://go.nocal.app\",\n      \"created_at\": \"2023-11-14T22:13:20.000Z\"\n    }}\n  ],\n  \"pending\": null\n}}\n",
            sha256(&token)
        );
        assert_eq!(text, expected);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(state_path(&dir.0))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert_eq!(revoke_all(&dir.0).unwrap(), 1);
        assert!(!token_valid(&dir.0, Some(&token), origin).unwrap());
    }

    #[test]
    fn attempts_and_expiry() {
        let dir = TempDir::new();
        let code = new_pair_code(&dir.0, NOW).unwrap();
        let (a, _) = split_pair_code(&code).unwrap();
        for _ in 0..4 {
            assert_eq!(
                redeem_pair_code(&dir.0, "x", "o", NOW).unwrap(),
                PairResult::WrongCode
            );
        }
        assert_eq!(read_state(&dir.0).unwrap().pending.unwrap().attempts, 4.0);
        assert_eq!(
            redeem_pair_code(&dir.0, "x", "o", NOW).unwrap(),
            PairResult::WrongCode
        );
        assert_eq!(
            redeem_pair_code(&dir.0, a, "o", NOW).unwrap(),
            PairResult::NoCode
        );

        let code = new_pair_code(&dir.0, NOW).unwrap();
        let (a, _) = split_pair_code(&code).unwrap();
        assert_eq!(
            redeem_pair_code(&dir.0, a, "o", NOW + PAIR_CODE_TTL_MS).unwrap(),
            PairResult::Expired
        );
        assert!(read_state(&dir.0).unwrap().pending.is_none());
    }

    #[test]
    fn keeps_twenty_tokens_and_reads_leniently() {
        let dir = TempDir::new();
        for i in 0..22 {
            let code = new_pair_code(&dir.0, NOW).unwrap();
            let (a, _) = split_pair_code(&code).unwrap();
            redeem_pair_code(&dir.0, a, &format!("https://o{i}.app"), NOW).unwrap();
        }
        let state = read_state(&dir.0).unwrap();
        assert_eq!(state.tokens.len(), 20);
        assert_eq!(token_field(&state.tokens[0], "origin"), "https://o2.app");

        std::fs::write(state_path(&dir.0), "not json").unwrap();
        assert_eq!(read_state(&dir.0).unwrap(), CompanionState::default());
        std::fs::write(
            state_path(&dir.0),
            r#"{"tokens":[{"hash":"h","origin":"o","x":1},{"hash":2},"s"],"pending":{"a_hash":"a","b_hash":"b","expires_at":5}}"#,
        )
        .unwrap();
        let state = read_state(&dir.0).unwrap();
        assert_eq!(state.tokens.len(), 1);
        assert_eq!(state.tokens[0]["x"], 1);
        assert_eq!(state.pending.unwrap().attempts, 0.0);
    }

    #[test]
    fn parsing_helpers() {
        assert_eq!(bearer(Some("Bearer nca_abc-_1")), Some("nca_abc-_1"));
        assert_eq!(bearer(Some("Bearer ")), None);
        assert_eq!(bearer(Some("bearer abc")), None);
        assert_eq!(bearer(Some("Bearer a b")), None);
        assert_eq!(bearer(None), None);
        assert!(nonce_ok(&"a".repeat(16)) && nonce_ok(&"_".repeat(128)));
        assert!(
            !nonce_ok(&"a".repeat(15))
                && !nonce_ok(&"a".repeat(129))
                && !nonce_ok("aaaaaaaaaaaaaaa.")
        );
        assert!(split_pair_code("a.b").is_none());
        assert!(expected_pair_proof("bad", "n").is_none());
        let code = format!("{}.{}", "A".repeat(22), "B".repeat(22));
        assert_eq!(
            pair_url("https://go.nocal.app", 47821, &code),
            format!("https://go.nocal.app/#nocal-agent-pair={code}&nocal-agent-port=47821")
        );
        assert_eq!(
            pair_url("http://localhost:5175/app?x=1#old", 1, &code),
            format!("http://localhost:5175/app?x=1#nocal-agent-pair={code}&nocal-agent-port=1")
        );
    }
}
