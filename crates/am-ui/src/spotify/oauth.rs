//! Desktop authorization code flow. The browser gets the challenge only.
//! Bind before opening it, accept one matching callback and drop the listener.
use std::time::Duration;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use rand::{rngs::OsRng, RngCore};
use reqwest::{Client, Url};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};
use zeroize::Zeroize;

use super::Result;

const PORT: u16 = 43821;
pub(crate) const REDIRECT: &str = "http://127.0.0.1:43821/callback";
const SCOPES: &str = "user-library-read playlist-read-private playlist-read-collaborative user-read-playback-state user-modify-playback-state";
const CANCELLED: &str = "Spotify sign-in was declined. You can try again.";
const FAILED: &str =
    "Spotify couldn’t authorize Soundjam. Check the Client ID and redirect URI and try again.";

#[derive(Deserialize)]
pub(super) struct Tokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_in: u64,
}

impl Drop for Tokens {
    fn drop(&mut self) {
        self.access_token.zeroize();
        self.refresh_token.zeroize();
    }
}

fn random() -> String {
    let mut bytes = [0; 32];
    OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

fn authorization_url(id: &str, redirect: &str, state: &str, verifier: &str) -> Url {
    let mut url = Url::parse("https://accounts.spotify.com/authorize").unwrap();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier));
    url.query_pairs_mut().extend_pairs([
        ("response_type", "code"),
        ("client_id", id),
        ("scope", SCOPES),
        ("redirect_uri", redirect),
        ("state", state),
        ("code_challenge_method", "S256"),
        ("code_challenge", &challenge),
    ]);
    url
}

pub(super) async fn authorize(http: &Client, id: &str, endpoint: &str) -> Result<Tokens> {
    authorize_in(http, id, endpoint, |url| {
        am_platform::open_url(url.as_str())
            .map_err(|_| "Couldn’t open your browser. Check your default browser and try again.")
    })
    .await
}

pub(super) async fn authorize_in(
    http: &Client,
    id: &str,
    endpoint: &str,
    open: impl FnOnce(Url) -> Result<()>,
) -> Result<Tokens> {
    let listener = match TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, PORT)).await {
        Ok(listener) => listener,
        Err(_) => TcpListener::bind("127.0.0.1:0").await.map_err(|_| FAILED)?,
    };
    let host = listener.local_addr().map_err(|_| FAILED)?.to_string();
    let redirect = format!("http://{host}/callback");
    let verifier = random();
    let state = random();
    let url = authorization_url(id, &redirect, &state, &verifier);
    open(url)?;
    let code = timeout(Duration::from_secs(180), receive(listener, &host, &state))
        .await
        .map_err(|_| "Spotify sign-in timed out. Try again.")??;
    exchange(
        http,
        endpoint,
        &[
            ("grant_type", "authorization_code"),
            ("client_id", id),
            ("code", &code),
            ("redirect_uri", &redirect),
            ("code_verifier", &verifier),
        ],
    )
    .await
}

pub(super) async fn refresh(
    http: &Client,
    endpoint: &str,
    id: &str,
    refresh: &str,
) -> Result<Tokens> {
    exchange(
        http,
        endpoint,
        &[
            ("grant_type", "refresh_token"),
            ("client_id", id),
            ("refresh_token", refresh),
        ],
    )
    .await
}

async fn exchange(http: &Client, endpoint: &str, form: &[(&str, &str)]) -> Result<Tokens> {
    let response = http
        .post(endpoint)
        .form(form)
        .send()
        .await
        .map_err(|_| super::OFFLINE)?;
    if !response.status().is_success() {
        return Err(if response.status().is_server_error() {
            super::OFFLINE
        } else if form[0].1 == "refresh_token" {
            "Spotify couldn’t renew your session. Sign out and sign in again."
        } else {
            FAILED
        });
    }
    let tokens: Tokens = response.json().await.map_err(|_| FAILED)?;
    if tokens.access_token.is_empty() || tokens.expires_in == 0 {
        return Err(FAILED);
    }
    Ok(tokens)
}

async fn receive(listener: TcpListener, host: &str, state: &str) -> Result<String> {
    loop {
        let (mut stream, _) = listener.accept().await.map_err(|_| FAILED)?;
        // Ignore unrelated requests, including browser preconnects and favicons.
        if let Ok(Some(result)) =
            timeout(Duration::from_secs(3), callback(&mut stream, host, state)).await
        {
            return result;
        }
    }
}

