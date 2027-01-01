//! The artist page of the web player.

use am_core::{Artwork, Track};
use reqwest::Method;
use serde_json::Value;

use crate::model::{ResourceList, SongResource};
use crate::{AppleClient, Result};

/// Every block of the page, asked for in one request.
const VIEWS: &str = "featured-release,latest-release,top-songs,featured-albums,full-albums,\
    singles,top-music-videos,featured-playlists,live-albums,compilation-albums,\
    appears-on-albums,similar-artists";

/// The views Apple cuts at ten cards unless asked for more. A hundred is the
/// most it gives at once, and enough for nearly every artist.
const RELEASE_LIMITS: [&str; 4] = [
    "limit[artists:full-albums]",
    "limit[artists:singles]",
    "limit[artists:live-albums]",
    "limit[artists:compilation-albums]",
];
const LIMIT: &str = "100";

/// The shelves under the top songs, in the order of the web player. Apple
/// titles them in the language of the catalog, which may not be the one of the
/// interface.
const SHELVES: [(&str, &str, CardShape); 9] = [
    ("featured-albums", "Essential Albums", CardShape::Cover),
    ("full-albums", "Albums", CardShape::Cover),
    ("singles", "Singles & EPs", CardShape::Cover),
    ("top-music-videos", "Top Videos", CardShape::Video),
    ("featured-playlists", "Playlist", CardShape::Cover),
    ("live-albums", "Live Albums", CardShape::Cover),
    ("compilation-albums", "Compilations", CardShape::Cover),
    ("appears-on-albums", "Appears On", CardShape::Cover),
    ("similar-artists", "Similar Artists", CardShape::Circle),
];

#[derive(Debug, Clone, Default)]
pub struct ArtistPage {
    pub id: String,
    pub name: String,
    /// The square portrait behind the name.
    pub portrait: Option<Artwork>,
    /// Apple has an animation of the portrait.
    pub animated: bool,
    /// Whether it is among the favourites, if there is an account to tell.
    pub favourite: Option<bool>,
    /// Its page on the web, to share.
    pub url: Option<String>,
    pub bio: Option<String>,
    pub born: Option<String>,
    pub origin: Option<String>,
    pub genre: Option<String>,
    /// The release shown beside the top songs.
    pub featured: Option<Featured>,
    pub top: Vec<Track>,
    /// Release year of each top song.
    pub top_years: Vec<String>,
    pub shelves: Vec<ArtistShelf>,
}

