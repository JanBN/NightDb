//! Cryptographic adapters for connection import/export:
//! - DbGate `simple-encryptor` v4 (SHA-256 key, AES-256-CBC + PKCS7, Encrypt-then-MAC HMAC-SHA256)
//! - NoSQLBooster legacy `createCipher("aes-128-cbc")` (OpenSSL `EVP_BytesToKey` MD5, read-only for import)
//! - RustDB modern passphrase-protected envelope (Argon2id + AES-256-GCM)

use aes::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit, block_padding::Pkcs7};
use aes_gcm::{Aes256Gcm, Nonce, aead::{Aead, KeyInit}};
use argon2::Argon2;
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use hmac::{Hmac, Mac};
use md5::{Digest as _, Md5};
use rand::{RngCore, rngs::OsRng};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use thiserror::Error;
use zeroize::{Zeroize, Zeroizing};

type Aes256CbcEnc = cbc::Encryptor<aes::Aes256>;
type Aes256CbcDec = cbc::Decryptor<aes::Aes256>;
type Aes128CbcDec = cbc::Decryptor<aes::Aes128>;
type HmacSha256 = Hmac<Sha256>;

/// DbGate's hardcoded transport/key-wrapping key from `packages/api/src/utility/crypting.js`.
pub const DBGATE_DEFAULT_KEY: &str =
    "mQAUaXhavRGJDxDTXSCg7Ej0xMmGCrx6OKA07DIMBiDcYYkvkaXjTAzPUEHEHEf9";

pub const DBGATE_CRYPT_PREFIX: &str = "crypt:";

const NOSQLBOOSTER_SHUFFLER: [usize; 100] = [
    47, 16, 39, 28, 32, 4, 44, 11, 91, 98, 53, 24, 85, 75, 66, 41, 22, 9, 31, 46, 25, 6, 18, 43,
    84, 70, 17, 35, 62, 60, 64, 77, 12, 0, 15, 14, 7, 61, 92, 5, 42, 78, 57, 81, 27, 93, 29, 86,
    51, 23, 13, 38, 19, 88, 80, 79, 56, 69, 59, 37, 54, 96, 1, 36, 94, 97, 99, 87, 40, 45, 26, 2,
    52, 3, 65, 8, 74, 71, 50, 76, 21, 68, 83, 33, 90, 20, 89, 72, 82, 67, 73, 95, 30, 34, 48, 10,
    63, 49, 55, 58,
];

#[derive(Debug, Error)]
pub enum CryptoError {
    #[error("invalid encrypted payload format")]
    InvalidFormat,
    #[error("HMAC verification failed (wrong key or corrupted data)")]
    InvalidHmac,
    #[error("decryption failed (wrong key or corrupted ciphertext)")]
    DecryptionFailed,
    #[error("key derivation failed")]
    KeyDerivationFailed,
    #[error("decrypted payload is not valid UTF-8")]
    InvalidUtf8,
}

/// Derive a 32-byte key from a secret string using SHA-256 (DbGate `simple-encryptor` v4).
fn dbgate_derive_key(secret: &str) -> Zeroizing<[u8; 32]> {
    let digest = Sha256::digest(secret.as_bytes());
    let mut key = Zeroizing::new([0u8; 32]);
    key.copy_from_slice(&digest);
    key
}

/// Generate a fresh 32-byte random transport key formatted as 64 lowercase hex characters.
pub fn dbgate_generate_transport_key() -> Zeroizing<String> {
    let mut bytes = Zeroizing::new([0u8; 32]);
    OsRng.fill_bytes(&mut *bytes);
    Zeroizing::new(hex::encode(&*bytes))
}

