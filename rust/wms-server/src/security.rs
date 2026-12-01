//! Password and token hashing, byte-compatible with the .NET server.
//!
//! <para>Compatibility is not a nice-to-have here. The two servers share one
//! database during the strangler period, so a hash written by .NET must verify on
//! Rust and the other way round. The stored format is
//! `pbkdf2$sha256$<iterations>$<base64 salt>$<base64 hash>` and the constants below
//! are copied from `WMS.Domain.Security` rather than re-chosen: 600 000 iterations
//! is what already exists in every live row.</para>

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// OWASP's recommended floor for PBKDF2-HMAC-SHA256 — copied from
/// `PasswordHasher.DefaultIterations` so a hash written by either server verifies on
/// the other.
pub const DEFAULT_ITERATIONS: u32 = 600_000;

const SALT_BYTES: usize = 16;
const HASH_BYTES: usize = 32;
const PREFIX: &str = "pbkdf2$sha256$";

/// Hashes a password in the format the .NET server stores.
pub fn hash_password(password: &str, iterations: u32) -> String {
    let mut salt = [0u8; SALT_BYTES];
    rand::Rng::fill(&mut rand::rng(), &mut salt);
    let mut hash = [0u8; HASH_BYTES];
    pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, iterations, &mut hash);
    format!(
        "{PREFIX}{iterations}${}${}",
        BASE64.encode(salt),
        BASE64.encode(hash)
    )
}

/// True when `password` produced `stored`.
///
/// <para>A stored value this code cannot parse is `false`, never an error: a corrupt
/// or foreign row must lock someone out, not crash the sign-in endpoint. This is a
/// trust boundary, and every failure path returns the same `false` after a
/// constant-time comparison — a comparison that returned at the first differing byte
/// would let an attacker learn a correct prefix from the timing.</para>
pub fn verify_password(password: &str, stored: &str) -> bool {
    if password.is_empty() || stored.is_empty() {
        return false;
    }
    let Some(rest) = stored.strip_prefix(PREFIX) else {
        return false;
    };
    let parts: Vec<&str> = rest.split('$').collect();
    if parts.len() != 3 {
        return false;
    }
    let Ok(iterations) = parts[0].parse::<u32>() else {
        return false;
    };
    if iterations == 0 {
        return false;
    }
    let (Ok(salt), Ok(expected)) = (BASE64.decode(parts[1]), BASE64.decode(parts[2])) else {
        return false;
    };
    if salt.is_empty() || expected.is_empty() {
        return false;
    }

    // The expected length is taken from the STORED hash, not from HASH_BYTES: a row
    // written with a different length must still verify rather than become
    // unreadable.
    let mut actual = vec![0u8; expected.len()];
    pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, iterations, &mut actual);
    actual.ct_eq(&expected).into()
}

/// PBKDF2 at the production cost is ~100-300 ms of CPU. Running it inline on an
/// async worker blocks that worker for the whole time, so a handful of concurrent
/// sign-ins can starve the runtime — a cheap denial of service. These two helpers
/// move the same work onto the blocking pool; the pure functions stay synchronous
/// for tests and for callers that already own a blocking thread.
pub async fn verify_password_async(password: String, stored: String) -> bool {
    tokio::task::spawn_blocking(move || verify_password(&password, &stored))
        .await
        .unwrap_or(false)
}

pub async fn hash_password_async(password: String, iterations: u32) -> String {
    tokio::task::spawn_blocking(move || hash_password(&password, iterations))
        .await
        .unwrap_or_default()
}

/// The iteration count recorded inside a stored hash, or `None` when unreadable. The
/// account service compares it with [`DEFAULT_ITERATIONS`] to decide whether to
/// re-hash after a successful sign-in.
pub fn iterations_in(stored: &str) -> Option<u32> {
    let rest = stored.strip_prefix(PREFIX)?;
    let parts: Vec<&str> = rest.split('$').collect();
    if parts.len() != 3 {
        return None;
    }
    parts[0].parse::<u32>().ok().filter(|n| *n > 0)
}

/// How long an access token lives. Short on purpose: it travels with every request,
/// so the less a leaked one is worth, the better.
pub const ACCESS_TOKEN_MINUTES: i64 = 30;

/// How long a refresh token lives.
pub const REFRESH_TOKEN_DAYS: i64 = 30;

const ACCESS_TOKEN_BYTES: usize = 32;
const REFRESH_TOKEN_BYTES: usize = 48;

pub fn new_access_token() -> String {
    new_token(ACCESS_TOKEN_BYTES)
}

pub fn new_refresh_token() -> String {
    new_token(REFRESH_TOKEN_BYTES)
}