#[derive(Debug, Clone)]
pub struct Featured {
    pub card: ArtistCard,
    /// As Apple writes it, `2026-09-24`.
    pub date: String,
    pub tracks: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardShape {
    Cover,
    /// 16:9.
    Video,
    Circle,
}

#[derive(Debug, Clone)]
pub struct ArtistShelf {
    pub title: String,
    pub shape: CardShape,
    pub cards: Vec<ArtistCard>,
    /// The name Apple gives the shelf.
    pub view: &'static str,
    /// Where the cards after these are, if there are others.
    pub next: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardLink {
    Album(String),
    Playlist(String),
    Artist {
        id: String,
        name: String,
    },
    /// Music videos open in the browser.
    Web(String),
}

#[derive(Debug, Clone)]
pub struct ArtistCard {
    pub title: String,
    pub subtitle: String,
    pub artwork: Option<Artwork>,
    pub link: CardLink,
}

fn text<'a>(value: &'a Value, pointer: &str) -> Option<&'a str> {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

/// An image of exactly `width` by `height`, cut around the center.
fn sized(url: &str, width: u32, height: u32) -> Artwork {
    Artwork {
        url_template: url
            .replace("{w}x{h}bb", &format!("{width}x{height}cc"))
            .replace("{w}", &width.to_string())
            .replace("{h}", &height.to_string())
            .replace("{c}", "cc")
            .replace("{f}", "jpg"),
        width: Some(width),
        height: Some(height),
    }
}

fn card(resource: &Value, shape: CardShape, view: &str) -> Option<ArtistCard> {
    let id = text(resource, "/id")?.to_string();
    let title = text(resource, "/attributes/name")?.to_string();
    let link = match text(resource, "/type")? {
        "albums" => CardLink::Album(id),
        "playlists" => CardLink::Playlist(id),
        "artists" => CardLink::Artist {
            id,
            name: title.clone(),
        },
        "music-videos" => CardLink::Web(text(resource, "/attributes/url")?.to_string()),
        _ => return None,
    };
    let subtitle = match link {
        CardLink::Playlist(_) => text(resource, "/attributes/curatorName"),
        CardLink::Artist { .. } => None,
        _ if view == "appears-on-albums" => text(resource, "/attributes/artistName"),
        _ => text(resource, "/attributes/releaseDate").and_then(|date| date.get(..4)),
    };
    let artwork = text(resource, "/attributes/artwork/url").map(|url| match shape {
        CardShape::Video => sized(url, 640, 360),
        _ => Artwork {
            url_template: url.replace("{c}", "cc").replace("{f}", "jpg"),
            width: None,
            height: None,
        },
    });
    Some(ArtistCard {
        title,
        subtitle: subtitle.unwrap_or_default().to_string(),
        artwork,
        link,
    })
}

/// The notes of Apple carry a few HTML tags.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut tag = false;
    for c in text.chars() {
        match c {
            '<' => tag = true,
            '>' => tag = false,
            _ if !tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&amp;", "&")
}

fn view<'a>(artist: &'a Value, name: &str) -> &'a [Value] {
    artist
        .pointer(&format!("/views/{name}/data"))
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn cards(resources: &[Value], shape: CardShape, view: &str) -> Vec<ArtistCard> {
    resources
        .iter()
        .filter_map(|resource| card(resource, shape, view))
        .collect()
}

fn parse(body: &Value) -> Option<ArtistPage> {
    let artist = body.pointer("/data/0")?;
    let attribute = |name: &str| text(artist, &format!("/attributes/{name}")).map(plain);
    let portrait = text(artist, "/attributes/artwork/url").map(|url| Artwork {
        url_template: url
            .replace("{w}x{h}bb", "{w}x{h}cc")
            .replace("{c}", "cc")
            .replace("{f}", "jpg"),
        width: None,
        height: None,
    });
    let animated = artist
        .pointer("/attributes/editorialVideo")
        .and_then(crate::motion::square_of)
        .is_some();

    let featured = ["featured-release", "latest-release"]
        .iter()
        .find_map(|name| {
            let release = view(artist, name).first()?;
            let count = release
                .pointer("/attributes/trackCount")
                .and_then(Value::as_u64);
            Some(Featured {
                card: card(release, CardShape::Cover, name)?,
                date: text(release, "/attributes/releaseDate")
                    .unwrap_or_default()
                    .to_string(),
                tracks: count,
            })
        });

    let songs = view(artist, "top-songs");
    let songs: ResourceList<SongResource> =
        serde_json::from_value(serde_json::json!({ "data": songs }))
            .map_err(|error| tracing::warn!(%error, "top songs unreadable"))
            .ok()?;

    let shelves = SHELVES
        .iter()
        .filter_map(|&(name, title, shape)| {
            let cards = cards(view(artist, name), shape, name);
            (!cards.is_empty()).then(|| ArtistShelf {
                title: title.to_string(),
                shape,
                cards,
                view: name,
                next: text(artist, &format!("/views/{name}/next")).map(str::to_string),
            })
        })
        .collect();

    Some(ArtistPage {
        id: text(artist, "/id").unwrap_or_default().to_string(),
        name: attribute("name")?,
        portrait,
        animated,
        favourite: artist
            .pointer("/attributes/inFavorites")
            .and_then(Value::as_bool),
        url: text(artist, "/attributes/url").map(str::to_string),
        bio: attribute("artistBio"),
        born: attribute("bornOrFormed"),
        origin: attribute("origin"),
        genre: text(artist, "/attributes/genreNames/0").map(str::to_string),
        featured,
        top_years: songs
            .data
            .iter()
            .map(|song| {
                let date = song.attributes.release_date.as_deref();
                date.and_then(|date| date.get(..4))
                    .unwrap_or_default()
                    .to_string()
            })
            .collect(),
        top: songs.data.iter().map(SongResource::to_track).collect(),
        shelves,
    })
}

/// Catalog data needed by release alerts. A collaboration may appear on
/// several artist pages and the latest release usually appears in two views.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ArtistRelease {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub date: chrono::NaiveDate,
    pub artwork: Option<Artwork>,
}

const RELEASE_VIEWS: [&str; 5] = [
    "latest-release",
    "full-albums",
    "singles",
    "live-albums",
    "compilation-albums",
];

fn releases(body: &Value, id: &str) -> Option<Vec<ArtistRelease>> {
    let artist = body.pointer("/data/0")?;
    if text(artist, "/id")? != id || !artist.get("views")?.is_object() {
        return None;
    }
    let mut seen = std::collections::HashSet::new();
    let records = RELEASE_VIEWS.iter().flat_map(|name| view(artist, name));
    Some(
        records
            .filter_map(|value| {
                let card = card(value, CardShape::Cover, "latest-release")?;
                let CardLink::Album(id) = card.link else {
                    return None;
                };
                let date = text(value, "/attributes/releaseDate")?.parse().ok()?;
                if !id.bytes().all(|b| b.is_ascii_digit()) || !seen.insert(id.clone()) {
                    return None;
                }
                Some(ArtistRelease {
                    id,
                    title: card.title,
                    artist: text(value, "/attributes/artistName")
                        .or_else(|| text(artist, "/attributes/name"))?
                        .to_string(),
                    date,
                    artwork: card.artwork,
                })
            })
            .collect(),
    )
}

