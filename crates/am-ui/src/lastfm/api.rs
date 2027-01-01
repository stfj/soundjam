//! Last.fm's desktop authentication and Scrobbling 2.0. Keep the browser
//! token out of messages that log URLs, and all signed requests in POST bodies.

use std::collections::BTreeMap;
use std::time::Duration;

use reqwest::{Client, StatusCode, Url};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::play::{Scrobble, Song};

pub(super) const BATCH: usize = 50;
pub(super) const API: &str = "https://ws.audioscrobbler.com/2.0/";
type Form = BTreeMap<String, String>;

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Keys {
    pub(crate) key: String,
    pub(crate) secret: String,
}

impl Keys {
    /// The process environment does not change while the player is running.
    /// Avoid copying the credentials every time Settings draws a frame.
    pub(crate) fn configured() -> Option<&'static Self> {
        static REGISTRATION: std::sync::OnceLock<Option<Keys>> = std::sync::OnceLock::new();
        REGISTRATION.get_or_init(Self::registration).as_ref()
    }

    fn registration() -> Option<Self> {
        let key = std::env::var("AM_LASTFM_API_KEY").ok();
        let secret = std::env::var("AM_LASTFM_SHARED_SECRET").ok();
        if key.is_none() && secret.is_none() {
            return Self::registered();
        }
        Self::pair(key.as_deref(), secret.as_deref())
    }

    // Only an explicitly registered distributor build supplies these. Never
    // capture the listener's runtime variables in a binary.
    fn registered() -> Option<Self> {
        Self::pair(
            option_env!("AM_LASTFM_APP_KEY"),
            option_env!("AM_LASTFM_APP_SECRET"),
        )
    }

    fn pair(key: Option<&str>, secret: Option<&str>) -> Option<Self> {
        let keys = Self {
            key: key?.trim().into(),
            secret: secret?.trim().into(),
        };
        keys.valid().then_some(keys)
    }

    pub(crate) fn valid(&self) -> bool {
        [&self.key, &self.secret]
            .iter()
            .all(|s| s.len() == 32 && s.bytes().all(|c| c.is_ascii_hexdigit()))
    }

    pub(super) fn approval_url(&self, token: &str) -> String {
        let mut url = Url::parse("https://www.last.fm/api/auth/").unwrap();
        url.query_pairs_mut()
            .append_pair("api_key", &self.key)
            .append_pair("token", token);
        url.into()
    }

    // https://www.last.fm/api/authspec §8. Sort names (including indices)
    // literally, and sign the UTF-8 values before form encoding.
    fn sign(&self, mut params: Form) -> Form {
        params.insert("api_key".into(), self.key.clone());
        let mut digest = md5::Context::new();
        for (name, value) in &params {
            digest.consume(name.as_bytes());
            digest.consume(value.as_bytes());
        }
        digest.consume(self.secret.as_bytes());
        params.insert("api_sig".into(), format!("{:x}", digest.compute()));
        params.insert("format".into(), "json".into());
        params
    }
}

pub(crate) fn link(parts: &[&str]) -> String {
    let mut url = Url::parse("https://www.last.fm/").unwrap();
    url.path_segments_mut().unwrap().extend(parts);
    url.as_str().replace('+', "%2B")
}

pub(super) enum Request {
    Token,
    Session(String),
    NowPlaying(Song),
    Scrobble(Vec<Scrobble>),
    Rate(u64, Song, bool),
}

#[derive(Clone)]
pub enum Reply {
    Token(String),
    Session { name: String, key: String },
    NowPlaying,
    Scrobbled { ignored: usize },
    Rated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Offline(u64),
    Session,
    Keys,
    Pro,
    Approval,
    Expired,
    Rejected,
    Browser,
    Callback,
    TimedOut,
}

fn add_song(form: &mut Form, song: &Song, suffix: &str) {
    let mut add = |name, value| {
        form.insert(format!("{name}{suffix}"), value);
    };
    add("artist", song.artist.clone());
    add("track", song.title.clone());
    if !song.album.is_empty() {
        add("album", song.album.clone());
    }
    if let Some(n) = song.track_number.filter(|&n| n > 0) {
        add("trackNumber", n.to_string());
    }
    if let Some(ms) = song.duration_ms.filter(|&ms| ms >= 1000) {
        add("duration", (ms / 1000).to_string());
    }
}

fn number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

fn text(value: &Value) -> Result<String, Error> {
    value
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(String::from)
        .ok_or(Error::Rejected)
}

