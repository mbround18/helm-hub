//! AES-256-GCM encryption for GitHub access tokens stored at rest.
//!
//! Each token is stored as `{12-byte nonce hex}:{ciphertext hex}`.
//! A fresh random nonce is generated per encryption so repeated encryptions
//! of the same plaintext produce different ciphertexts.

use aes_gcm::{
    Aes256Gcm, KeyInit,
    aead::{Aead, Generate, Nonce},
};

use crate::error::AppError;

pub fn encrypt_token(plaintext: &str, key: &[u8; 32]) -> Result<String, AppError> {
    let cipher = Aes256Gcm::new(key.into());
    // Fresh random 96-bit nonce from the OS RNG.
    let nonce = Nonce::<Aes256Gcm>::generate();
    let ciphertext = cipher
        .encrypt(&nonce, plaintext.as_bytes())
        .map_err(|e| AppError::Internal(format!("Token encryption failed: {e}")))?;
    Ok(format!(
        "{}:{}",
        hex::encode(nonce),
        hex::encode(ciphertext)
    ))
}

pub fn decrypt_token(stored: &str, key: &[u8; 32]) -> Result<String, AppError> {
    let (nonce_hex, ct_hex) = stored
        .split_once(':')
        .ok_or_else(|| AppError::Internal("Malformed encrypted token".into()))?;

    let nonce_bytes =
        hex::decode(nonce_hex).map_err(|_| AppError::Internal("Invalid token nonce".into()))?;
    if nonce_bytes.len() != 12 {
        return Err(AppError::Internal("Invalid token nonce length".into()));
    }
    let mut nonce = Nonce::<Aes256Gcm>::default();
    nonce.copy_from_slice(&nonce_bytes);

    let ct =
        hex::decode(ct_hex).map_err(|_| AppError::Internal("Invalid token ciphertext".into()))?;

    let cipher = Aes256Gcm::new(key.into());
    let plain = cipher
        .decrypt(&nonce, ct.as_ref())
        .map_err(|_| AppError::Internal("Token decryption failed".into()))?;

    String::from_utf8(plain).map_err(|_| AppError::Internal("Token UTF-8 error".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: [u8; 32] = [7u8; 32];

    /// Produced by aes-gcm 0.10 (`encrypt_token` before the 0.11 upgrade).
    /// Tokens already stored at rest must keep decrypting.
    const LEGACY_TOKEN: &str = "9e610a82e79be0d491cde5a3:beaed82473511067cdc2a3cde0cb08474e220692807a46d92bea4843cf274e4f97641b";

    #[test]
    fn decrypts_token_from_previous_aes_gcm_release() {
        assert_eq!(decrypt_token(LEGACY_TOKEN, &KEY).unwrap(), "ghp_fixtureToken123");
        assert!(decrypt_token(LEGACY_TOKEN, &[8u8; 32]).is_err());
    }

    #[test]
    fn round_trips_with_fresh_nonce() {
        let a = encrypt_token("ghp_abc", &KEY).unwrap();
        let b = encrypt_token("ghp_abc", &KEY).unwrap();
        assert_ne!(a, b, "each encryption gets a fresh nonce");
        let (nonce_hex, _) = a.split_once(':').unwrap();
        assert_eq!(nonce_hex.len(), 24, "12-byte nonce");
        assert_eq!(decrypt_token(&a, &KEY).unwrap(), "ghp_abc");
        assert_eq!(decrypt_token(&b, &KEY).unwrap(), "ghp_abc");
    }
}
