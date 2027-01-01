//! Content-key acquisition for FairPlay Streaming.
//!
//! A key source turns `(adamId, skd://…)` into the AES content key and IV returned by
//! Apple's FPS endpoint. There is one implementation: [`FpsKeySource`], which builds
//! the SPC, signs the store request with SAP and unwraps the CKC.

use std::path::PathBuf;

use reqwest::Client;

use crate::error::{AppleError, Result};
use crate::session::SessionStore;

pub use am_auth::fps::ContentKey;

/// Provides FairPlay content keys.
#[async_trait::async_trait]
pub trait KeySource: Send + Sync {
    async fn key(&self, adam_id: &str, uri: &str) -> Result<ContentKey>;
    /// Short description for the diagnostics panel.
    fn describe(&self) -> String;
}

/// Native FairPlay Streaming key source.
///
/// The store session lives in `session.json`; reading it on each request means a new
/// sign-in takes effect without rebuilding the services. The certificate bundle is
/// cached next to the session.
pub struct FpsKeySource {
    http: Client,
    session: SessionStore,
    cert_path: PathBuf,
    cert: tokio::sync::OnceCell<Vec<u8>>,
}

impl FpsKeySource {
    pub fn new(http: Client, session: SessionStore, cert_path: PathBuf) -> Self {
        Self {
            http,
            session,
            cert_path,
            cert: tokio::sync::OnceCell::new(),
        }
    }

    async fn certificate(&self) -> Result<Vec<u8>> {
        let cached = self
            .cert
            .get_or_try_init(|| async {
                if let Ok(bytes) = tokio::fs::read(&self.cert_path).await {
                    if !bytes.is_empty() {
                        return Ok::<Vec<u8>, AppleError>(bytes);
                    }
                }
                let bytes = am_auth::fps::fetch_certificate(&self.http)
                    .await
                    .map_err(|error| AppleError::KeySource(error.to_string()))?;
                if let Some(parent) = self.cert_path.parent() {
                    let _ = tokio::fs::create_dir_all(parent).await;
                }
                let _ = tokio::fs::write(&self.cert_path, &bytes).await;
                Ok(bytes)
            })
            .await?;
        Ok(cached.clone())
    }
}

#[async_trait::async_trait]
impl KeySource for FpsKeySource {
    async fn key(&self, adam_id: &str, uri: &str) -> Result<ContentKey> {
        let session = self
            .session
            .load()
            .ok_or_else(|| AppleError::KeySource("no saved session: sign in".into()))?;
        // Refused like the store refuses a key, so that playback and downloads
        // take the web player's copy.
        if session.web_only {
            return Err(AppleError::KeyRefused("web access only".into()));
        }
        let store = session.store.as_ref().ok_or_else(|| {
            AppleError::KeySource("no Store session: sign in with email and password".into())
        })?;
        let data_dir =
            self.session.path().parent().ok_or_else(|| {
                AppleError::KeySource("unknown data folder of the session".into())
            })?;
        let store_device =
            am_auth::provision::read_device_state(&data_dir.join("store_device.json"))
                .map_err(|error| AppleError::KeySource(format!("invalid Store state: {error}")))?;
        let windows_device =
            am_auth::provision::read_device_state(&data_dir.join("auth_device.json")).ok();
        let cert = self.certificate().await?;
        am_auth::fps::fetch_content_key(
            &self.http,
            &store_device,
            windows_device.as_ref(),
            store,
            &cert,
            adam_id,
            uri,
        )
        .await
        .map_err(|error| match error {
            am_auth::AuthError::KeyRefused(message) => AppleError::KeyRefused(message),
            am_auth::AuthError::Throttled {
                status,
                retry_after,
            } => AppleError::Busy {
                reason: format!("HTTP {status}"),
                retry_after,
            },
            other => AppleError::KeySource(other.to_string()),
        })
    }

    fn describe(&self) -> String {
        "native FairPlay (SPC/CKC)".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn web_access_sends_playback_to_the_web_player() {
        let dir = tempfile::tempdir().expect("folder");
        let store = SessionStore::new(dir.path().join("session.json"));
        let mut session = crate::session::Session::new("user", "developer");
        session.web_only = true;
        am_platform::secret::use_test_keyring();
        store.save(&session).expect("saved");
        let source = FpsKeySource::new(Client::new(), store, dir.path().join("cert.der"));
        let answer = source.key("1", "skd://song").await;
        assert!(matches!(answer, Err(AppleError::KeyRefused(_))));
    }

    #[tokio::test]
    async fn a_cached_certificate_is_read_back() {
        let dir = tempfile::tempdir().expect("folder");
        let cert_path = dir.path().join("cert.der");
        tokio::fs::write(&cert_path, b"certificate")
            .await
            .expect("written");
        let source = FpsKeySource::new(
            Client::new(),
            SessionStore::new(dir.path().join("session.json")),
            cert_path,
        );
        assert_eq!(source.certificate().await.expect("cert"), b"certificate");
    }

    #[test]
    fn key_source_describes_itself() {
        let source = FpsKeySource::new(
            Client::new(),
            SessionStore::new(PathBuf::from("missing.json")),
            PathBuf::from("cert.der"),
        );
        assert!(source.describe().contains("FairPlay"));
    }
}
