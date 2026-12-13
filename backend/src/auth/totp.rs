use base32::{Alphabet, encode};
use rand::{TryRng, rngs::SysRng};
use totp_rs::{Algorithm, Secret, TOTP};

use crate::error::AppError;

/// Generate a new random base-32 TOTP secret.
pub fn generate_secret() -> String {
    let mut bytes = [0u8; 20]; // 160-bit secret
    SysRng
        .try_fill_bytes(&mut bytes)
        .expect("OS random number generator unavailable");
    encode(Alphabet::Rfc4648 { padding: false }, &bytes)
}

/// Build the `otpauth://` provisioning URI shown in QR codes.
pub fn provisioning_uri(
    username: &str,
    secret_b32: &str,
    issuer: &str,
) -> Result<String, AppError> {
    let totp = build_totp(username, secret_b32, issuer)?;
    Ok(totp.get_url())
}

/// Verify a 6-digit TOTP code against the stored secret.
pub fn verify_code(
    secret_b32: &str,
    code: &str,
    username: &str,
    issuer: &str,
) -> Result<bool, AppError> {
    let totp = build_totp(username, secret_b32, issuer)?;
    totp.check_current(code)
        .map_err(|e| AppError::Internal(e.to_string()))
}

fn build_totp(username: &str, secret_b32: &str, issuer: &str) -> Result<TOTP, AppError> {
    TOTP::new(
        Algorithm::SHA1,
        6,
        1,
        30,
        Secret::Encoded(secret_b32.to_string())
            .to_bytes()
            .map_err(|e| AppError::Internal(e.to_string()))?,
        Some(issuer.to_string()),
        username.to_string(),
    )
    .map_err(|e| AppError::Internal(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generate_secret_is_160_bit_base32_and_random() {
        let a = generate_secret();
        let b = generate_secret();
        // 20 bytes -> 32 unpadded base32 characters.
        assert_eq!(a.len(), 32);
        assert!(a.chars().all(|c| c.is_ascii_uppercase() || ('2'..='7').contains(&c)));
        assert_ne!(a, b);
        assert!(provisioning_uri("alice", &a, "helm-hub").is_ok());
    }
}
