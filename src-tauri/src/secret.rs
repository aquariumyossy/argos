//! At-rest protection for local secrets (Windows DPAPI).
//!
//! Chatwork tokens and SQLite settings share the same `protect` / `unprotect`
//! pair. Settings values are stored as UTF-8 text, so sealed secrets use a
//! versioned prefix plus standard Base64.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;

/// Versioned prefix for secrets sealed into SQLite text columns.
pub const SEAL_PREFIX: &str = "dpapi:v1:";

/// Seal a settings secret for SQLite. Empty stays empty. Already-sealed values
/// are returned unchanged so a re-save cannot double-encrypt.
pub fn seal_setting(plain: &str) -> Result<String, String> {
    if plain.is_empty() {
        return Ok(String::new());
    }
    if plain.starts_with(SEAL_PREFIX) {
        return Ok(plain.to_string());
    }
    let protected = protect(plain.as_bytes())?;
    Ok(format!("{SEAL_PREFIX}{}", STANDARD.encode(protected)))
}

/// Open a settings secret from SQLite.
///
/// Returns `(plaintext, stored_plaintext)` where `stored_plaintext` is true when
/// a non-empty legacy value was read and should be rewritten sealed.
/// Decryption failures log a label only and yield an empty string.
pub fn open_setting(stored: &str, label: &str) -> (String, bool) {
    if stored.is_empty() {
        return (String::new(), false);
    }
    let Some(payload) = stored.strip_prefix(SEAL_PREFIX) else {
        return (stored.to_string(), true);
    };
    match decode_sealed(payload) {
        Ok(plain) => (plain, false),
        Err(_) => {
            eprintln!("argos: failed to decrypt stored secret ({label})");
            (String::new(), false)
        }
    }
}

/// True when `stored` is a sealed value that cannot be opened on this machine.
pub fn secret_unreadable(stored: &str) -> bool {
    let Some(payload) = stored.strip_prefix(SEAL_PREFIX) else {
        return false;
    };
    decode_sealed(payload).is_err()
}

pub fn is_plaintext_secret(stored: &str) -> bool {
    !stored.is_empty() && !stored.starts_with(SEAL_PREFIX)
}

fn decode_sealed(payload: &str) -> Result<String, String> {
    let blob = STANDARD
        .decode(payload.as_bytes())
        .map_err(|_| "sealed secret is not valid base64".to_string())?;
    let plain = unprotect(&blob)?;
    String::from_utf8(plain).map_err(|_| "sealed secret is not valid utf-8".to_string())
}

pub fn protect(data: &[u8]) -> Result<Vec<u8>, String> {
    protect_impl(data)
}

pub fn unprotect(data: &[u8]) -> Result<Vec<u8>, String> {
    unprotect_impl(data)
}

#[cfg(windows)]
fn protect_impl(data: &[u8]) -> Result<Vec<u8>, String> {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let mut in_blob = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(
            &mut in_blob,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .map_err(|e| format!("トークンの暗号化に失敗しました ({e})"))?;
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let out = slice.to_vec();
        let _ = LocalFree(Some(HLOCAL(out_blob.pbData as _)));
        Ok(out)
    }
}

#[cfg(windows)]
fn unprotect_impl(data: &[u8]) -> Result<Vec<u8>, String> {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let mut in_blob = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(
            &mut in_blob,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .map_err(|_| "トークンの復号に失敗しました。再入力してください。".to_string())?;
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let out = slice.to_vec();
        let _ = LocalFree(Some(HLOCAL(out_blob.pbData as _)));
        Ok(out)
    }
}

/// Non-Windows builds: reversible XOR for unit tests and CI only — not for production secrets.
#[cfg(not(windows))]
fn protect_impl(data: &[u8]) -> Result<Vec<u8>, String> {
    Ok(data.iter().map(|b| b ^ 0xA5).collect())
}

#[cfg(not(windows))]
fn unprotect_impl(data: &[u8]) -> Result<Vec<u8>, String> {
    Ok(data.iter().map(|b| b ^ 0xA5).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_roundtrip_and_empty_stays_empty() {
        assert_eq!(seal_setting("").unwrap(), "");
        assert_eq!(open_setting("", "test").0, "");
        let sealed = seal_setting("secret-value").unwrap();
        assert!(sealed.starts_with(SEAL_PREFIX));
        assert_ne!(sealed, "secret-value");
        assert_eq!(
            open_setting(&sealed, "test"),
            ("secret-value".into(), false)
        );
        assert_eq!(seal_setting(&sealed).unwrap(), sealed);
    }

    #[test]
    fn legacy_plaintext_opens_without_prefix() {
        assert_eq!(
            open_setting("legacy-plain", "test"),
            ("legacy-plain".into(), true)
        );
    }

    #[test]
    fn decrypt_failure_returns_empty_without_leaking() {
        let bogus = format!("{SEAL_PREFIX}not-valid-base64!!!");
        let (plain, migrate) = open_setting(&bogus, "llm_api_key");
        assert!(plain.is_empty());
        assert!(!migrate);
        assert!(!plain.contains("not-valid"));
    }
}
