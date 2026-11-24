//! Chromium `os_crypt` on Windows, which Electron's `safeStorage` uses: AES-256-GCM with a key
//! kept DPAPI-protected in `<userData>/Local State` (`os_crypt.encrypted_key`, base64 of `"DPAPI"` +
//! blob). An encrypted value is `"v10"` + 12-byte nonce + ciphertext + 16-byte tag. Reading and
//! writing the same format keeps secrets (and cookies) readable by both builds.
//!
//! Other platforms use the OS keychain for the key (macOS) or libsecret (Linux); those aren't read
//! here, so [`OsCryptKey::load`] returns None there and callers fall back to plain values.

use std::path::Path;

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;

const PREFIX: &[u8] = b"v10";
const NONCE_LEN: usize = 12;

/// The unwrapped 32-byte AES key.
#[derive(Clone)]
pub struct OsCryptKey([u8; 32]);

impl std::fmt::Debug for OsCryptKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OsCryptKey(..)")
    }
}

impl OsCryptKey {
    pub fn from_bytes(b: [u8; 32]) -> Self {
        OsCryptKey(b)
    }

    /// Reads and unwraps the key from `<user_data_dir>/Local State`; None when the file, the key or
    /// DPAPI is unavailable.
    pub fn load(user_data_dir: &Path) -> Option<OsCryptKey> {
        let text = std::fs::read_to_string(user_data_dir.join("Local State")).ok()?;
        let v: serde_json::Value = serde_json::from_str(&text).ok()?;
        let b64 = v.get("os_crypt")?.get("encrypted_key")?.as_str()?;
        let wrapped = B64.decode(b64).ok()?;
        let blob = wrapped.strip_prefix(b"DPAPI")?;
        let key = dpapi_unprotect(blob)?;
        let arr: [u8; 32] = key.as_slice().try_into().ok()?;
        Some(OsCryptKey(arr))
    }

    /// `v10` + nonce + ciphertext + tag.
    pub fn encrypt(&self, plain: &[u8]) -> Option<Vec<u8>> {
        let cipher = Aes256Gcm::new_from_slice(&self.0).ok()?;
        let nonce_bytes = crate::clock::random_bytes(NONCE_LEN);
        let ct = cipher.encrypt(Nonce::from_slice(&nonce_bytes), plain).ok()?;
        let mut out = Vec::with_capacity(PREFIX.len() + NONCE_LEN + ct.len());
        out.extend_from_slice(PREFIX);
        out.extend_from_slice(&nonce_bytes);
        out.extend_from_slice(&ct);
        Some(out)
    }

    /// Decrypts a `v10` blob; None for other formats or a wrong key.
    pub fn decrypt(&self, blob: &[u8]) -> Option<Vec<u8>> {
        let rest = blob.strip_prefix(PREFIX)?;
        if rest.len() < NONCE_LEN + 16 {
            return None;
        }
        let (nonce, ct) = rest.split_at(NONCE_LEN);
        let cipher = Aes256Gcm::new_from_slice(&self.0).ok()?;
        cipher.decrypt(Nonce::from_slice(nonce), ct).ok()
    }
}

#[cfg(windows)]
fn dpapi_unprotect(blob: &[u8]) -> Option<Vec<u8>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CryptUnprotectData};

    let input = CRYPT_INTEGER_BLOB { cbData: u32::try_from(blob.len()).ok()?, pbData: blob.as_ptr() as *mut u8 };
    let mut output = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
    // SAFETY: `input` points at `blob`, which outlives the call; on success Windows allocates
    // `output.pbData` with LocalAlloc, which is copied and then freed exactly once below.
    let ok =
        unsafe { CryptUnprotectData(&input, std::ptr::null_mut(), std::ptr::null(), std::ptr::null(), std::ptr::null(), 0, &mut output) };
    if ok == 0 || output.pbData.is_null() {
        return None;
    }
    // SAFETY: Windows reported `cbData` valid bytes at `pbData`.
    let out = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) }.to_vec();
    // SAFETY: allocated by CryptUnprotectData with LocalAlloc.
    unsafe { LocalFree(output.pbData as _) };
    Some(out)
}

#[cfg(not(windows))]
fn dpapi_unprotect(_blob: &[u8]) -> Option<Vec<u8>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_the_chromium_v10_format() {
        let key = OsCryptKey::from_bytes([7u8; 32]);
        let blob = key.encrypt(b"hello").unwrap();
        assert_eq!(&blob[..3], b"v10");
        assert_eq!(blob.len(), 3 + 12 + 5 + 16);
        assert_eq!(key.decrypt(&blob).unwrap(), b"hello");
        assert!(OsCryptKey::from_bytes([8u8; 32]).decrypt(&blob).is_none());
        assert!(key.decrypt(b"v11whatever-but-long-enough-to-check").is_none());
    }

    #[test]
    fn decrypts_a_blob_built_by_hand() {
        // v10 + nonce + AES-256-GCM(ciphertext || tag), laid out the way Chromium writes it.
        let mut k = [0u8; 32];
        for (i, b) in k.iter_mut().enumerate() {
            *b = i as u8;
        }
        let key = OsCryptKey::from_bytes(k);
        let cipher = Aes256Gcm::new_from_slice(&k).unwrap();
        let ct = cipher.encrypt(Nonce::from_slice(&[0u8; 12]), b"abc".as_ref()).unwrap();
        let mut blob = b"v10".to_vec();
        blob.extend_from_slice(&[0u8; 12]);
        blob.extend_from_slice(&ct);
        assert_eq!(key.decrypt(&blob).unwrap(), b"abc");
    }

    #[test]
    fn missing_local_state_has_no_key() {
        let dir = tempfile::tempdir().unwrap();
        assert!(OsCryptKey::load(dir.path()).is_none());
        std::fs::write(dir.path().join("Local State"), r#"{"os_crypt":{"encrypted_key":"bm9wZQ=="}}"#).unwrap();
        assert!(OsCryptKey::load(dir.path()).is_none());
    }

    /// Reads the real Electron key of this machine, when there is one (no network; DPAPI only).
    #[test]
    #[ignore]
    #[cfg(windows)]
    fn loads_the_electron_key_on_this_machine() {
        let dir = valence_core::platform::paths::data_dir();
        let key = OsCryptKey::load(&dir).expect("Local State with a DPAPI key");
        let blob = key.encrypt(b"x").unwrap();
        assert_eq!(key.decrypt(&blob).unwrap(), b"x");
        // Every encrypted value the Electron build wrote decrypts (values are never printed).
        let text = std::fs::read_to_string(dir.join("secrets.json")).unwrap_or_else(|_| "{}".into());
        let doc: std::collections::BTreeMap<String, String> = serde_json::from_str(&text).unwrap();
        use base64::Engine;
        for (k, v) in doc.iter().filter(|(_, v)| v.starts_with("e:")) {
            let blob = base64::engine::general_purpose::STANDARD.decode(&v[2..]).unwrap();
            assert!(key.decrypt(&blob).is_some(), "{k} does not decrypt");
        }
    }
}