impl AppleClient {
    /// Request only the artist's own releases, without playback, library
    /// or favorites data. Guest appearances are a separate Apple Music shelf.
    pub async fn artist_releases(&self, id: &str) -> Result<Vec<ArtistRelease>> {
        let path = format!("/v1/catalog/{}/artists/{id}", self.config().storefront.0);
        let mut query = vec![("views", RELEASE_VIEWS.join(",")), ("l", self.language())];
        query.extend(RELEASE_LIMITS.map(|name| (name, LIMIT.to_string())));
        let body: Value = self
            .request(Method::GET, &path, &query, false, None)
            .await?;
        releases(&body, id).ok_or_else(|| crate::AppleError::NoRendition(id.to_owned()))
    }

    pub async fn artist_page(&self, id: &str) -> Result<ArtistPage> {
        let path = format!("/v1/catalog/{}/artists/{id}", self.config().storefront.0);
        let query = |extend: &str| {
            let mut query = vec![
                ("views", VIEWS.to_string()),
                ("extend", extend.to_string()),
                ("l", self.language()),
            ];
            query.extend(RELEASE_LIMITS.map(|name| (name, LIMIT.to_string())));
            query.push(("limit[artists:appears-on-albums]", LIMIT.to_string()));
            query
        };
        const EXTEND: &str = "artistBio,bornOrFormed,editorialVideo,origin";
        // Only an account has favourites. Without one, or when Apple does not
        // take it, the page is the public one.
        let own = query(&format!("{EXTEND},inFavorites"));
        let own = self.request(Method::GET, &path, &own, true, None).await;
        let body: Value = match own {
            Ok(body) => body,
            Err(_) => {
                self.request(Method::GET, &path, &query(EXTEND), false, None)
                    .await?
            }
        };
        parse(&body).ok_or_else(|| crate::AppleError::NoRendition(id.to_string()))
    }

    /// The cards of a shelf from `next` on, and where the ones after them are.
    pub async fn artist_cards(
        &self,
        view: &str,
        shape: CardShape,
        next: &str,
    ) -> Result<(Vec<ArtistCard>, Option<String>)> {
        let query = [("limit", LIMIT.to_string()), ("l", self.language())];
        let list: ResourceList<Value> =
            self.request(Method::GET, next, &query, false, None).await?;
        // A page that leads to itself would never end.
        let after = list.next.filter(|after| after != next);
        Ok((cards(&list.data, shape, view), after))
    }

    /// Puts an artist among the favourites of the account, or takes it out.
    pub async fn set_favourite_artist(&self, id: &str, favourite: bool) -> Result<()> {
        let method = if favourite {
            Method::POST
        } else {
            Method::DELETE
        };
        let query = [("ids[artists]", id.to_string())];
        self.request::<Value>(method, "/v1/me/favorites", &query, true, None)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn alerts_use_dated_music_once_and_skip_guest_appearances() {
        let make = |id: &str, date: &str| {
            json!({"type":"albums","id":id,
            "attributes":{"name":"New record","releaseDate":date}})
        };
        let single = make("10", "2027-01-03");
        let body = json!({"data":[{"id":"5","attributes":{"name":"The Artist"},
        "views":{
            "latest-release":{"data":[single]},
            "singles":{"data":[single, make("11","2026")]},
            "full-albums":{"data":[make("12","2026-10-03")]},
            "appears-on-albums":{"data":[make("13","2027-01-03")]}
        }}]});
        let items = releases(&body, "5").unwrap();
        assert_eq!(
            items.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            ["10", "12"]
        );
        assert_eq!(items[0].artist, "The Artist");
        assert!(releases(&body, "6").is_none());
        assert!(releases(&json!({"data":[{"id":"5"}]}), "5").is_none());
    }

    #[test]
    fn a_page_keeps_the_order_of_the_web_player() {
        let album = json!({ "id": "1", "type": "albums", "attributes": {
            "name": "One", "releaseDate": "2026-09-24", "trackCount": 16 } });
        let artist = json!({ "id": "9", "type": "artists", "attributes": { "name": "Other" } });
        let body = json!({ "data": [{
            "id": "7",
            "attributes": {
                "name": "Name", "artistBio": "Real <i>pop</i>", "inFavorites": true,
                "artwork": { "url": "https://a/{w}x{h}bb.jpg" },
                "editorialVideo": { "motionArtistSquare1x1": { "video": "https://v/a.m3u8" } },
            },
            "views": {
                "similar-artists": { "attributes": { "title": "Similar Artists" }, "data": [artist] },
                "latest-release": { "attributes": { "title": "Latest Release" }, "data": [album] },
                "singles": { "attributes": { "title": "Singles" }, "data": [] },
                "full-albums": { "attributes": { "title": "Albums" }, "data": [album] },
            }
        }] });
        let page = parse(&body).expect("page");
        assert_eq!(page.bio.as_deref(), Some("Real pop"));
        let titles: Vec<&str> = page.shelves.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, ["Albums", "Similar Artists"]);
        assert_eq!((page.id.as_str(), page.favourite), ("7", Some(true)));
        assert!(page.animated);
        // Never the wide shape: Apple answers with a square all the same.
        let portrait = page.portrait.expect("portrait");
        assert_eq!(portrait.sized(600), "https://a/600x600cc.jpg");
        let featured = page.featured.expect("featured");
        assert_eq!(featured.date, "2026-09-24");
        assert_eq!(featured.tracks, Some(16));
        assert_eq!(featured.card.link, CardLink::Album("1".into()));
    }

