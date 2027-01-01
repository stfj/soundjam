//! Encryption of persisted secrets for the current OS user.
//!
//! - Windows: DPAPI (`CryptProtectData` / `CryptUnprotectData`), with zeroized plaintext buffers.
//! - Linux & macOS: AES-256-CBC + HMAC-SHA256 using a random 32-byte key stored in the OS
//!   keyring (Secret Service on Linux, Keychain on macOS), including debug builds.
//!
//! Saving fails if the keyring is missing or locked. Never substitute plaintext.

use std::io;

#[cfg(windows)]
mod platform {
    use std::io;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };
    use zeroize::{Zeroize, Zeroizing};

    pub fn protect(bytes: Vec<u8>) -> io::Result<Vec<u8>> {
        dpapi(bytes, true)
    }

    pub fn unprotect(bytes: Vec<u8>) -> io::Result<Vec<u8>> {
        dpapi(bytes, false)
    }

    pub fn is_protected(bytes: &[u8]) -> bool {
        !bytes.starts_with(b"{")
    }

    /// DPAPI under the current Windows user, with no machine-wide fallback.
    fn dpapi(bytes: Vec<u8>, encrypt: bool) -> io::Result<Vec<u8>> {
        let mut bytes = Zeroizing::new(bytes);
        let input = CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(bytes.len()).map_err(io::Error::other)?,
            pbData: bytes.as_mut_ptr(),
        };
        let mut out = CRYPT_INTEGER_BLOB::default();
        let flags = CRYPTPROTECT_UI_FORBIDDEN;
        // SAFETY: input borrows bytes for this synchronous call. On success
        // DPAPI allocates out, which we copy before returning it with LocalFree.
        unsafe {
            let ok = if encrypt {
                CryptProtectData(&input, null(), null(), null(), null(), flags, &mut out)
            } else {
                CryptUnprotectData(&input, null_mut(), null(), null(), null(), flags, &mut out)
            };
            if ok == 0 || out.pbData.is_null() {
                return Err(io::Error::last_os_error());
            }
            let out_slice = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
            let result = out_slice.to_vec();
            if !encrypt {
                out_slice.zeroize();
            }
            LocalFree(out.pbData.cast());
            Ok(result)
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod platform {
    use std::io;
    use std::time::Duration;

    use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit};
    use base64::Engine as _;
    use hmac::{Hmac, Mac};
    use parking_lot::Mutex;
    use rand::RngCore as _;
    use sha2::Sha256;
    use zeroize::{Zeroize, Zeroizing};

    const MAGIC: &[u8; 4] = b"AMR1";
    const SERVICE: &str = "dev.apple-music-rust.AppleMusicRust";
    const ACCOUNT: &str = "storage-key";
    const IV_LEN: usize = 16;
    const TAG_LEN: usize = 32;

    /// How long the keyring may take, with the time to type its password. The
    /// app has no window yet, and some systems never answer.
    const PATIENCE: Duration = Duration::from_secs(60);

    type Key = Zeroizing<[u8; 32]>;

    /// The answer of the keyring, asked once while the app is open: a refusal
    /// would otherwise bring its question up again at every save.
    enum Keyring {
        Unasked,
        Open(Key),
        Closed(String),
    }

    static KEYRING: Mutex<Keyring> = Mutex::new(Keyring::Unasked);

    pub fn is_protected(bytes: &[u8]) -> bool {
        bytes.starts_with(MAGIC)
    }

    pub fn protect(bytes: Vec<u8>) -> io::Result<Vec<u8>> {
        protect_with_keyring(bytes, || storage_key(true))
    }

    pub(super) fn protect_with_keyring(
        bytes: Vec<u8>,
        get_key: impl FnOnce() -> io::Result<Key>,
    ) -> io::Result<Vec<u8>> {
        let bytes = Zeroizing::new(bytes);
        let key = get_key().map_err(|error| {
            io::Error::other(format!("Cannot save credentials securely. Unlock the system keyring and restart the app ({error})."))
        })?;
        Ok(seal_with_key(&key, &bytes))
    }

    pub fn unprotect(bytes: Vec<u8>) -> io::Result<Vec<u8>> {
        if !is_protected(&bytes) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unencrypted secret",
            ));
        }
        let key = storage_key(false)?;
        open_with_key(&key, &bytes)
    }

    fn derive_subkeys(master: &[u8; 32]) -> (Zeroizing<[u8; 32]>, Zeroizing<[u8; 32]>) {
        let derive = |label: &[u8]| -> Zeroizing<[u8; 32]> {
            let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(master).expect("hmac key");
            mac.update(label);
            let out: [u8; 32] = mac.finalize().into_bytes().into();
            Zeroizing::new(out)
        };
        (derive(b"amr-enc-v1"), derive(b"amr-mac-v1"))
    }

    pub(super) fn seal_with_key(master: &[u8; 32], plaintext: &[u8]) -> Vec<u8> {
        let (enc_key, mac_key) = derive_subkeys(master);
        let mut iv = [0u8; IV_LEN];
        rand::thread_rng().fill_bytes(&mut iv);

        let pad = 16 - (plaintext.len() % 16);
        let mut padded = Zeroizing::new(Vec::with_capacity(plaintext.len() + pad));
        padded.extend_from_slice(plaintext);
        padded.resize(plaintext.len() + pad, pad as u8);

        let cipher = aes::Aes256::new_from_slice(&*enc_key).expect("aes-256 key");
        let mut out = Vec::with_capacity(MAGIC.len() + IV_LEN + padded.len() + TAG_LEN);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&iv);

        let mut prev = iv;
        for chunk in padded.chunks_exact(16) {
            let mut block = [0u8; 16];
            for i in 0..16 {
                block[i] = chunk[i] ^ prev[i];
            }
            cipher.encrypt_block((&mut block).into());
            out.extend_from_slice(&block);
            prev = block;
        }

        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&*mac_key).expect("hmac key");
        mac.update(&out);
        out.extend_from_slice(&mac.finalize().into_bytes());
        out
    }

    pub(super) fn open_with_key(master: &[u8; 32], envelope: &[u8]) -> io::Result<Vec<u8>> {
        let min_len = MAGIC.len() + IV_LEN + 16 + TAG_LEN;
        if envelope.len() < min_len || !envelope.starts_with(MAGIC) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid encrypted secret envelope",
            ));
        }
        let (body, tag) = envelope.split_at(envelope.len() - TAG_LEN);
        let (enc_key, mac_key) = derive_subkeys(master);
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&*mac_key).expect("hmac key");
        mac.update(body);
        mac.verify_slice(tag).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "encrypted secret failed authentication",
            )
        })?;

        let iv = &body[MAGIC.len()..MAGIC.len() + IV_LEN];
        let ciphertext = &body[MAGIC.len() + IV_LEN..];
        if ciphertext.is_empty() || !ciphertext.len().is_multiple_of(16) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid encrypted secret ciphertext length",
            ));
        }

        let cipher = aes::Aes256::new_from_slice(&*enc_key).expect("aes-256 key");
        let mut out = Zeroizing::new(Vec::with_capacity(ciphertext.len()));
        let mut prev = [0u8; 16];
        prev.copy_from_slice(iv);
        for chunk in ciphertext.chunks_exact(16) {
            let mut block = [0u8; 16];
            block.copy_from_slice(chunk);
            cipher.decrypt_block((&mut block).into());
            for i in 0..16 {
                out.push(block[i] ^ prev[i]);
            }
            block.zeroize();
            prev.copy_from_slice(chunk);
        }

        let pad = *out.last().unwrap_or(&0) as usize;
        if pad == 0 || pad > 16 || out.len() < pad {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid encrypted secret padding",
            ));
        }
        if out[out.len() - pad..].iter().any(|&b| b as usize != pad) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid encrypted secret padding",
            ));
        }
        let new_len = out.len() - pad;
        out.truncate(new_len);
        Ok(std::mem::take(&mut *out))
    }

    fn decode_key(encoded: &str) -> io::Result<Zeroizing<[u8; 32]>> {
        let raw = Zeroizing::new(
            base64::engine::general_purpose::STANDARD
                .decode(encoded.trim())
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?,
        );
        if raw.len() != 32 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "keyring key has unexpected length",
            ));
        }
        let mut key = Zeroizing::new([0u8; 32]);
        key.copy_from_slice(&raw);
        Ok(key)
    }

    /// The key of the saved files, made when there is none and `create` is set.
    fn storage_key(create: bool) -> io::Result<Key> {
        let mut keyring = KEYRING.lock();
        match &*keyring {
            Keyring::Open(key) => return Ok(key.clone()),
            Keyring::Closed(why) => return Err(io::Error::other(why.clone())),
            Keyring::Unasked => {}
        }
        match within(PATIENCE, move || ask(create)) {
            Ok(Some(key)) => {
                *keyring = Keyring::Open(key.clone());
                Ok(key)
            }
            // A new key can still be made for the next save.
            Ok(None) => Err(io::Error::new(
                io::ErrorKind::NotFound,
                "the key of the saved files is no longer in the keyring",
            )),
            Err(error) => {
                *keyring = Keyring::Closed(error.to_string());
                Err(error)
            }
        }
    }

    /// Runs `ask` on a thread of its own and gives up on it after `limit`.
    pub(super) fn within<T: Send + 'static>(
        limit: Duration,
        ask: impl FnOnce() -> io::Result<T> + Send + 'static,
    ) -> io::Result<T> {
        let (sender, answer) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("keyring".into())
            .spawn(move || {
                let _ = sender.send(ask());
            })?;
        answer
            .recv_timeout(limit)
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "the keyring doesn't answer"))?
    }

    fn ask(create: bool) -> io::Result<Option<Key>> {
        let entry = keyring::Entry::new(SERVICE, ACCOUNT).map_err(io::Error::other)?;
        let saved = || match entry.get_password() {
            Ok(secret) => decode_key(&Zeroizing::new(secret)).map(Some),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(io::Error::other(error)),
        };
        if let Some(key) = saved()? {
            return Ok(Some(key));
        }
        if !create {
            return Ok(None);
        }
        let mut key = Zeroizing::new([0u8; 32]);
        rand::thread_rng().fill_bytes(&mut *key);
        let encoded = Zeroizing::new(base64::engine::general_purpose::STANDARD.encode(*key));
        entry.set_password(&encoded).map_err(io::Error::other)?;
        // Nothing is encrypted with a key that can't be read back. Another copy
        // of the app may also have saved its own in the meantime.
        saved()?
            .map(Some)
            .ok_or_else(|| io::Error::other("the keyring didn't keep the key"))
    }
}

