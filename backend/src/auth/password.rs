use argon2::{
    Argon2,
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
};
use rand_core_06::OsRng;

use crate::error::AppError;

pub fn hash_password(password: &str) -> Result<String, AppError> {
    let salt = SaltString::generate(&mut OsRng);
    let argon2 = Argon2::default();
    argon2
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| AppError::Internal(e.to_string()))
}

pub fn verify_password(password: &str, hash: &str) -> Result<bool, AppError> {
    let parsed = PasswordHash::new(hash).map_err(|e| AppError::Internal(e.to_string()))?;
    Ok(Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Produced by argon2 0.5 (`hash_password` before the 0.6 upgrade).
    /// Stored hashes must keep verifying across crate upgrades.
    const LEGACY_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$ymQrIr6eu01B807FHsvLdg$+wNSj3UOlvabuu4n+MnSy9zWcLER47aeyQ0WNnlE/y8";

    #[test]
    fn verifies_hash_from_previous_argon2_release() {
        assert!(verify_password("correct horse battery staple", LEGACY_HASH).unwrap());
        assert!(!verify_password("wrong password", LEGACY_HASH).unwrap());
    }

    #[test]
    fn hash_round_trips_with_random_salt() {
        let a = hash_password("s3cret").unwrap();
        let b = hash_password("s3cret").unwrap();
        assert!(a.starts_with("$argon2id$"));
        assert_ne!(a, b, "each hash gets a fresh salt");
        assert!(verify_password("s3cret", &a).unwrap());
        assert!(!verify_password("nope", &a).unwrap());
    }
}
