//! The shared tokens that guard the shadow's HTTP endpoints (events, gateway).

use axum::http::HeaderMap;
use axum::http::header::AUTHORIZATION;

/// Constant time: the digests are compared, so neither the content nor the length of
/// `want` leaks through timing. An empty `want` matches nothing (fail closed). SHA-256
/// only as a fixed-length mask here, not as an identity hash.
#[allow(clippy::disallowed_types)]
pub fn token_eq(given: &str, want: &str) -> bool {
    use sha2::Digest;
    let (a, b) = (sha2::Sha256::digest(given), sha2::Sha256::digest(want));
    let diff = a
        .iter()
        .zip(b.iter())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y));
    diff == 0 && !want.is_empty()
}

/// The `Authorization: Bearer <token>` value, if any.
pub fn bearer(h: &HeaderMap) -> Option<&str> {
    h.get(AUTHORIZATION)?.to_str().ok()?.strip_prefix("Bearer ")
}

/// A token from the environment: required and non-empty, else the process refuses to start.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn env_token(name: &str) -> anyhow::Result<String> {
    std::env::var(name)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| anyhow::anyhow!("{name} is not set"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_eq_is_exact_and_fails_closed() {
        assert!(token_eq("abc", "abc"));
        assert!(!token_eq("abd", "abc"));
        assert!(!token_eq("abcd", "abc"));
        assert!(!token_eq("", ""));
    }
}