    #[tokio::test]
    async fn a_long_shelf_goes_on_where_apple_cut_it() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let album = |id: &str| {
            json!({ "id": id, "type": "albums", "attributes": {
                "name": id, "releaseDate": "2026-09-24" } })
        };
        let next = "/v1/catalog/us/artists/7/view/singles?offset=100";
        let bodies = [
            json!({ "data": [{ "id": "7", "attributes": { "name": "Name" }, "views": {
                "full-albums": { "data": [album("1")] },
                "singles": { "next": next, "data": [album("2")] },
            } }] }),
            json!({ "data": [album("3")] }),
            json!({ "next": next, "data": [album("3")] }),
        ];
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("server");
        let address = listener.local_addr().expect("address");
        let server = tokio::spawn(async move {
            let mut asked = Vec::new();
            for body in bodies {
                let (mut socket, _) = listener.accept().await.expect("connection");
                let mut buffer = [0u8; 4096];
                let read = socket.read(&mut buffer).await.expect("request");
                asked.push(String::from_utf8_lossy(&buffer[..read]).into_owned());
                let body = body.to_string();
                let answer = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(answer.as_bytes()).await.expect("answer");
            }
            asked
        });
        let client = AppleClient::new(crate::ClientConfig {
            host: format!("http://{address}"),
            ..Default::default()
        })
        .expect("client");
        client.set_credentials(crate::auth::Credentials::new("developer"));

        // Without an account only the public page is asked for.
        let page = client.artist_page("7").await.expect("page");
        let [albums, singles] = page.shelves.as_slice() else {
            panic!("two shelves");
        };
        assert_eq!((albums.view, albums.next.as_deref()), ("full-albums", None));
        assert_eq!(singles.next.as_deref(), Some(next));

        let more = || client.artist_cards(singles.view, singles.shape, next);
        let (cards, after) = more().await.expect("the last cards");
        assert_eq!(cards[0].link, CardLink::Album("3".into()));
        assert_eq!((cards[0].subtitle.as_str(), after), ("2026", None));
        assert_eq!(more().await.expect("a page leading to itself").1, None);

        let asked = server.await.expect("server");
        for name in ["full-albums", "singles"] {
            let limit = format!("limit%5Bartists%3A{name}%5D=100");
            assert!(asked[0].contains(&limit), "{}", asked[0]);
        }
        assert!(asked[1].starts_with(&format!("GET {next}&limit=100&")));
    }
}

#[cfg(test)]
mod live {
    use crate::{AppleClient, ClientConfig, SessionStore};

    /// Reads the live page of `AM_ARTIST` with the saved session.
    #[tokio::test]
    #[ignore = "needs a signed-in account and the network"]
    async fn read_live_artist() {
        let session = std::env::var("AM_SESSION").expect("AM_SESSION");
        let id = std::env::var("AM_ARTIST").unwrap_or_else(|_| "159260351".into());
        let session = SessionStore::new(session).load().expect("session");
        let client = AppleClient::new(ClientConfig {
            storefront: am_core::Storefront::new(session.storefront.clone().expect("storefront")),
            language: "it".to_string(),
            ..Default::default()
        })
        .expect("client");
        client.set_credentials(session.credentials());
        client
            .ensure_token(std::time::Duration::from_secs(600))
            .await
            .expect("token");
        let page = client.artist_page(&id).await.expect("artist");
        println!("{}: {} songs", page.name, page.top.len());
        println!("animated {}, favourite {:?}", page.animated, page.favourite);
        if page.animated {
            let key = format!("artists/{id}");
            let video = client.cover_motion(&key, 480).await.expect("motion");
            println!("video: {} byte", video.map_or(0, |video| video.len()));
        }
        if let Some(featured) = &page.featured {
            println!("Release: {}", featured.card.title);
        }
        for shelf in &page.shelves {
            println!("{}: {}", shelf.title, shelf.cards.len());
        }
    }
}
