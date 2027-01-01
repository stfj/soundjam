use super::*;
use crate::spotify::{Command, Kind, Page, View};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

async fn server(listener: TcpListener, replies: Vec<(u16, &'static str)>) -> Vec<String> {
    let mut requests = Vec::new();
    for (status, reply) in replies {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = String::new();
        loop {
            let mut buffer = [0; 4096];
            let n = stream.read(&mut buffer).await.unwrap();
            assert!(n > 0);
            request.push_str(std::str::from_utf8(&buffer[..n]).unwrap());
            if let Some((headers, body)) = request.split_once("\r\n\r\n") {
                let length = headers
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().unwrap())
                    })
                    .unwrap_or(0);
                if body.len() >= length {
                    break;
                }
            }
        }
        requests.push(request);
        let response = format!("HTTP/1.1 {status} Reply\r\nContent-Type: application/json\r\nContent-Length: {}\r\nRetry-After: 30\r\nConnection: close\r\n\r\n{reply}",reply.len());
        stream.write_all(response.as_bytes()).await.unwrap();
    }
    requests
}

#[tokio::test]
async fn browser_redirect_and_token_exchange_use_the_same_pkce_challenge() {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use sha2::{Digest, Sha256};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/token", listener.local_addr().unwrap());
    let server = tokio::spawn(server(
        listener,
        vec![(
            200,
            r#"{"access_token":"sample","expires_in":3600,"refresh_token":"refresh"}"#,
        )],
    ));
    let http = Client::builder().no_proxy().build().unwrap();
    let mut challenge = String::new();
    let mut redirect = String::new();
    let tokens = oauth::authorize_in(&http, "app", &endpoint, |url| {
        let params = url
            .query_pairs()
            .collect::<std::collections::HashMap<_, _>>();
        challenge = params["code_challenge"].to_string();
        redirect = params["redirect_uri"].to_string();
        assert!(redirect.starts_with("http://127.0.0.1:"));
        let callback = format!("{}?code=test-code&state={}", redirect, params["state"]);
        let http = http.clone();
        tokio::spawn(async move { http.get(callback).send().await.unwrap() });
        Ok(())
    })
    .await
    .unwrap();
    assert_eq!(tokens.access_token, "sample");
    let request = &server.await.unwrap()[0];
    assert!(request.starts_with("POST /token "));
    let form = request.split_once("\r\n\r\n").unwrap().1;
    let fields = reqwest::Url::parse(&format!("http://local/?{form}")).unwrap();
    let fields = fields
        .query_pairs()
        .collect::<std::collections::HashMap<_, _>>();
    assert_eq!(fields["grant_type"], "authorization_code");
    assert_eq!(fields["client_id"], "app");
    assert_eq!(fields["redirect_uri"], redirect);
    assert_eq!(fields["code"], "test-code");
    assert_eq!(
        URL_SAFE_NO_PAD.encode(Sha256::digest(fields["code_verifier"].as_bytes())),
        challenge
    );
    assert!(!fields.contains_key("client_secret"));
}

#[tokio::test]
async fn refresh_rotation_and_connect_follow_the_web_api() {
    am_platform::secret::use_test_keyring();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("spotify.dat");
    let mut session = Session::fixture(file.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    session.http = Client::builder().no_proxy().build().unwrap();
    session.api = format!("{url}/v1");
    session.token = format!("{url}/token");
    let server = tokio::spawn(server(
        listener,
        vec![
            (
                200,
                r#"{"access_token":"first","expires_in":3600,"refresh_token":"rotated"}"#,
            ),
            (401, "{}"),
            (200, r#"{"access_token":"second","expires_in":3600}"#),
            (
                200,
                r#"{"items":[{"track":{"id":"song","name":"Aurora"}}],"next":null}"#,
            ),
            (
                200,
                r#"{"tracks":{"items":[{"id":"song","name":"Aurora"}]}}"#,
            ),
            (204, ""),
            (
                200,
                r#"{"device":{"name":"Studio"},"item":{"id":"song","name":"Aurora"},"is_playing":true}"#,
            ),
            (
                200,
                r#"{"devices":[{"id":"hidden","name":"Restricted","is_restricted":true},{"id":"123","name":"Studio"}]}"#,
            ),
            (204, ""),
            (204, ""),
            (404, "{}"),
            (429, "{}"),
        ],
    ));
    session.save().unwrap();
    let liked = Page::default().load(&session).await.unwrap();
    assert_eq!(liked.items[0].title, "Aurora");
    let search = Page {
        view: View::Search(Kind::Track, "stars & light".into()),
        offset: 10,
    };
    let list = search.load(&session).await.unwrap();
    session
        .control(Command::Start(list.items[0].clone()))
        .await
        .unwrap();
    let player = session.player().await.unwrap();
    assert!(player.playing);
    assert_eq!(player.device.as_deref(), Some("Studio"));
    let devices = session.devices().await.unwrap();
    assert_eq!(devices.len(), 1);
    session
        .control(Command::Transfer(devices[0].id.clone()))
        .await
        .unwrap();
    session.control(Command::Pause).await.unwrap();
    assert!(session
        .control(Command::Resume)
        .await
        .unwrap_err()
        .contains("Open Spotify"));
    assert_eq!(session.get("/me/player", &[]).await, Err(LIMITED));
    assert_eq!(session.get("/me/player", &[]).await, Err(LIMITED));
    let requests = server.await.unwrap();
    assert!(
        requests[0].contains("grant_type=refresh_token&client_id=abc&refresh_token=for-tests-only")
    );
    assert!(requests[1].contains("Bearer first"));
    assert!(requests[2].contains("refresh_token=rotated"));
    assert!(requests[3].contains("Bearer second"));
    assert!(
        requests[4].starts_with("GET /v1/search?limit=10&offset=10&q=stars+%26+light&type=track ")
    );
    assert!(requests[5].starts_with("PUT /v1/me/player/play"));
    assert!(requests[5].ends_with(r#"{"uris":["spotify:track:song"]}"#));
    assert!(requests[8].ends_with(r#"{"device_ids":["123"]}"#));
    assert!(requests[9].starts_with("PUT /v1/me/player/pause"));
    assert!(!requests.iter().any(|s| s.contains("client_secret")));
    assert!(am_platform::secret::is_protected(&fs::read(&file).unwrap()));
    let restored = Session::restore(&file).unwrap();
    let c = restored.credentials.lock().await;
    assert!(c.access.is_empty());
    assert_eq!(c.saved.refresh, "rotated");
    session.close().unwrap();
    assert_eq!(session.persist(&c.saved, false), Err(SIGN_IN));
    assert!(!file.exists());
}