/// Encrypt a UTF-8 string using DbGate's `simple-encryptor` v4 format:
/// `hex(hmac_sha256) + hex(iv) + base64(aes_256_cbc_pkcs7)`.
pub fn dbgate_encrypt_str(secret: &str, plaintext: &str) -> Result<String, CryptoError> {
    let key = dbgate_derive_key(secret);
    let mut iv = [0u8; 16];
    OsRng.fill_bytes(&mut iv);

    let cipher = Aes256CbcEnc::new_from_slices(&*key, &iv)
        .map_err(|_| CryptoError::KeyDerivationFailed)?;
    let encrypted = cipher.encrypt_padded_vec_mut::<Pkcs7>(plaintext.as_bytes());

    let iv_and_cipher = format!("{}{}", hex::encode(iv), B64.encode(&encrypted));

    let mut mac =
        <HmacSha256 as Mac>::new_from_slice(&*key).map_err(|_| CryptoError::KeyDerivationFailed)?;
    mac.update(iv_and_cipher.as_bytes());
    let hmac_hex = hex::encode(mac.finalize().into_bytes());

    Ok(format!("{hmac_hex}{iv_and_cipher}"))
}

/// Decrypt a `simple-encryptor` v4 payload, verifying HMAC-SHA256 in constant time first.
pub fn dbgate_decrypt_str(secret: &str, payload: &str) -> Result<Zeroizing<String>, CryptoError> {
    if !payload.is_ascii() || payload.len() < 96 {
        return Err(CryptoError::InvalidFormat);
    }

    let (hmac_hex, iv_and_cipher) = payload.split_at(64);
    let expected_hmac = hex::decode(hmac_hex).map_err(|_| CryptoError::InvalidFormat)?;
    if expected_hmac.len() != 32 {
        return Err(CryptoError::InvalidFormat);
    }

    let key = dbgate_derive_key(secret);
    let mut mac =
        <HmacSha256 as Mac>::new_from_slice(&*key).map_err(|_| CryptoError::KeyDerivationFailed)?;
    mac.update(iv_and_cipher.as_bytes());
    let computed_hmac = mac.finalize().into_bytes();

    if computed_hmac.ct_eq(&expected_hmac).unwrap_u8() != 1 {
        return Err(CryptoError::InvalidHmac);
    }

    let (iv_hex, cipher_b64) = iv_and_cipher.split_at(32);
    let iv = hex::decode(iv_hex).map_err(|_| CryptoError::InvalidFormat)?;
    if iv.len() != 16 {
        return Err(CryptoError::InvalidFormat);
    }
    let ciphertext = B64.decode(cipher_b64).map_err(|_| CryptoError::InvalidFormat)?;

    let cipher = Aes256CbcDec::new_from_slices(&*key, &iv)
        .map_err(|_| CryptoError::KeyDerivationFailed)?;
    let plain = cipher
        .decrypt_padded_vec_mut::<Pkcs7>(&ciphertext)
        .map_err(|_| CryptoError::DecryptionFailed)?;

    let text = String::from_utf8(plain).map_err(|_| CryptoError::InvalidUtf8)?;
    Ok(Zeroizing::new(text))
}

/// Encrypt a connection field value with DbGate's `"crypt:"` prefix (empty stays empty).
pub fn dbgate_encrypt_field(secret: &str, value: &str) -> Result<String, CryptoError> {
    if value.is_empty() {
        return Ok(String::new());
    }
    if value.starts_with(DBGATE_CRYPT_PREFIX) {
        return Ok(value.to_string());
    }
    Ok(format!(
        "{DBGATE_CRYPT_PREFIX}{}",
        dbgate_encrypt_str(secret, value)?
    ))
}

/// Decrypt a connection field value if it has DbGate's `"crypt:"` prefix; otherwise return as-is.
pub fn dbgate_decrypt_field(secret: &str, value: &str) -> Result<Zeroizing<String>, CryptoError> {
    if let Some(payload) = value.strip_prefix(DBGATE_CRYPT_PREFIX) {
        dbgate_decrypt_str(secret, payload)
    } else {
        Ok(Zeroizing::new(value.to_string()))
    }
}

