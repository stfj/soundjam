//! Keep Spotify items out of the Apple catalog, local queue and scrobblers.
use super::{client::Session, Result};
use reqwest::{Method, Url};
use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Track,
    Album,
    Playlist,
}

impl Kind {
    fn key(self) -> &'static str {
        match self {
            Self::Track => "track",
            Self::Album => "album",
            Self::Playlist => "playlist",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub kind: Kind,
    id: String,
    pub title: String,
    pub subtitle: String,
    pub art: Option<am_core::Artwork>,
    pub playable: bool,
}

impl Item {
    pub fn url(&self) -> String {
        format!("https://open.spotify.com/{}/{}", self.kind.key(), self.id)
    }

    pub fn uri(&self) -> String {
        format!("spotify:{}:{}", self.kind.key(), self.id)
    }

    pub(super) fn parse(value: &Value, kind: Kind) -> Option<Self> {
        let id = value["id"].as_str()?;
        if id.is_empty()
            || !id.bytes().all(|b| b.is_ascii_alphanumeric())
            || value["is_local"] == true
            || value["type"].as_str().is_some_and(|t| t != kind.key())
        {
            return None;
        }
        let mut subtitle = match kind {
            Kind::Playlist => value["owner"]["display_name"]
                .as_str()
                .unwrap_or("Playlist")
                .to_string(),
            _ => value["artists"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v["name"].as_str())
                .collect::<Vec<_>>()
                .join(", "),
        };
        if let Some(album) = value["album"]["name"].as_str() {
            subtitle.push_str(&format!("  ·  {album}"));
        }
        if value["explicit"] == true {
            subtitle.insert_str(0, "Explicit  ·  ");
        }
        let images = if kind == Kind::Track {
            &value["album"]["images"]
        } else {
            &value["images"]
        };
        let art = images
            .as_array()
            .into_iter()
            .flatten()
            .filter(|image| image["url"].as_str().is_some_and(cover_url))
            .min_by_key(|image| image["width"].as_u64().unwrap_or(300).abs_diff(160))
            .map(|image| am_core::Artwork {
                url_template: image["url"].as_str().unwrap().to_owned(),
                width: None,
                height: None,
            });
        Some(Self {
            id: id.to_owned(),
            kind,
            title: value["name"].as_str()?.to_owned(),
            subtitle,
            art,
            playable: value["is_playable"] != false,
        })
    }
}

pub(crate) fn cover_url(url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| {
        u.scheme() == "https"
            && u.port().is_none()
            && u.username().is_empty()
            && u.password().is_none()
            && u.host_str()
                .is_some_and(|host| host.ends_with(".scdn.co") || host.ends_with(".spotifycdn.com"))
    })
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum View {
    #[default]
    Liked,
    Albums,
    Playlists,
    Search(Kind, String),
    Collection(Item),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    pub view: View,
    pub offset: usize,
}

impl Page {
    pub fn size(&self) -> usize {
        if matches!(self.view, View::Search(..)) {
            10
        } else {
            30
        }
    }

    pub(super) async fn load(&self, session: &Session) -> Result<List> {
        let (limit, offset) = (self.size().to_string(), self.offset.to_string());
        let mut params = vec![("limit", limit.as_str()), ("offset", offset.as_str())];
        let path = match &self.view {
            View::Liked => "/me/tracks".into(),
            View::Albums => "/me/albums".into(),
            View::Playlists => "/me/playlists".into(),
            View::Collection(item) if item.kind == Kind::Album => {
                format!("/albums/{}/tracks", item.id)
            }
            View::Collection(item) => format!("/playlists/{}/items", item.id),
            View::Search(kind, q) => {
                if q.trim().is_empty() {
                    return Ok(List::default());
                }
                params.extend([("q", q.as_str()), ("type", kind.key())]);
                "/search".into()
            }
        };
        let json = session.get(&path, &params).await?;
        self.parse(&json)
    }