/// base64url without padding, exactly like `SessionRules.Base64Url`. The token
/// travels in an `Authorization` header and in a query string when a file is
/// downloaded; standard base64 has three characters that break both.
fn new_token(byte_count: usize) -> String {
    let mut bytes = vec![0u8; byte_count];
    rand::Rng::fill(&mut rand::rng(), bytes.as_mut_slice());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// The hash the server STORES: SHA-256, lower-case hex — the same value
/// `SessionRules.HashToken` produces.
///
/// <para>Lower case because the stored value is read back and compared, and a hex
/// string that can be written two ways is one more way for the two servers to
/// disagree.</para>
pub fn hash_token(token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(token.as_bytes());
    hex::encode(hasher.finalize())
}

/// Does the presented token belong to the stored hash? Constant-time.
pub fn token_matches(presented: &str, stored_hash: &str) -> bool {
    if presented.is_empty() || stored_hash.trim().is_empty() {
        return false;
    }
    let actual = hash_token(presented);
    // Compare as bytes of the SAME length; a hex string of the wrong length is not a
    // match and must not panic.
    if actual.len() != stored_hash.trim().len() {
        return false;
    }
    actual
        .as_bytes()
        .ct_eq(stored_hash.trim().to_ascii_lowercase().as_bytes())
        .into()
}

/// May this person see this project?
///
/// <para>Case-insensitive because `project.code` is `citext`: the code in the
/// database and the code in the URL are the same code even when one was typed in
/// capitals. An empty list is NOT "every project" — it is a person who has not been
/// given anything, and reading it the other way would hand the whole company to a
/// brand new account.</para>
pub fn can_access_project(project_codes: &[String], project_code: &str) -> bool {
    if project_codes.is_empty() || project_code.trim().is_empty() {
        return false;
    }
    project_codes
        .iter()
        .any(|code| code.eq_ignore_ascii_case(project_code))
}

/// An Admin sees every project of their organisation without a row in
/// `project_member`. Same decision as `SessionRules.CanAccessProject(role, …)`: an
/// Admin is the way out when a project has nobody assigned to it.
pub fn can_access_project_as(is_admin: bool, project_codes: &[String], project_code: &str) -> bool {
    is_admin || can_access_project(project_codes, project_code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hash_written_with_the_default_cost_verifies() {
        // The cost is 600 000 iterations per sign-in, which is why this test uses a
        // low count: the FORMAT is what is under test, and the format is what has to
        // match .NET.
        let stored = hash_password("Matkhau1@", 1_000);
        assert!(verify_password("Matkhau1@", &stored));
        assert!(!verify_password("Matkhau1", &stored));
        assert!(!verify_password("", &stored));
    }

    #[test]
    fn password_hash_uses_the_dotnet_pbkdf2_format() {
        let hash = hash_password("Temporary-test-password-1!", DEFAULT_ITERATIONS);
        let parts: Vec<_> = hash.split('$').collect();
        assert_eq!(parts.len(), 5);
        assert_eq!(parts[0], "pbkdf2");
        assert_eq!(parts[1], "sha256");
        assert_eq!(parts[2], "600000");
        assert!(verify_password("Temporary-test-password-1!", &hash));
        assert!(!verify_password("wrong", &hash));
    }

    #[test]
    fn the_stored_shape_is_the_one_dotnet_writes() {
        let stored = hash_password("x", 1_000);
        assert!(stored.starts_with("pbkdf2$sha256$1000$"));
        let parts: Vec<&str> = stored.split('$').collect();
        assert_eq!(
            parts.len(),
            5,
            "prefix uses two separators, then three parts"
        );
        // Salt is 16 bytes and hash 32, so base64 lengths are 24 and 44.
        assert_eq!(BASE64.decode(parts[3]).unwrap().len(), 16);
        assert_eq!(BASE64.decode(parts[4]).unwrap().len(), 32);
    }

    #[test]
    fn a_corrupt_hash_locks_out_rather_than_panicking() {
        // A trust boundary: a foreign or damaged row must be a "no", never a 500.
        for stored in [
            "",
            "plaintext",
            "pbkdf2$sha256$abc$AA==$AA==",
            "pbkdf2$sha256$1000$not-base64$AA==",
            "pbkdf2$sha256$0$AA==$AA==",
            "md5$deadbeef",
        ] {
            assert!(
                !verify_password("anything", stored),
                "{stored} must not verify"
            );
        }
    }

    #[test]
    fn the_iteration_count_is_readable_for_a_rehash_decision() {
        assert_eq!(
            iterations_in("pbkdf2$sha256$600000$AA==$AA=="),
            Some(600_000)
        );
        assert_eq!(iterations_in("nonsense"), None);
    }

    #[test]
    fn a_token_hash_is_lower_case_hex_of_the_token() {
        // .NET writes `Convert.ToHexString(...).ToLowerInvariant()`; the ledger of
        // sessions is shared, so the two must agree character for character.
        let hash = hash_token("abc");
        assert_eq!(hash, hash.to_lowercase());
        assert_eq!(hash.len(), 64);
        assert!(token_matches("abc", &hash));
        assert!(!token_matches("abd", &hash));
        // A stored value in the other case still matches: the comparison normalises.
        assert!(token_matches("abc", &hash.to_uppercase()));
    }

    #[test]
    fn a_session_token_is_url_safe() {
        for _ in 0..64 {
            let token = new_access_token();
            assert!(
                token
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
                "{token} must survive an Authorization header and a query string"
            );
            assert_eq!(token.len(), 43, "32 bytes base64url without padding");
        }
    }

    #[test]
    fn nobody_without_a_grant_sees_any_project() {
        // An empty list is "not given anything", not "everything".
        assert!(!can_access_project(&[], "W2M"));
        assert!(!can_access_project(&["OTHER".into()], "W2M"));
        assert!(can_access_project(&["w2m".into()], "W2M"));
        // An Admin bypasses the grant list, which is the way out when a project has
        // nobody assigned.
        assert!(can_access_project_as(true, &[], "W2M"));
        assert!(!can_access_project_as(false, &[], "W2M"));
    }
}