/// Replicate NoSQLBooster's `shuffleString(s)` (`reverse` + fixed index permutation).
fn nosqlbooster_shuffle_string(s: &str) -> String {
    let rev: Vec<char> = s.chars().rev().collect();
    let mut out = String::with_capacity(rev.len());
    for &idx in &NOSQLBOOSTER_SHUFFLER {
        if idx < rev.len() {
            out.push(rev[idx]);
        }
    }
    if rev.len() > NOSQLBOOSTER_SHUFFLER.len() {
        for ch in &rev[NOSQLBOOSTER_SHUFFLER.len()..] {
            out.push(*ch);
        }
    }
    out
}

/// OpenSSL `EVP_BytesToKey(MD5, salt=null, count=1)` for AES-128-CBC (16B key + 16B IV).
fn evp_bytes_to_key_md5(password: &[u8]) -> ([u8; 16], [u8; 16]) {
    let mut d1 = Md5::new();
    d1.update(password);
    let key_digest = d1.finalize();

    let mut d2 = Md5::new();
    d2.update(key_digest);
    d2.update(password);
    let iv_digest = d2.finalize();

    let mut key = [0u8; 16];
    let mut iv = [0u8; 16];
    key.copy_from_slice(&key_digest);
    iv.copy_from_slice(&iv_digest);
    (key, iv)
}

