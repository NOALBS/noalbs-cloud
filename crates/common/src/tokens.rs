//! Secret tokens handed out once (invite links, OBS connect tokens) and only
//! stored as a SHA-256 hash.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};

/// Random bytes in a token (256 bits).
const TOKEN_BYTES: usize = 32;

/// Generates a URL-safe random token (43 characters).
///
/// # Panics
///
/// If the operating system's random number generator is unavailable.
pub fn generate() -> String {
    let mut bytes = [0u8; TOKEN_BYTES];
    getrandom::fill(&mut bytes).expect("the OS random number generator is available");
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Characters of [`password`]: letters and digits, so it's easy to type on a
/// phone.
const PASSWORD_CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
/// Length of [`password`] (about 119 bits).
const PASSWORD_LENGTH: usize = 20;

/// Generates a random password of letters and digits, for secrets people type
/// into another app (Moblin's remote control).
///
/// # Panics
///
/// If the operating system's random number generator is unavailable.
pub fn password() -> String {
    // 248 is the largest multiple of 62 below 256: rejecting bytes above it keeps
    // every character equally likely.
    let limit = (256 / PASSWORD_CHARS.len() * PASSWORD_CHARS.len()) as u8;
    let mut password = String::with_capacity(PASSWORD_LENGTH);
    let mut bytes = [0u8; 32];
    while password.len() < PASSWORD_LENGTH {
        getrandom::fill(&mut bytes).expect("the OS random number generator is available");
        for &byte in bytes.iter().filter(|&&byte| byte < limit) {
            if password.len() == PASSWORD_LENGTH {
                break;
            }
            password.push(PASSWORD_CHARS[usize::from(byte) % PASSWORD_CHARS.len()] as char);
        }
    }
    password
}

const USER_CODE_CHARS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// Generates an eight-character code that is easy to read aloud.
pub fn user_code() -> String {
    let limit = (256 / USER_CODE_CHARS.len() * USER_CODE_CHARS.len()) as u16;
    let mut code = String::with_capacity(8);
    let mut bytes = [0u8; 32];
    while code.len() < 8 {
        getrandom::fill(&mut bytes).expect("the OS random number generator is available");
        for &byte in bytes.iter().filter(|&&byte| u16::from(byte) < limit) {
            if code.len() == 8 {
                break;
            }
            code.push(USER_CODE_CHARS[usize::from(byte) % USER_CODE_CHARS.len()] as char);
        }
    }
    code.insert(4, '-');
    code
}

/// Recognisable prefixes for OAuth2 identifiers and opaque tokens so secret
/// scanners and operators can tell them apart at a glance.
pub const OAUTH_CLIENT_ID_PREFIX: &str = "noalbs_app_";
pub const OAUTH_CLIENT_SECRET_PREFIX: &str = "noalbs_cs_";
pub const OAUTH_AUTH_CODE_PREFIX: &str = "noalbs_ac_";
pub const OAUTH_ACCESS_TOKEN_PREFIX: &str = "noalbs_at_";
pub const OAUTH_REFRESH_TOKEN_PREFIX: &str = "noalbs_rt_";

/// Generates a public OAuth2 `client_id` (`noalbs_app_…`).
pub fn oauth_client_id() -> String {
    format!("{OAUTH_CLIENT_ID_PREFIX}{}", generate())
}

/// Generates an OAuth2 client secret (`noalbs_cs_…`) for a confidential app.
/// Store only [`hash_text`] of this value.
pub fn oauth_client_secret() -> String {
    format!("{OAUTH_CLIENT_SECRET_PREFIX}{}", generate())
}

/// Generates a single-use OAuth2 authorization code (`noalbs_ac_…`).
/// Store only [`hash_text`] of this value.
pub fn oauth_authorization_code() -> String {
    format!("{OAUTH_AUTH_CODE_PREFIX}{}", generate())
}

/// Generates an opaque OAuth2 access token (`noalbs_at_…`).
/// Store only [`hash_text`] of this value.
pub fn oauth_access_token() -> String {
    format!("{OAUTH_ACCESS_TOKEN_PREFIX}{}", generate())
}

/// Generates an opaque OAuth2 refresh token (`noalbs_rt_…`).
/// Store only [`hash_text`] of this value.
pub fn oauth_refresh_token() -> String {
    format!("{OAUTH_REFRESH_TOKEN_PREFIX}{}", generate())
}

/// Computes the PKCE S256 `code_challenge` for `verifier`:
/// `BASE64URL-ENCODE(SHA256(ASCII(verifier)))` (RFC 7636 §4.2).
pub fn pkce_s256_challenge(verifier: &str) -> String {
    hash_text(verifier)
}

/// The SHA-256 of a token, which is what gets stored and looked up.
pub fn hash(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

/// A text representation for schemas that store hashes in text columns.
pub fn hash_text(token: &str) -> String {
    URL_SAFE_NO_PAD.encode(hash(token))
}

#[cfg(test)]
mod tests {
    use super::{
        OAUTH_ACCESS_TOKEN_PREFIX, OAUTH_AUTH_CODE_PREFIX, OAUTH_CLIENT_ID_PREFIX,
        OAUTH_CLIENT_SECRET_PREFIX, OAUTH_REFRESH_TOKEN_PREFIX, USER_CODE_CHARS, generate, hash,
        hash_text, oauth_access_token, oauth_authorization_code, oauth_client_id,
        oauth_client_secret, oauth_refresh_token, password, pkce_s256_challenge, user_code,
    };

    #[test]
    fn passwords_are_alphanumeric_and_unique() {
        let a = password();
        assert_eq!(a.len(), 20);
        assert!(a.chars().all(|c| c.is_ascii_alphanumeric()));
        assert_ne!(a, password());
    }

    #[test]
    fn tokens_are_url_safe_and_unique() {
        let a = generate();
        let b = generate();
        assert_eq!(a.len(), 43);
        assert_ne!(a, b);
        assert!(
            a.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        );
    }

    #[test]
    fn user_codes_are_readable_and_unique() {
        let a = user_code();
        assert_eq!(a.len(), 9);
        assert_eq!(&a[4..5], "-");
        assert!(
            a.bytes()
                .filter(|byte| *byte != b'-')
                .all(|byte| USER_CODE_CHARS.contains(&byte))
        );
        assert_ne!(a, user_code());
    }

    #[test]
    fn hash_is_stable_and_distinguishes_tokens() {
        assert_eq!(hash("abc"), hash("abc"));
        assert_ne!(hash("abc"), hash("abd"));
        assert_eq!(hash_text("abc"), hash_text("abc"));
        assert_ne!(hash_text("abc"), hash_text("abd"));
    }

    #[test]
    fn oauth_tokens_have_distinct_prefixes_and_high_entropy() {
        let cases = [
            (oauth_client_id(), oauth_client_id(), OAUTH_CLIENT_ID_PREFIX),
            (
                oauth_client_secret(),
                oauth_client_secret(),
                OAUTH_CLIENT_SECRET_PREFIX,
            ),
            (
                oauth_authorization_code(),
                oauth_authorization_code(),
                OAUTH_AUTH_CODE_PREFIX,
            ),
            (
                oauth_access_token(),
                oauth_access_token(),
                OAUTH_ACCESS_TOKEN_PREFIX,
            ),
            (
                oauth_refresh_token(),
                oauth_refresh_token(),
                OAUTH_REFRESH_TOKEN_PREFIX,
            ),
        ];

        for (first, second, prefix) in cases {
            assert!(
                first.starts_with(prefix),
                "{first} should start with {prefix}"
            );
            assert_eq!(first.len(), prefix.len() + 43);
            assert_ne!(first, second);
            assert!(
                first
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            );
        }
    }

    #[test]
    fn pkce_s256_matches_rfc_7636_appendix_b() {
        // RFC 7636 Appendix B test vector.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let expected = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
        assert_eq!(pkce_s256_challenge(verifier), expected);
    }
}