#[cfg(target_os = "android")]
mod platform {
    use std::io;

    use jni::objects::{JByteArray, JObject, JValue};
    use jni::JavaVM;

    const MAGIC: &[u8; 4] = b"AMR2";

    pub fn is_protected(bytes: &[u8]) -> bool {
        bytes.starts_with(MAGIC)
    }

    pub fn protect(bytes: Vec<u8>) -> io::Result<Vec<u8>> {
        let (vm_ptr, act_ptr) = crate::android_activity()
            .ok_or_else(|| io::Error::other("Android MainActivity is not attached"))?;
        let vm = unsafe { JavaVM::from_raw(vm_ptr.cast()) }.map_err(io::Error::other)?;
        let mut env = vm.attach_current_thread().map_err(io::Error::other)?;
        let activity = unsafe { JObject::from_raw(act_ptr.cast()) };
        let input = env
            .byte_array_from_slice(&bytes)
            .map_err(io::Error::other)?;
        let out = env
            .call_method(
                &activity,
                "protectSecret",
                "([B)[B",
                &[JValue::Object(&input)],
            )
            .map_err(|e| {
                let _ = env.exception_clear();
                io::Error::other(e)
            })?
            .l()
            .map_err(io::Error::other)?;
        if out.is_null() {
            return Err(io::Error::other("AndroidKeyStore encryption failed"));
        }
        let arr = JByteArray::from(out);
        env.convert_byte_array(&arr).map_err(io::Error::other)
    }

