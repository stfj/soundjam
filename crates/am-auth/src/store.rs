//! The authenticated store session (dsid + password token + cookies).
//!
//! This is what the store and FairPlay key endpoints need. The media-user-token
//! stored by the catalog session is a different credential and is not enough here.

use std::fmt;

use serde::{Deserialize, Serialize};

/// An authenticated Apple store session.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreSession {
    /// Store GUID used at login and for FPS requests.
    pub guid: String,
    /// `dsPersonId`.
    pub dsid: String,
    /// Store password token (`X-Token`).
    pub password_token: String,
    /// Storefront header (`143450-2,31`).
    pub storefront: String,
    /// Cookie header for the play/audio host, when known.
    #[serde(default)]
    pub cookie: Option<String>,
    /// True when this session was minted by the Windows fast Store login. Store
    /// and FPS requests for such a session use the Windows user agent and the
    /// Windows ADI headers.
    #[serde(default)]
    pub windows: bool,
    /// GrandSlam PET (password-equivalent token) received at sign-in: it makes fresh
    /// Store sessions without signing in with the password again.
    #[serde(default)]
    pub pet: Option<String>,
    /// Apple ID of the last sign-in, needed by the fast login of a refresh.
    #[serde(default)]
    pub apple_id: Option<String>,
}

impl fmt::Debug for StoreSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoreSession")
            .field("guid", &"[REDACTED]")
            .field("dsid", &"[REDACTED]")
            .field("password_token", &"[REDACTED]")
            .field("storefront", &self.storefront)
            .field("cookie", &self.cookie.as_ref().map(|_| "[REDACTED]"))
            .field("windows", &self.windows)
            .field("pet", &self.pet.as_ref().map(|_| "[REDACTED]"))
            .field("apple_id", &self.apple_id.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
}

impl StoreSession {
    pub fn new(
        guid: impl Into<String>,
        dsid: impl Into<String>,
        password_token: impl Into<String>,
        storefront: impl Into<String>,
    ) -> Self {
        Self {
            guid: guid.into(),
            dsid: dsid.into(),
            password_token: password_token.into(),
            storefront: storefront.into(),
            cookie: None,
            windows: false,
            pet: None,
            apple_id: None,
        }
    }

    pub fn with_cookie(mut self, cookie: impl Into<String>) -> Self {
        let cookie = cookie.into();
        self.cookie = (!cookie.is_empty()).then_some(cookie);
        self
    }

    pub fn with_windows(mut self, windows: bool) -> Self {
        self.windows = windows;
        self
    }

    /// Keeps the GrandSlam PET to renew the session later.
    pub fn with_pet(mut self, pet: impl Into<String>) -> Self {
        let pet = pet.into();
        self.pet = (!pet.is_empty()).then_some(pet);
        self
    }

    /// Keeps the Apple ID used to sign in.
    pub fn with_apple_id(mut self, apple_id: impl Into<String>) -> Self {
        let apple_id = apple_id.into();
        self.apple_id = (!apple_id.is_empty()).then_some(apple_id);
        self
    }

    /// Safe to print.
    pub fn redacted(&self) -> String {
        format!(
            "guid=[REDACTED] dsid=[REDACTED] storefront={} token=[REDACTED]",
            self.storefront
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_through_json() {
        let session = StoreSession::new("guid", "123", "abcdef-s3cr3t-value", "143450-2,31")
            .with_cookie("X-Dsid=123; X-Token=abcdef-s3cr3t-value");
        let text = serde_json::to_string(&session).unwrap();
        let back: StoreSession = serde_json::from_str(&text).unwrap();
        assert_eq!(session, back);
        assert!(back.redacted().contains("143450-2,31"));
        assert!(!back.redacted().contains("abcdef"));
    }

    #[test]
    fn debug_redacts_secrets() {
        let session = StoreSession::new(
            "secret-guid-123",
            "secret-dsid-456",
            "secret-pw-789",
            "143441-1,29",
        )
        .with_cookie("secret-cookie")
        .with_pet("secret-pet")
        .with_apple_id("user@example.com");
        let dbg = format!("{session:?}");
        for secret in [
            "secret-guid-123",
            "secret-dsid-456",
            "secret-pw-789",
            "secret-cookie",
            "secret-pet",
            "user@example.com",
        ] {
            assert!(!dbg.contains(secret), "leaked {secret} in {dbg}");
        }
        assert!(dbg.contains("[REDACTED]"));
        assert!(dbg.contains("143441-1,29"));
    }
}