impl Request {
    fn params(&self, session: &str) -> Form {
        let mut form = Form::new();
        let method = match self {
            Self::Token => "auth.getToken",
            Self::Session(token) => {
                form.insert("token".into(), token.clone());
                "auth.getSession"
            }
            Self::NowPlaying(song) => {
                form.insert("sk".into(), session.into());
                add_song(&mut form, song, "");
                "track.updateNowPlaying"
            }
            Self::Rate(_, song, love) => {
                form.insert("sk".into(), session.into());
                form.insert("artist".into(), song.artist.clone());
                form.insert("track".into(), song.title.clone());
                if *love {
                    "track.love"
                } else {
                    "track.unlove"
                }
            }
            Self::Scrobble(plays) => {
                form.insert("sk".into(), session.into());
                for (i, play) in plays.iter().enumerate() {
                    add_song(&mut form, &play.song, &format!("[{i}]"));
                    form.insert(format!("timestamp[{i}]"), play.start.to_string());
                    if play.station {
                        form.insert(format!("chosenByUser[{i}]"), "0".into());
                    }
                }
                "track.scrobble"
            }
        };
        form.insert("method".into(), method.into());
        form
    }

    pub(super) async fn send(
        self,
        keys: Keys,
        session: String,
        endpoint: &str,
    ) -> Result<Reply, Error> {
        let client = Client::builder()
            .user_agent(concat!("Soundjam/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| Error::Offline(0))?;
        let response = client
            .post(endpoint)
            .form(&keys.sign(self.params(&session)))
            .send()
            .await
            .map_err(|_| Error::Offline(0))?;
        let status = response.status();
        let wait = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|h| h.to_str().ok())
            .and_then(|s| {
                s.parse().ok().or_else(|| {
                    let time = chrono::DateTime::parse_from_rfc2822(s).ok()?;
                    Some((time.timestamp() - chrono::Utc::now().timestamp()).max(0) as u64)
                })
            })
            .unwrap_or_default();
        // A 200 can carry an error. Conversely a 403 with code 9 tells us
        // which credential to renew. Never display or log the response body.
        let body = response.json::<Value>().await.unwrap_or_default();
        self.parse(status, &body, wait)
    }

    fn parse(&self, status: StatusCode, body: &Value, wait: u64) -> Result<Reply, Error> {
        if status == StatusCode::TOO_MANY_REQUESTS {
            return Err(Error::Offline(wait.max(300)));
        }
        if let Some(code) = number(&body["error"]) {
            return Err(match code {
                4 | 15 if matches!(self, Self::Session(_)) => Error::Expired,
                4 | 9 => Error::Session,
                10 | 13 | 26 => Error::Keys,
                11 | 16 => Error::Offline(wait),
                14 => Error::Approval,
                29 => Error::Offline(wait.max(300)),
                32 | 33 => Error::Pro,
                _ => Error::Rejected,
            });
        }
        // A proxy, captive portal or broken connection may return an HTTP
        // error with no Last.fm error code. It cannot acknowledge a batch.
        if !status.is_success() || body.is_null() {
            return Err(Error::Offline(wait));
        }
        match self {
            Self::Token => Ok(Reply::Token(text(&body["token"])?)),
            Self::Session(_) => Ok(Reply::Session {
                name: text(&body["session"]["name"])?,
                key: text(&body["session"]["key"])?,
            }),
            Self::NowPlaying(_) if body["nowplaying"].is_object() => {
                if number(&body["nowplaying"]["ignoredMessage"]["code"]).unwrap_or(0) != 0 {
                    return Err(Error::Rejected);
                }
                Ok(Reply::NowPlaying)
            }
            Self::NowPlaying(_) => Err(Error::Rejected),
            // The write has no payload. Last.fm returns an empty JSON object
            // or an explicit success status, never a replacement song.
            Self::Rate(..)
                if body.as_object().is_some_and(|map| map.is_empty())
                    || body["lfm"]["status"] == "ok"
                    || body["lfm"]["@attr"]["status"] == "ok" =>
            {
                Ok(Reply::Rated)
            }
            Self::Rate(..) => Err(Error::Rejected),
            Self::Scrobble(plays) => {
                let counts = &body["scrobbles"]["@attr"];
                // An incomplete response is not an acknowledgement. Preserve
                // the original batch and timestamps for a later attempt.
                let accepted = number(&counts["accepted"]).ok_or(Error::Offline(wait))?;
                let ignored = number(&counts["ignored"]).ok_or(Error::Offline(wait))?;
                if accepted.checked_add(ignored) != Some(plays.len() as u64) {
                    return Err(Error::Offline(wait));
                }
                Ok(Reply::Scrobbled {
                    ignored: ignored as usize,
                })
            }
        }
    }
}
