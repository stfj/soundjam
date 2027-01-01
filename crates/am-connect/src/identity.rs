//! The key of this device and the devices it trusts.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::error::{ConnectError, Result};
use crate::protocol::DevicePlatform;

/// Longest name kept, in characters: it has to fit in an mDNS record.
const NAME_LENGTH: usize = 48;

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// The identifier of the device that holds `public_key`.
pub fn device_id_of(public_key: &[u8; 32]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"am-connect-v2-device\0");
    hasher.update(public_key);
    let digest = hasher.finalize();
    digest[..16].iter().map(|b| format!("{b:02x}")).collect()
}

/// A name that is safe to show: one line, not too long, never empty.
pub fn clean_name(name: &str) -> String {
    let name: String = name
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| {
            !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(NAME_LENGTH)
        .collect();
    let name = name.trim();
    if name.is_empty() {
        "Apple Music Rust".into()
    } else {
        name.into()
    }
}

/// The key of this installation.
pub struct DeviceIdentity {
    signing: SigningKey,
    pub public_key: [u8; 32],
}

impl DeviceIdentity {
    pub fn generate() -> Self {
        let mut secret = Zeroizing::new([0u8; 32]);
        rand::thread_rng().fill_bytes(secret.as_mut());
        Self::from_secret(&secret)
    }

    fn from_secret(secret: &[u8; 32]) -> Self {
        let signing = SigningKey::from_bytes(secret);
        let public_key = signing.verifying_key().to_bytes();
        Self {
            signing,
            public_key,
        }
    }

    /// A key that can't be read is an error: replacing it would silently break
    /// every pairing.
    pub fn load_or_create(path: &Path) -> Result<Self> {
        match std::fs::read(path) {
            Ok(bytes) => {
                // Older Unix builds stored the 32-byte signing key directly.
                let legacy = !cfg!(windows)
                    && bytes.len() == 32
                    && !am_platform::secret::is_protected(&bytes);
                let plain = Zeroizing::new(if legacy {
                    bytes
                } else {
                    am_platform::secret::unprotect(bytes)?
                });
                let secret: [u8; 32] = plain
                    .as_slice()
                    .try_into()
                    .map_err(|_| ConnectError::Crypto("invalid device key"))?;
                let secret = Zeroizing::new(secret);
                if legacy {
                    write_private(path, &am_platform::secret::protect(secret.to_vec())?)?;
                }
                Ok(Self::from_secret(&secret))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let identity = Self::generate();
                let secret = identity.signing.to_bytes().to_vec();
                write_private(path, &am_platform::secret::protect(secret)?)?;
                Ok(identity)
            }
            Err(error) => Err(error.into()),
        }
    }

    pub fn device_id(&self) -> String {
        device_id_of(&self.public_key)
    }

    pub fn sign(&self, message: &[u8]) -> [u8; 64] {
        self.signing.sign(message).to_bytes()
    }

    pub fn verify(public_key: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> Result<()> {
        VerifyingKey::from_bytes(public_key)
            .and_then(|key| key.verify_strict(message, &Signature::from_bytes(signature)))
            .map_err(|_| ConnectError::Crypto("invalid signature"))
    }
}

/// A device paired with this one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedPeer {
    pub device_id: String,
    pub name: String,
    pub platform: DevicePlatform,
    pub public_key: [u8; 32],
    pub paired_at_ms: u64,
}

/// The paired devices, kept on disk. There is nothing secret in the list.
pub struct TrustedStore {
    path: PathBuf,
    peers: Vec<TrustedPeer>,
}

impl TrustedStore {
    pub fn load(path: PathBuf) -> Result<Self> {
        let peers = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error.into()),
        };
        Ok(Self { path, peers })
    }

    fn save(&self) -> Result<()> {
        Ok(write_private(
            &self.path,
            &serde_json::to_vec(&self.peers)?,
        )?)
    }

    pub fn get(&self, device_id: &str) -> Option<&TrustedPeer> {
        self.peers.iter().find(|peer| peer.device_id == device_id)
    }

    pub fn list(&self) -> &[TrustedPeer] {
        &self.peers
    }

    pub fn add(&mut self, peer: TrustedPeer) -> Result<()> {
        self.peers.retain(|other| other.device_id != peer.device_id);
        self.peers.push(peer);
        self.peers.sort_by(|a, b| a.name.cmp(&b.name));
        self.save()
    }

    /// Follows a change of name. Whether there was one.
    pub fn rename(&mut self, device_id: &str, name: &str) -> bool {
        let peer = self.peers.iter_mut().find(|p| p.device_id == device_id);
        let Some(peer) = peer.filter(|peer| peer.name != name) else {
            return false;
        };
        peer.name = name.to_string();
        if let Err(error) = self.save() {
            tracing::warn!(%error, "saving the paired devices failed");
        }
        true
    }

    /// Forgets a device, even when the file cannot be written: it stays out
    /// until the next start at least, and the error tells about the rest.
    pub fn remove(&mut self, device_id: &str) -> Result<()> {
        self.peers.retain(|peer| peer.device_id != device_id);
        self.save()
    }
}

/// Writes a file that only this user can read.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(tmp, path)
}

/// The name of the computer, or what it is when it has none.
pub fn default_device_name() -> String {
    let name = gethostname::gethostname().to_string_lossy().into_owned();
    match name.trim() {
        "" | "localhost" => DevicePlatform::current().label().into(),
        name => clean_name(name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_and_its_identifier_survive_a_restart() {
        am_platform::secret::use_test_keyring();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("key");
        #[cfg(unix)]
        std::fs::write(&path, [42; 32]).unwrap();
        let first = DeviceIdentity::load_or_create(&path).unwrap();
        #[cfg(unix)]
        assert_eq!(
            first.device_id(),
            DeviceIdentity::from_secret(&[42; 32]).device_id()
        );
        assert!(am_platform::secret::is_protected(
            &std::fs::read(&path).unwrap()
        ));
        let again = DeviceIdentity::load_or_create(&path).unwrap();
        assert_eq!(first.device_id(), again.device_id());
        assert_eq!(first.device_id().len(), 32);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // A damaged key is reported, not replaced.
        std::fs::write(&path, b"short").unwrap();
        assert!(DeviceIdentity::load_or_create(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"short");
    }

    #[test]
    fn paired_devices_are_kept_renamed_and_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("peers");
        let mut store = TrustedStore::load(path.clone()).unwrap();
        store
            .add(TrustedPeer {
                device_id: "a".into(),
                name: "Kitchen".into(),
                platform: DevicePlatform::Linux,
                public_key: [7; 32],
                paired_at_ms: 1,
            })
            .unwrap();
        assert!(!store.rename("a", "Kitchen"));
        assert!(store.rename("a", "Studio"));
        let mut store = TrustedStore::load(path.clone()).unwrap();
        assert_eq!(store.get("a").unwrap().name, "Studio");
        store.remove("a").unwrap();
        assert!(TrustedStore::load(path).unwrap().list().is_empty());
    }

    #[test]
    fn names_from_the_network_are_one_short_line() {
        assert_eq!(clean_name(" My\nPC\u{202e}\u{7} "), "My PC");
        assert_eq!(clean_name("\n"), "Apple Music Rust");
        assert_eq!(clean_name(&"x".repeat(500)).len(), NAME_LENGTH);
    }
}
