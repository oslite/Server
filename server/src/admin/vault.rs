use base64::engine::general_purpose::STANDARD_NO_PAD;
use base64::Engine;
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use rand::rngs::OsRng;
use rand::RngCore;

use crate::error::{ApiError, ApiResult};
use crate::security::hmac_sha256_hex;

const PREFIX: &str = "v1:";

fn cipher(auth_secret: &str) -> ChaCha20Poly1305 {
    let key = hex::decode(hmac_sha256_hex(
        auth_secret.as_bytes(),
        b"solis/admin-vault/v1",
    ))
    .expect("hmac output is valid hex");
    ChaCha20Poly1305::new(Key::from_slice(&key))
}

pub fn seal(auth_secret: &str, plaintext: &[u8]) -> ApiResult<String> {
    let mut nonce = [0u8; 12];
    OsRng.fill_bytes(&mut nonce);
    let sealed = cipher(auth_secret)
        .encrypt(Nonce::from_slice(&nonce), plaintext)
        .map_err(|_| ApiError::internal("could not encrypt secret"))?;
    let mut combined = nonce.to_vec();
    combined.extend_from_slice(&sealed);
    Ok(format!("{PREFIX}{}", STANDARD_NO_PAD.encode(combined)))
}

pub fn open(auth_secret: &str, stored: &str) -> ApiResult<Vec<u8>> {
    let encoded = stored
        .strip_prefix(PREFIX)
        .ok_or_else(|| ApiError::internal("unknown vault format"))?;
    let combined = STANDARD_NO_PAD
        .decode(encoded)
        .map_err(|_| ApiError::internal("corrupt vault entry"))?;
    if combined.len() < 12 + 16 {
        return Err(ApiError::internal("corrupt vault entry"));
    }
    let (nonce, sealed) = combined.split_at(12);
    cipher(auth_secret)
        .decrypt(Nonce::from_slice(nonce), sealed)
        .map_err(|_| {
            ApiError::internal("vault entry could not be decrypted; was AUTH_SECRET changed?")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seals_and_opens() {
        let sealed = seal("secret-one", b"totp-seed").unwrap();
        assert!(sealed.starts_with("v1:"));
        assert_eq!(open("secret-one", &sealed).unwrap(), b"totp-seed");
        assert!(open("secret-two", &sealed).is_err());
        let mut tampered = sealed.clone();
        tampered.pop();
        tampered.push(if sealed.ends_with('A') { 'B' } else { 'A' });
        assert!(open("secret-one", &tampered).is_err());
    }
}