    pub fn unprotect(bytes: Vec<u8>) -> io::Result<Vec<u8>> {
        if !is_protected(&bytes) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unencrypted secret",
            ));
        }
        let (vm_ptr, act_ptr) = crate::android_activity()
            .ok_or_else(|| io::Error::other("Android MainActivity is not attached"))?;
        let vm = unsafe { JavaVM::from_raw(vm_ptr.cast()) }.map_err(io::Error::other)?;
        let mut env = vm.attach_current_thread().map_err(io::Error::other)?;
        let activity = unsafe { JObject::from_raw(act_ptr.cast()) };
        let input = env
            .byte_array_from_slice(&bytes)
            .map_err(io::Error::other)?;
        let out = env
            .call_method(
                &activity,
                "unprotectSecret",
                "([B)[B",
                &[JValue::Object(&input)],
            )
            .map_err(|e| {
                let _ = env.exception_clear();
                io::Error::other(e)
            })?
            .l()
            .map_err(io::Error::other)?;
        if out.is_null() {
            return Err(io::Error::other("AndroidKeyStore decryption failed"));
        }
        let arr = JByteArray::from(out);
        env.convert_byte_array(&arr).map_err(io::Error::other)
    }
}

#[cfg(not(any(
    windows,
    target_os = "linux",
    target_os = "macos",
    target_os = "android"
)))]
mod platform {
    use std::io;

