//! Public profile pictures are independent of private space sync. Ask only
//! about a visible member, with their verified DID and no account credentials.
use super::*;
use am_core::Artwork;

pub(super) struct Avatar {
    picture: Option<Artwork>,
    refresh: Option<Instant>,
}

#[derive(Deserialize)]
struct Profile {
    did: String,
    avatar: Option<String>,
}

impl Profile {
    fn picture(self, did: &str) -> Result<Option<Artwork>, ()> {
        if self.did != did {
            return Err(());
        }
        let Some(url) = self.avatar else {
            return Ok(None);
        };
        let parsed = reqwest::Url::parse(&url).map_err(|_| ())?;
        if parsed.origin().ascii_serialization() != "https://cdn.bsky.app"
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || !parsed.path().starts_with("/img/avatar/")
        {
            return Err(());
        }
        Ok(Some(Artwork {
            url_template: parsed.to_string(),
            width: None,
            height: None,
        }))
    }
}

async fn profile(http: reqwest::Client, did: &str) -> Result<Option<Artwork>, ()> {
    let response = http
        .get("https://public.api.bsky.app/xrpc/app.bsky.actor.getProfile")
        .query(&[("actor", did)])
        .timeout(Duration::from_secs(8))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|_| ())?;
    let profile: Profile = response.json().await.map_err(|_| ())?;
    profile.picture(did)
}

impl Friends {
    pub fn avatar(&self, did: &str) -> Option<&Artwork> {
        self.avatars.get(did)?.picture.as_ref()
    }

    pub fn wants_avatar(&self, did: &str) -> bool {
        if !did.starts_with("did:plc:") && !did.starts_with("did:web:") {
            return false;
        }
        self.avatars
            .get(did)
            .is_none_or(|a| a.refresh.is_some_and(|time| time <= Instant::now()))
    }

    pub(super) fn received_avatar(&mut self, did: &str, result: Result<Option<Artwork>, ()>) {
        let Some(slot) = self.avatars.get_mut(did) else {
            return;
        };
        let retry = match result {
            Ok(picture) => {
                slot.picture = picture;
                3600
            }
            Err(()) => 300,
        };
        slot.refresh = Some(Instant::now() + Duration::from_secs(retry));
    }
}

impl App {
    pub(super) fn request_friend_avatar(&mut self, did: String) -> Task<Message> {
        let f = &mut self.friends;
        if !f.wants_avatar(&did) || !(f.me() == did || f.members.iter().any(|m| m.did == did)) {
            return Task::none();
        }
        f.avatars
            .entry(did.clone())
            .or_insert(Avatar {
                picture: None,
                refresh: None,
            })
            .refresh = None;
        let http = self.services.artwork_http.clone();
        Task::perform(
            async move {
                let result = profile(http, &did).await;
                (did, result)
            },
            |(did, result)| msg(Action::Profile(did, result)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_requested_bluesky_profile_can_provide_a_picture() {
        let picture = |url: &str, did: &str| {
            Profile {
                did: "did:web:music.example".into(),
                avatar: Some(url.into()),
            }
            .picture(did)
        };
        let did = "did:web:music.example";
        let url = "https://cdn.bsky.app/img/avatar/plain/did:web:music.example/example@jpeg";
        assert_eq!(picture(url, did).unwrap().unwrap().sized(32), url);
        assert!(picture(url, "did:web:other.example").is_err());
        assert!(picture("file:///private/face", did).is_err());
        assert!(picture("https://cdn.bsky.app.example/img/avatar/plain/test", did).is_err());
    }
}
