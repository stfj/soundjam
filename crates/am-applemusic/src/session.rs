//! Persisted session.
//!
//! A session is the developer token plus the account cookie, stored together so a
//! restart does not ask for the cookie again. New saves require OS-backed encryption.
//! Legacy JSON must be encrypted successfully before its credentials can be used.

use std::fmt;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::auth::{self, Credentials};
use crate::error::{AppleError, Result};

/// Persisted credentials and account facts.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    /// Bearer token for every request.
    pub developer_token: String,
    /// Unix seconds at which the developer token expires.
    pub expires_at: Option<u64>,
    /// `media-user-token` cookie.
    pub user_token: String,
    /// Storefront of the account, when known.
    pub storefront: Option<String>,
    /// Store session used for native FairPlay key requests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store: Option<am_auth::store::StoreSession>,
    /// Store session of the **Windows** channel, renewed from the PET: only the
    /// MZFinance requests of `buy.itunes.apple.com` (cloud library and uploads) need it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store_windows: Option<am_auth::store::StoreSession>,
    /// Signed in on the web only, the temporary way in: there are no Store
    /// sessions, songs play as the web player's AAC and the library is read
    /// from the web API.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub web_only: bool,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("developer_token", &"[REDACTED]")
            .field("expires_at", &self.expires_at)
            .field("user_token", &"[REDACTED]")
            .field("storefront", &self.storefront)
            .field("store", &self.store)
            .field("store_windows", &self.store_windows)
            .field("web_only", &self.web_only)
            .finish()
    }
}

impl Session {
    /// Builds a session from a cookie value and a token.
    pub fn new(user_token: impl Into<String>, developer_token: impl Into<String>) -> Self {
        let developer_token = developer_token.into();
        let expires_at = auth::jwt_expiry(&developer_token)
            .and_then(|at| at.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map(|d| d.as_secs());
        Self {
            developer_token,
            expires_at,
            user_token: user_token.into(),
            storefront: None,
            store: None,
            store_windows: None,
            web_only: false,
        }
    }

    pub fn expiry(&self) -> Option<SystemTime> {
        self.expires_at
            .map(|secs| SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
    }

    pub fn needs_refresh(&self, skew: Duration) -> bool {
        match self.expiry() {
            None => true,
            Some(at) => SystemTime::now() + skew >= at,
        }
    }

    /// Credentials for the API client.
    pub fn credentials(&self) -> Credentials {
        let mut creds = Credentials::new(self.developer_token.clone());
        creds.user_token = Some(self.user_token.clone());
        creds.storefront = self.storefront.clone();
        creds.expires_at = self.expiry();
        creds
    }

    /// Copy safe to print.
    pub fn redacted(&self) -> String {
        format!(
            "user_token=[REDACTED] dev_token=[REDACTED] storefront={}",
            self.storefront.as_deref().unwrap_or("-")
        )
    }
}

/// Session file on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionStore {
    path: PathBuf,
}

impl SessionStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Option<Session> {
        let bytes = std::fs::read(&self.path).ok()?;
        self.decode(bytes)
            .inspect_err(|error| tracing::warn!(%error, "the saved session can't be read securely"))
            .ok()
    }

    fn decode(&self, bytes: Vec<u8>) -> Result<Session> {
        let legacy = is_plain(&bytes);
        let clear = Zeroizing::new(if legacy {
            bytes
        } else {
            am_platform::secret::unprotect(bytes)?
        });
        let session = serde_json::from_slice(&clear)?;
        if legacy {
            self.save(&session)?;
        }
        Ok(session)
    }

    /// Migrate old files on startup, surfacing a locked keyring to the caller.
    pub fn seal(&self) -> Result<()> {
        match std::fs::read(&self.path) {
            Ok(bytes) if is_plain(&bytes) => self.decode(bytes).map(|_| ()),
            Ok(_) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    pub fn save(&self, session: &Session) -> Result<()> {
        let dir = self.path.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        let bytes = Zeroizing::new(serde_json::to_vec_pretty(session).map_err(AppleError::from)?);
        let bytes = am_platform::secret::protect(bytes.to_vec())?;
        // A new file with mode 0600 on Unix, even before the first write.
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(&bytes)?;
        tmp.persist(&self.path).map_err(|error| error.error)?;
        Ok(())
    }

    pub fn clear(&self) -> Result<()> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}

/// Whether a session file is the JSON of the versions that didn't encrypt it.
fn is_plain(bytes: &[u8]) -> bool {
    bytes.starts_with(b"{")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> Session {
        am_platform::secret::use_test_keyring();
        Session::new("media-token-value", "a.b.c")
    }

    #[test]
    fn round_trips_through_the_store() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SessionStore::new(dir.path().join("session.json"));
        store.save(&session()).expect("save");
        let saved = std::fs::read(store.path()).unwrap();
        assert!(am_platform::secret::is_protected(&saved));
        assert!(!saved
            .windows(b"media-token-value".len())
            .any(|s| s == b"media-token-value"));
        let loaded = store.load().expect("load");
        assert_eq!(loaded.user_token, "media-token-value");
        store.clear().expect("clear");
        assert!(store.load().is_none());
    }

    #[test]
    fn a_session_in_clear_is_read_and_then_encrypted() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SessionStore::new(dir.path().join("session.json"));
        std::fs::write(store.path(), serde_json::to_vec(&session()).unwrap()).unwrap();
        store.seal().expect("seal");
        let saved = std::fs::read(store.path()).unwrap();
        let secret = b"media-token-value";
        assert!(!saved.windows(secret.len()).any(|part| part == secret));
        assert_eq!(store.load(), Some(session()));
    }

    #[cfg(unix)]
    #[test]
    fn only_the_owner_reads_the_session() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SessionStore::new(dir.path().join("session.json"));
        store.save(&session()).expect("save");
        let mode = std::fs::metadata(store.path())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn clearing_a_missing_file_is_fine() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SessionStore::new(dir.path().join("nope.json"));
        store.clear().expect("clear");
    }

    #[test]
    fn redaction_hides_both_tokens() {
        let text = session().redacted();
        assert!(!text.contains("media-to"), "{text}");
        assert_eq!(text.matches("[REDACTED]").count(), 2);
    }

    #[test]
    fn debug_redacts_tokens() {
        let mut s = Session::new("super-secret-user-token", "super-secret-dev-token");
        s.store = Some(am_auth::store::StoreSession::new(
            "secret-guid",
            "secret-dsid",
            "secret-pw-token",
            "143441-1,29",
        ));
        let dbg = format!("{s:?}");
        assert!(!dbg.contains("super-secret-user-token"));
        assert!(!dbg.contains("super-secret-dev-token"));
        assert!(!dbg.contains("secret-pw-token"));
        assert!(!dbg.contains("secret-guid"));
        assert!(dbg.contains("[REDACTED]"));
    }

    #[test]
    fn missing_expiry_needs_refresh() {
        let mut s = session();
        s.expires_at = None;
        assert!(s.needs_refresh(Duration::from_secs(1)));
    }
}