/// Decrypt a NoSQLBooster hex-encoded `aes-128-cbc` field using the raw key name
/// (e.g. `"ConnectionKey"`, `"SSHPassword"`, `"SSHPassphrase"`).
pub fn nosqlbooster_decrypt_field(
    hex_ciphertext: &str,
    raw_key_name: &str,
) -> Result<Zeroizing<String>, CryptoError> {
    if hex_ciphertext.is_empty() {
        return Ok(Zeroizing::new(String::new()));
    }
    let ciphertext = hex::decode(hex_ciphertext).map_err(|_| CryptoError::InvalidFormat)?;
    let shuffled = Zeroizing::new(nosqlbooster_shuffle_string(raw_key_name));
    let (mut key, mut iv) = evp_bytes_to_key_md5(shuffled.as_bytes());

    let cipher = Aes128CbcDec::new_from_slices(&key, &iv)
        .map_err(|_| CryptoError::KeyDerivationFailed)?;
    let res = cipher
        .decrypt_padded_vec_mut::<Pkcs7>(&ciphertext)
        .map_err(|_| CryptoError::DecryptionFailed);
    key.zeroize();
    iv.zeroize();

    let plain = res?;
    let text = String::from_utf8(plain).map_err(|_| CryptoError::InvalidUtf8)?;
    Ok(Zeroizing::new(text))
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct RustDbEncryptedEnvelope {
    pub format: String,
    pub version: u32,
    pub kdf: String,
    pub salt_b64: String,
    pub nonce_b64: String,
    pub ciphertext_b64: String,
}

const RUSTDB_ENV_FORMAT: &str = "rustdb-backup";
const RUSTDB_ENV_VERSION: u32 = 1;

fn derive_argon2_key(passphrase: &str, salt: &[u8; 16]) -> Result<Zeroizing<[u8; 32]>, CryptoError> {
    let mut key = Zeroizing::new([0u8; 32]);
    Argon2::default()
        .hash_password_into(passphrase.as_bytes(), salt, &mut *key)
        .map_err(|_| CryptoError::KeyDerivationFailed)?;
    Ok(key)
}

/// Seal arbitrary JSON bytes into a passphrase-protected Argon2id + AES-256-GCM envelope.
pub fn seal_rustdb_envelope(
    passphrase: &str,
    plaintext_json: &[u8],
) -> Result<RustDbEncryptedEnvelope, CryptoError> {
    let mut salt = [0u8; 16];
    let mut nonce_bytes = [0u8; 12];
    OsRng.fill_bytes(&mut salt);
    OsRng.fill_bytes(&mut nonce_bytes);

    let key = derive_argon2_key(passphrase, &salt)?;
    let cipher = Aes256Gcm::new_from_slice(&*key).map_err(|_| CryptoError::KeyDerivationFailed)?;
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(nonce, plaintext_json)
        .map_err(|_| CryptoError::DecryptionFailed)?;

    Ok(RustDbEncryptedEnvelope {
        format: RUSTDB_ENV_FORMAT.to_string(),
        version: RUSTDB_ENV_VERSION,
        kdf: "argon2id".to_string(),
        salt_b64: B64.encode(salt),
        nonce_b64: B64.encode(nonce_bytes),
        ciphertext_b64: B64.encode(ciphertext),
    })
}

/// Open a passphrase-protected Argon2id + AES-256-GCM envelope.
pub fn open_rustdb_envelope(
    passphrase: &str,
    env: &RustDbEncryptedEnvelope,
) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
    if env.format != RUSTDB_ENV_FORMAT || env.version != RUSTDB_ENV_VERSION {
        return Err(CryptoError::InvalidFormat);
    }
    let salt_vec = B64.decode(&env.salt_b64).map_err(|_| CryptoError::InvalidFormat)?;
    let nonce_vec = B64.decode(&env.nonce_b64).map_err(|_| CryptoError::InvalidFormat)?;
    let ciphertext = B64
        .decode(&env.ciphertext_b64)
        .map_err(|_| CryptoError::InvalidFormat)?;

    let salt: [u8; 16] = salt_vec
        .try_into()
        .map_err(|_| CryptoError::InvalidFormat)?;
    if nonce_vec.len() != 12 {
        return Err(CryptoError::InvalidFormat);
    }

    let key = derive_argon2_key(passphrase, &salt)?;
    let cipher = Aes256Gcm::new_from_slice(&*key).map_err(|_| CryptoError::KeyDerivationFailed)?;
    let nonce = Nonce::from_slice(&nonce_vec);
    let plain = cipher
        .decrypt(nonce, ciphertext.as_ref())
        .map_err(|_| CryptoError::DecryptionFailed)?;

    Ok(Zeroizing::new(plain))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dbgate_roundtrip_and_tamper_detection() {
        let key = dbgate_generate_transport_key();
        assert_eq!(key.len(), 64);

        let encrypted = dbgate_encrypt_field(&key, "p@ssw0rd!čšž").unwrap();
        assert!(encrypted.starts_with(DBGATE_CRYPT_PREFIX));
        assert!(!encrypted.contains("p@ssw0rd"));

        let decrypted = dbgate_decrypt_field(&key, &encrypted).unwrap();
        assert_eq!(&*decrypted, "p@ssw0rd!čšž");

        // Wrong key fails HMAC check
        assert!(matches!(
            dbgate_decrypt_field("wrong-key", &encrypted),
            Err(CryptoError::InvalidHmac)
        ));

        // Tampered payload fails HMAC check
        let mut tampered = encrypted.clone();
        let last = tampered.pop().unwrap();
        tampered.push(if last == 'a' { 'b' } else { 'a' });
        assert!(matches!(
            dbgate_decrypt_field(&key, &tampered),
            Err(CryptoError::InvalidHmac)
        ));
    }

    #[test]
    fn rustdb_envelope_roundtrip() {
        let payload = br#"{"connections":[{"name":"prod"}]}"#;
        let env = seal_rustdb_envelope("hunter2-passphrase", payload).unwrap();
        let opened = open_rustdb_envelope("hunter2-passphrase", &env).unwrap();
        assert_eq!(&*opened, payload);

        assert!(open_rustdb_envelope("wrong-pass", &env).is_err());
    }

    #[test]
    fn nosqlbooster_shuffle_and_decrypt_smoke() {
        let shuffled = nosqlbooster_shuffle_string("ConnectionKey");
        assert_eq!(shuffled.len(), "ConnectionKey".len());
        assert_ne!(shuffled, "ConnectionKey");
    }
}