    pub fn protect(_bytes: Vec<u8>) -> io::Result<Vec<u8>> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "secure credential storage is unavailable",
        ))
    }

    pub fn unprotect(_bytes: Vec<u8>) -> io::Result<Vec<u8>> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "secure credential storage is unavailable",
        ))
    }

    pub fn is_protected(_bytes: &[u8]) -> bool {
        false
    }
}

/// Test binaries must explicitly opt in before saving fixtures. A normal debug
/// build (even with all features enabled) always uses the system backend.
#[cfg(feature = "test-support")]
pub fn use_test_keyring() {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        static INIT: std::sync::Once = std::sync::Once::new();
        INIT.call_once(|| {
            keyring::set_default_credential_builder(keyring::mock::default_credential_builder())
        });
    }
}

/// Encrypts secrets for the current OS user or fails without writing anything.
pub fn protect(bytes: Vec<u8>) -> io::Result<Vec<u8>> {
    platform::protect(bytes)
}

/// Decrypts `bytes` produced by [`protect`].
pub fn unprotect(bytes: Vec<u8>) -> io::Result<Vec<u8>> {
    platform::unprotect(bytes)
}

/// Whether `bytes` is in an encrypted envelope rather than plain JSON.
pub fn is_protected(bytes: &[u8]) -> bool {
    platform::is_protected(bytes)
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::platform::{open_with_key, protect_with_keyring, seal_with_key, within};
    use super::*;

    #[test]
    fn keyring_envelope_round_trips_and_rejects_tampering() {
        let key = [0x42u8; 32];
        let plaintext = br#"{"user_token":"secret"}"#;
        let mut sealed = seal_with_key(&key, plaintext);
        assert!(is_protected(&sealed));
        assert!(!sealed.windows(6).any(|w| w == b"secret"));

        let opened = open_with_key(&key, &sealed).expect("open");
        assert_eq!(opened, plaintext);

        // Wrong key fails authentication.
        let wrong_key = [0x24u8; 32];
        assert!(open_with_key(&wrong_key, &sealed).is_err());

        // Tampered ciphertext/tag fails authentication.
        let last = sealed.len() - 1;
        sealed[last] ^= 0x01;
        assert!(open_with_key(&key, &sealed).is_err());

        // Truncated envelope fails.
        assert!(open_with_key(&key, &sealed[..10]).is_err());
    }

    #[test]
    fn unprotect_rejects_unencrypted_data() {
        let plain = br#"{"user_token":"abc"}"#.to_vec();
        assert!(!is_protected(&plain));
        assert!(unprotect(plain).is_err());
    }

    #[test]
    fn a_keyring_that_never_answers_is_not_waited_for() {
        use std::time::Duration;

        let slow = within(Duration::from_millis(50), || {
            std::thread::sleep(Duration::from_secs(5));
            Ok(())
        });
        assert_eq!(slow.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert_eq!(within(Duration::from_secs(5), || Ok(7)).unwrap(), 7);
    }

    #[test]
    fn unavailable_keyring_fails_instead_of_returning_plaintext() {
        let result = protect_with_keyring(b"secret".to_vec(), || Err(io::Error::other("locked")));
        assert!(result.unwrap_err().to_string().contains("locked"));
    }

    #[test]
    #[ignore = "writes a key in the keyring of the system"]
    fn the_keyring_gives_the_same_key_back() {
        let plain = b"{\"user_token\":\"abc\"}".to_vec();
        let path = std::env::temp_dir().join("am-keyring-check");
        if let Ok(earlier) = std::fs::read(&path) {
            assert_eq!(unprotect(earlier).unwrap(), plain);
        }
        let sealed = protect(plain.clone()).expect("keyring");
        assert!(is_protected(&sealed));
        assert_eq!(unprotect(sealed.clone()).unwrap(), plain);
        std::fs::write(path, sealed).unwrap();
    }
}
