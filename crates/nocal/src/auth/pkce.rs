//! PKCE (port of `src/auth/pkce.ts`): the code verifier, its S256
//! challenge and the `state` value. Random bytes and SHA-256 come from
//! `ring`, never from `private_file::random_hex`.

use crate::js::base64url_encode;
use ring::rand::{SecureRandom, SystemRandom};

/// `n` bytes from the OS's secure random source.
pub fn random_bytes(n: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; n];
    SystemRandom::new()
        .fill(&mut bytes)
        .expect("the OS random source failed");
    bytes
}

/// SHA-256 of `data`.
pub fn sha256(data: &[u8]) -> Vec<u8> {
    ring::digest::digest(&ring::digest::SHA256, data)
        .as_ref()
        .to_vec()
}

/// A PKCE code verifier (RFC 7636 section 4.1): 32 random bytes, 43 characters.
pub fn generate_code_verifier() -> String {
    base64url_encode(&random_bytes(32))
}

/// The S256 code challenge for a verifier (RFC 7636 section 4.2).
pub fn code_challenge_s256(verifier: &str) -> String {
    base64url_encode(&sha256(verifier.as_bytes()))
}

/// An unguessable `state` value to bind the callback to this login.
pub fn generate_state() -> String {
    base64url_encode(&random_bytes(24))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifier_and_state_lengths() {
        let v = generate_code_verifier();
        assert_eq!(v.len(), 43);
        assert!(
            v.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        );
        assert_eq!(generate_state().len(), 32);
        assert_ne!(generate_code_verifier(), v);
    }

    #[test]
    fn s256_matches_rfc_7636_appendix_b() {
        assert_eq!(
            code_challenge_s256("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }
}