async fn callback(stream: &mut TcpStream, host: &str, state: &str) -> Option<Result<String>> {
    let mut bytes = [0; 8192];
    let mut count = 0;
    let request = loop {
        let n = stream.read(&mut bytes[count..]).await.ok()?;
        if n == 0 {
            return None;
        }
        count += n;
        if bytes[..count].windows(4).any(|v| v == b"\r\n\r\n") {
            break std::str::from_utf8(&bytes[..count]).ok()?;
        }
    };
    let result = parse(request, host, state);
    let (status, text) = match result {
        Some(Ok(_)) => (
            "200 OK",
            "Return to Soundjam to finish signing in. You can close this tab.",
        ),
        Some(Err(_)) => (
            "400 Bad Request",
            "Spotify sign-in was declined. Return to Soundjam to try again.",
        ),
        None => (
            "400 Bad Request",
            "This request does not match a pending sign-in.",
        ),
    };
    let reply = format!("HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{text}");
    let _ = stream.write_all(reply.as_bytes()).await;
    result
}

fn parse(request: &str, host: &str, state: &str) -> Option<Result<String>> {
    let mut lines = request.split("\r\n");
    let target = lines
        .next()?
        .strip_prefix("GET ")?
        .strip_suffix(" HTTP/1.1")?;
    let mut hosts = lines.take_while(|s| !s.is_empty()).filter_map(|s| {
        let (k, v) = s.split_once(':')?;
        k.eq_ignore_ascii_case("host").then_some(v.trim())
    });
    if hosts.next()? != host || hosts.next().is_some() || !target.starts_with("/callback?") {
        return None;
    }
    let url = Url::parse(&format!("http://{host}{target}")).ok()?;
    let (mut received, mut code, mut error) = (None, None, false);
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "state" if received.is_none() => received = Some(value),
            "code" if code.is_none() && !value.is_empty() => code = Some(value.into_owned()),
            "error" if !error => error = true,
            "state" | "code" | "error" => return None,
            _ => {}
        }
    }
    if received.as_deref()? != state {
        return None;
    }
    match (code, error) {
        (Some(c), false) => Some(Ok(c)),
        (None, true) => Some(Err(CANCELLED)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_gets_rfc7636_challenge_no_secret_or_verifier() {
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let url = authorization_url("app", REDIRECT, "once", verifier);
        assert_eq!(url.host_str(), Some("accounts.spotify.com"));
        assert!(!url.as_str().contains(verifier));
        assert!(!url.as_str().contains("client_secret"));
        let params = url
            .query_pairs()
            .collect::<std::collections::HashMap<_, _>>();
        assert_eq!(
            params["code_challenge"],
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert_eq!(params["state"], "once");
        assert_eq!(params["redirect_uri"], REDIRECT);
        assert_eq!(params["code_challenge_method"], "S256");
        assert_eq!(random().len(), 43);
    }

    #[tokio::test]
    async fn stray_callbacks_do_not_finish_a_login() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move { receive(listener, &addr.to_string(), "valid").await });
        for target in [
            "/other?state=valid&code=a",
            "/callback?code=a",
            "/callback?code=a&state=other",
            "/callback?state=valid&code=x&code=y",
            "/callback?state=valid&state=second&code=x",
            "/callback?state=valid&code=right%2Bvalue",
        ] {
            let mut stream = TcpStream::connect(addr).await.unwrap();
            stream
                .write_all(format!("GET {target} HTTP/1.1\r\nHost: {addr}\r\n\r\n").as_bytes())
                .await
                .unwrap();
            let mut reply = String::new();
            stream.read_to_string(&mut reply).await.unwrap();
            assert_eq!(reply.contains("200 OK"), target.contains("right"));
            assert!(!reply.contains("right"));
        }
        assert_eq!(task.await.unwrap(), Ok("right+value".into()));
        let denied = "GET /callback?state=s&error=access_denied HTTP/1.1\r\nHost: local\r\n\r\n";
        assert_eq!(parse(denied, "local", "s"), Some(Err(CANCELLED)));
        assert_eq!(parse(denied, "other", "s"), None);
    }
}
