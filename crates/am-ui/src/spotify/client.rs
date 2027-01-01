//! A Spotify session is independent of Apple credentials and the audio engine.
//! Only the client ID and refresh token survive a restart.
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use parking_lot::Mutex;
use reqwest::{Client, Method, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zeroize::{Zeroize, Zeroizing};

use super::{oauth, Result, OFFLINE};

#[cfg(test)]
#[path = "http_tests.rs"]
mod tests;

const STORE_ERROR: &str =
    "Couldn’t save a protected Spotify session. Unlock your keychain and try again.";
const SIGN_IN: &str = "Spotify authorization expired. Sign out and sign in again.";
const LIMITED: &str = "Spotify is limiting requests. Please wait a little before trying again.";
const INVALID: &str = "Spotify returned an unexpected response. Please try again.";

#[derive(Serialize, Deserialize)]
struct Saved {
    id: String,
    refresh: String,
}

impl Drop for Saved {
    fn drop(&mut self) {
        self.refresh.zeroize();
    }
}

impl Saved {
    fn save(&self, path: &Path) -> io::Result<()> {
        let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        fs::create_dir_all(dir)?;
        let data = am_platform::secret::protect(serde_json::to_vec(self)?)?;
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        temp.write_all(&data)?;
        temp.persist(path)?;
        Ok(())
    }
}

struct Credentials {
    saved: Saved,
    access: Zeroizing<String>,
    expiry: Instant,
}

impl Credentials {
    fn apply(&mut self, mut tokens: oauth::Tokens) -> Result<bool> {
        let rotated = tokens.refresh_token.take().filter(|v| !v.is_empty());
        let changed = rotated.is_some();
        if let Some(refresh) = rotated {
            self.saved.refresh.zeroize();
            self.saved.refresh = refresh;
        }
        if self.saved.refresh.is_empty() {
            return Err(SIGN_IN);
        }
        self.access = Zeroizing::new(std::mem::take(&mut tokens.access_token));
        self.expiry = Instant::now()
            + Duration::from_secs(tokens.expires_in.clamp(1, 3600).saturating_sub(30));
        Ok(changed)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Storage {
    Pending,
    Connected,
    Closed,
}

pub struct Session {
    http: Client,
    path: PathBuf,
    // Never hold the file lock over a network call. Sign-out and token rotation
    // must be ordered even when the request finishes after sign-out.
    storage: Mutex<Storage>,
    credentials: tokio::sync::Mutex<Credentials>,
    retry_at: Mutex<Option<Instant>>,
    api: String,
    token: String,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Spotify session [redacted]")
    }
}

impl Session {
    #[cfg(test)]
    pub(super) fn fixture(path: PathBuf) -> Self {
        Self::new(
            path,
            Saved {
                id: "abc".into(),
                refresh: "for-tests-only".into(),
            },
        )
        .unwrap()
    }

    fn new(path: PathBuf, saved: Saved) -> Result<Self> {
        let http = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(18))
            .build()
            .map_err(|_| OFFLINE)?;
        Ok(Self {
            http,
            path,
            storage: Mutex::new(Storage::Pending),
            credentials: tokio::sync::Mutex::new(Credentials {
                saved,
                access: Zeroizing::default(),
                expiry: Instant::now(),
            }),
            retry_at: Mutex::new(None),
            api: "https://api.spotify.com/v1".into(),
            token: "https://accounts.spotify.com/api/token".into(),
        })
    }

    pub(super) async fn login(id: String, path: PathBuf) -> Result<Arc<Self>> {
        let mut session = Self::new(
            path,
            Saved {
                id,
                refresh: String::new(),
            },
        )?;
        let credentials = session.credentials.get_mut();
        let tokens = oauth::authorize(&session.http, &credentials.saved.id, &session.token).await?;
        credentials.apply(tokens)?;
        // Development mode can authorize in the browser but deny API access.
        // Verify access before saving or offering to switch accounts.
        session.get("/me/tracks", &[("limit", "1")]).await?;
        Ok(Arc::new(session))
    }

    pub(super) fn restore(path: &Path) -> Result<Arc<Self>> {
        const MESSAGE: &str = "Couldn’t open the saved Spotify session. Unlock your keychain and restart or sign in again.";
        let sealed = fs::read(path).map_err(|_| MESSAGE)?;
        let data = Zeroizing::new(am_platform::secret::unprotect(sealed).map_err(|_| MESSAGE)?);
        let saved = serde_json::from_slice(&data).map_err(|_| MESSAGE)?;
        let mut session = Self::new(path.to_owned(), saved)?;
        *session.storage.get_mut() = Storage::Connected;
        Ok(Arc::new(session))
    }

    pub(super) fn save(&self) -> Result<()> {
        let credentials = self.credentials.try_lock().map_err(|_| STORE_ERROR)?;
        self.persist(&credentials.saved, true)
    }

    fn persist(&self, saved: &Saved, activate: bool) -> Result<()> {
        let mut storage = self.storage.lock();
        match *storage {
            Storage::Pending if !activate => return Ok(()),
            Storage::Closed => return Err(SIGN_IN),
            _ => {}
        }
        saved.save(&self.path).map_err(|_| STORE_ERROR)?;
        *storage = Storage::Connected;
        Ok(())
    }

    pub(super) fn close(&self) -> Result<()> {
        let mut storage = self.storage.lock();
        if *storage == Storage::Connected {
            remove(&self.path)?;
        }
        *storage = Storage::Closed;
        Ok(())
    }

    async fn access(&self, rejected: Option<&str>) -> Result<Zeroizing<String>> {
        let mut c = self.credentials.lock().await;
        if *self.storage.lock() == Storage::Closed {
            return Err(SIGN_IN);
        }
        // Concurrent 401s refresh at most once.
        if c.expiry <= Instant::now() || rejected == Some(c.access.as_str()) {
            let tokens =
                oauth::refresh(&self.http, &self.token, &c.saved.id, &c.saved.refresh).await?;
            if c.apply(tokens)? {
                self.persist(&c.saved, false)?;
            }
        }
        if *self.storage.lock() == Storage::Closed {
            return Err(SIGN_IN);
        }
        Ok(c.access.clone())
    }

    pub(super) async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Value> {
        self.request(Method::GET, path, query, None).await
    }

    pub(super) async fn request(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<Value>,
    ) -> Result<Value> {
        if self.retry_at.lock().is_some_and(|t| t > Instant::now()) {
            return Err(LIMITED);
        }
        let mut token = self.access(None).await?;
        for attempt in 0..=1 {
            let mut request = self
                .http
                .request(method.clone(), format!("{}{path}", self.api))
                .query(query)
                .bearer_auth(token.as_str());
            if let Some(body) = &body {
                request = request.json(body);
            }
            let response = request.send().await.map_err(|_| OFFLINE)?;
            match response.status() {
                StatusCode::UNAUTHORIZED if attempt == 0 => {
                    token = self.access(Some(&token)).await?;
                }
                StatusCode::UNAUTHORIZED => return Err(SIGN_IN),
                StatusCode::TOO_MANY_REQUESTS => {
                    let delay = response.headers().get("Retry-After").and_then(|v| v.to_str().ok())
                        .and_then(|v| v.parse::<u32>().ok()).unwrap_or(60);
                    *self.retry_at.lock() = Some(Instant::now() + Duration::from_secs(delay.into()));
                    return Err(LIMITED);
                }
                StatusCode::FORBIDDEN | StatusCode::NOT_FOUND if path.starts_with("/playlists/") =>
                    return Err("Spotify limits playlist details to playlists you own or collaborate on. Open this playlist in Spotify instead."),
                StatusCode::FORBIDDEN if path.starts_with("/me/player") =>
                    return Err("Spotify Connect controls require Premium and a device that supports remote playback."),
                StatusCode::NOT_FOUND if path.starts_with("/me/player") =>
                    return Err("Open Spotify and start a song on a device, then try again."),
                StatusCode::FORBIDDEN => return Err("Spotify denied access. Check that the app owner has added you under Users and Access in the Spotify dashboard."),
                StatusCode::NO_CONTENT => return Ok(Value::Null),
                status if status.is_success() && method != Method::GET => return Ok(Value::Null),
                status if status.is_success() => return response.json().await.map_err(|_| INVALID),
                status if status.is_server_error() => return Err(OFFLINE),
                _ => return Err("Spotify couldn’t complete that request. Try again or open the item in Spotify."),
            }
        }
        Err(SIGN_IN)
    }
}

pub(super) fn remove(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(
            "Couldn’t delete the saved Spotify session. Check folder permissions and try again.",
        ),
    }
}