    fn parse(&self, data: &Value) -> Result<List> {
        let data = match &self.view {
            View::Search(kind, _) => &data[format!("{}s", kind.key())],
            _ => data,
        };
        let rows = data["items"]
            .as_array()
            .ok_or("Spotify didn’t return a list. Try again.")?;
        let items = rows
            .iter()
            .filter_map(|row| match &self.view {
                View::Liked => Item::parse(&row["track"], Kind::Track),
                View::Albums => Item::parse(&row["album"], Kind::Album),
                View::Playlists => Item::parse(row, Kind::Playlist),
                View::Search(kind, _) => Item::parse(row, *kind),
                View::Collection(item) if item.kind == Kind::Album => {
                    let mut track = Item::parse(row, Kind::Track)?;
                    track.art.clone_from(&item.art);
                    Some(track)
                }
                View::Collection(_) => {
                    Item::parse(row.get("item").unwrap_or(&row["track"]), Kind::Track)
                }
            })
            .collect();
        // Never follow a server-provided URL with a bearer token.
        Ok(List {
            items,
            more: data["next"].is_string() && !rows.is_empty(),
        })
    }
}

#[derive(Debug, Default, Clone)]
pub struct List {
    pub items: Vec<Item>,
    pub more: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Player {
    pub track: Option<Item>,
    pub playing: bool,
    pub device: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Device {
    pub name: String,
    pub id: String,
    pub active: bool,
}

#[derive(Debug, Clone)]
pub enum Command {
    Start(Item),
    FromTrack { context: String, track: String },
    Resume,
    Pause,
    Previous,
    Next,
    Transfer(String),
}

impl Command {
    pub(super) fn in_view(self, view: &View) -> Self {
        // An album or playlist should continue naturally after the chosen song.
        match (&self, view) {
            (Self::Start(track), View::Collection(context)) if track.kind == Kind::Track => {
                Self::FromTrack {
                    context: context.uri(),
                    track: track.uri(),
                }
            }
            _ => self,
        }
    }

    fn request(&self) -> (Method, &'static str, Option<Value>) {
        match self {
            Self::Start(item) => {
                let body = if item.kind == Kind::Track {
                    json!({"uris": [item.uri()]})
                } else {
                    json!({"context_uri": item.uri()})
                };
                (Method::PUT, "/me/player/play", Some(body))
            }
            Self::FromTrack { context, track } => (
                Method::PUT,
                "/me/player/play",
                Some(json!({"context_uri":context, "offset":{"uri":track}})),
            ),
            Self::Resume => (Method::PUT, "/me/player/play", None),
            Self::Pause => (Method::PUT, "/me/player/pause", None),
            Self::Previous => (Method::POST, "/me/player/previous", None),
            Self::Next => (Method::POST, "/me/player/next", None),
            Self::Transfer(id) => (Method::PUT, "/me/player", Some(json!({"device_ids":[id]}))),
        }
    }
}

impl Session {
    pub(super) async fn player(&self) -> Result<Player> {
        let json = self.get("/me/player", &[]).await?;
        Ok(Player {
            track: Item::parse(&json["item"], Kind::Track),
            playing: json["is_playing"] == true,
            device: json["device"]["name"].as_str().map(str::to_owned),
        })
    }

    pub(super) async fn devices(&self) -> Result<Vec<Device>> {
        let json = self.get("/me/player/devices", &[]).await?;
        Ok(json["devices"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|d| {
                if d["is_restricted"] == true {
                    return None;
                }
                Some(Device {
                    id: d["id"].as_str()?.to_owned(),
                    name: d["name"].as_str()?.to_owned(),
                    active: d["is_active"] == true,
                })
            })
            .collect())
    }

    pub(super) async fn control(&self, command: Command) -> Result<()> {
        let (method, path, body) = command.request();
        self.request(method, path, &[], body).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlist_ignores_unavailable_items_and_supports_both_formats() {
        let item = Item::parse(&json!({"id":"abc","name":"Set"}), Kind::Playlist).unwrap();
        assert_eq!(
            Command::Start(item.clone()).request().2,
            Some(json!({"context_uri":"spotify:playlist:abc"}))
        );
        let page = Page {
            view: View::Collection(item),
            offset: 0,
        };
        let data = json!({"items":[
            {"item":null}, {"item":{"type":"episode","id":"22","name":"Podcast"}},
            {"track":{"id":"one","name":"First","is_local":true}},
            {"track":{"id":"two","name":"Second","artists":[{"name":"Band"}]}},
            {"item":{"id":"three","name":"Third","explicit":true}}
        ], "next":"https://example.invalid/"});
        let result = page.parse(&data).unwrap();
        assert!(result.more);
        assert_eq!(result.items.len(), 2);
        assert_eq!(result.items[0].subtitle, "Band");
        assert_eq!(
            result.items[1].url(),
            "https://open.spotify.com/track/three"
        );
        assert!(result.items[1].subtitle.contains("Explicit"));
        assert_eq!(
            Command::Start(result.items[0].clone()).request().2,
            Some(json!({"uris":["spotify:track:two"]}))
        );
        assert_eq!(
            Command::Start(result.items[0].clone())
                .in_view(&page.view)
                .request()
                .2,
            Some(
                json!({"context_uri":"spotify:playlist:abc","offset":{"uri":"spotify:track:two"}})
            )
        );
        assert!(!cover_url("https://i.scdn.co.example.com/image"));
        assert!(!cover_url("file:///test"));
        assert!(cover_url("https://i.scdn.co/image/abc"));
        assert!(Item::parse(&json!({"id":"../escape","name":"x"}), Kind::Album).is_none());
    }
}
