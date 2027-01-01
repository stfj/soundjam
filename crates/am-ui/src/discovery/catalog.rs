//! Public catalog metadata. No session token, media download or playback preview.
use super::{feeds, norm, Record};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::time::Instant;

static APPLE: Mutex<Option<Instant>> = Mutex::const_new(None);
static BRAINZ: Mutex<Option<Instant>> = Mutex::const_new(None);

async fn json(base: &str, query: &[(&str, &str)]) -> Result<Value, String> {
    let mut url = Url::parse(base).map_err(|_| "Invalid metadata URL.")?;
    url.query_pairs_mut().extend_pairs(query.iter().copied());
    let (gate, delay) = if url.host_str() == Some("musicbrainz.org") {
        (&BRAINZ, 1100)
    } else {
        (&APPLE, 3100)
    };
    let mut last = gate.lock().await;
    if let Some(t) = *last {
        tokio::time::sleep_until(t + Duration::from_millis(delay)).await;
    }
    *last = Some(Instant::now());
    drop(last);
    let response = feeds::get(url.as_str(), 4 * 1024 * 1024).await;
    // MusicBrainz periodically sheds search traffic. Retry once after a pause.
    let (_, text) = match response {
        Err(e) if e.starts_with("musicbrainz.org returned 503 ") => {
            tokio::time::sleep(Duration::from_secs(4)).await;
            let mut last = BRAINZ.lock().await;
            if let Some(t) = *last {
                tokio::time::sleep_until(t + Duration::from_millis(delay)).await;
            }
            *last = Some(Instant::now());
            drop(last);
            feeds::get(url.as_str(), 4 * 1024 * 1024).await?
        }
        result => result?,
    };
    serde_json::from_str(&text).map_err(|_| "Couldn’t read catalog metadata.".into())
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Album {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub date: String,
    pub genre: String,
    pub art: Option<String>,
    pub url: String,
    pub artist_id: Option<String>,
}
fn field(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_owned()
}
fn apple_album(v: &Value) -> Option<Album> {
    let id = v["collectionId"].as_u64()?.to_string();
    let art = v["artworkUrl100"]
        .as_str()
        .and_then(|s| feeds::url(s).ok())
        .filter(|u| u.host_str().is_some_and(|h| h.ends_with(".mzstatic.com")))
        .map(|u| u.to_string().replace("100x100bb", "{w}x{h}bb"));
    let date = field(v, "releaseDate").chars().take(10).collect();
    let url = format!("https://music.apple.com/album/{id}");
    Some(Album {
        id,
        title: field(v, "collectionName"),
        artist: field(v, "artistName"),
        date,
        genre: field(v, "primaryGenreName"),
        art,
        url,
        artist_id: v["artistId"].as_u64().map(|n| n.to_string()),
    })
}
pub(super) fn short_title(title: &str) -> String {
    norm(
        title
            .split(" (")
            .next()
            .unwrap_or(title)
            .trim_end_matches(" - EP")
            .trim_end_matches(" - Single"),
    )
}

pub async fn resolve(record: &Record, country: &str) -> Result<Album, String> {
    if let Some(a) = &record.album {
        return Ok(a.clone());
    }
    let data = if let Some(id) = record.apple_id.as_deref() {
        json(
            "https://itunes.apple.com/lookup",
            &[("id", id), ("country", country)],
        )
        .await?
    } else {
        let term = format!("{} {}", record.artist, record.title);
        json(
            "https://itunes.apple.com/search",
            &[
                ("country", country),
                ("entity", "album"),
                ("limit", "8"),
                ("term", &term),
            ],
        )
        .await?
    };
    data["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(apple_album)
        .find(|album| {
            if let Some(id) = &record.apple_id {
                return *id == album.id;
            }
            let a = norm(&album.artist);
            let b = norm(&record.artist);
            short_title(&album.title) == short_title(&record.title)
                && (a == b || b.len() > 3 && a.starts_with(&b) || a.len() > 3 && b.starts_with(&a))
        })
        .ok_or_else(|| {
            "No confident catalog match. Search by artist and title or open a mention.".into()
        })
}

#[derive(Clone, Debug, Default)]
pub struct Song {
    pub id: String,
    pub artist: Option<Credit>,
    pub name: String,
    pub length: u64,
    pub disc: u64,
}
pub async fn tracklist(id: &str, country: &str) -> Result<Vec<Song>, String> {
    let data = json(
        "https://itunes.apple.com/lookup",
        &[
            ("id", id),
            ("country", country),
            ("entity", "song"),
            ("limit", "200"),
        ],
    )
    .await?;
    let items: Vec<_> = data["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| row["wrapperType"] == "track")
        .map(|row| Song {
            artist: row["artistId"].as_u64().map(|id| Credit {
                id: format!("apple:{id}"),
                name: field(row, "artistName"),
                roles: vec!["Recording artist".into()],
            }),
            id: row["trackId"]
                .as_u64()
                .map(|n| n.to_string())
                .unwrap_or_default(),
            name: field(row, "trackName"),
            length: row["trackTimeMillis"].as_u64().unwrap_or(0) / 1000,
            disc: row["discNumber"].as_u64().unwrap_or(1),
        })
        .collect();
    if items.is_empty() {
        Err("No tracklist available for this release.".into())
    } else {
        Ok(items)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Credit {
    pub name: String,
    pub id: String,
    pub roles: Vec<String>,
}
#[derive(Clone, Debug, Default)]
pub struct Notes {
    pub credits: Vec<Credit>,
    pub label: String,
    pub url: String,
    pub links: Vec<String>,
}

impl Notes {
    fn add(&mut self, artist: &Value, role: &str) {
        let id = field(artist, "id");
        let name = field(artist, "name");
        if name.is_empty()
            || id.is_empty()
            || matches!(&*name, "Various Artists" | "[traditional]" | "[unknown]")
        {
            return;
        }
        if let Some(c) = self.credits.iter_mut().find(|c| c.id == id) {
            if !c.roles.iter().any(|r| r == role) {
                c.roles.push(role.to_owned());
            }
        } else if self.credits.len() < 120 {
            self.credits.push(Credit {
                name,
                id,
                roles: vec![role.into()],
            });
        }
    }
    fn collect(&mut self, v: &Value, depth: u8) {
        for c in v["artist-credit"].as_array().into_iter().flatten() {
            self.add(&c["artist"], "Artist");
        }
        for rel in v["relations"].as_array().into_iter().flatten() {
            let attrs = rel["attributes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            let role = if attrs.is_empty() {
                field(rel, "type")
            } else {
                attrs
            };
            self.add(&rel["artist"], &role);
            if depth == 0 && rel["work"].is_object() {
                self.collect(&rel["work"], 1);
            }
            if let Some(url) = rel["url"]["resource"]
                .as_str()
                .and_then(|s| feeds::url(s).ok())
            {
                let s = url.to_string();
                if !self.links.contains(&s) {
                    self.links.push(s);
                }
            }
        }
    }
}
fn lucene(s: &str) -> String {
    s.replace(['"', '\\'], " ")
}
fn mbid(id: &str) -> bool {
    id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}
pub async fn credits(r: &Record) -> Result<Notes, String> {
    let title = r
        .title
        .split(" - Single")
        .next()
        .unwrap_or(&r.title)
        .trim_end_matches(" - EP");
    let q = format!(
        "release:\"{}\" AND artist:\"{}\"",
        lucene(title),
        lucene(&r.artist)
    );
    let response = json(
        "https://musicbrainz.org/ws/2/release/",
        &[("query", &q), ("fmt", "json"), ("limit", "8")],
    )
    .await?;
    let id = response["releases"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|v| {
            short_title(&field(v, "title")) == short_title(title)
                && v["artist-credit"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|a| {
                        norm(&field(a, "name")) == norm(&r.artist)
                            || norm(&field(&a["artist"], "name")) == norm(&r.artist)
                    })
        })
        .and_then(|v| v["id"].as_str())
        .filter(|s| mbid(s))
        .ok_or("No matching MusicBrainz credits for this edition.")?;
    let data=json(&format!("https://musicbrainz.org/ws/2/release/{id}"),&[("fmt","json"),("inc","artist-credits labels recordings recording-level-rels work-rels work-level-rels artist-rels url-rels")]).await?;
    let mut notes = Notes {
        url: format!("https://musicbrainz.org/release/{id}"),
        label: field(&data["label-info"][0]["label"], "name"),
        ..Default::default()
    };
    notes.collect(&data, 0);
    for medium in data["media"].as_array().into_iter().flatten() {
        for track in medium["tracks"].as_array().into_iter().flatten() {
            notes.collect(&track["recording"], 0);
        }
    }
    Ok(notes)
}

pub fn performers(tracks: &[Song]) -> Vec<&Credit> {
    let mut ids = std::collections::BTreeSet::new();
    tracks
        .iter()
        .filter_map(|s| s.artist.as_ref())
        .filter(|c| !c.name.is_empty() && ids.insert(&c.id))
        .collect()
}

pub async fn other_releases(credit: &Credit, country: &str) -> Result<Vec<Record>, String> {
    if let Some(id) = credit.id.strip_prefix("apple:") {
        let data = json(
            "https://itunes.apple.com/lookup",
            &[
                ("id", id),
                ("entity", "album"),
                ("country", country),
                ("limit", "50"),
            ],
        )
        .await?;
        let mut records = Vec::new();
        for a in data["results"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(apple_album)
        {
            let mut record = Record::new(
                a.artist.clone(),
                a.title.clone(),
                Some(a.id.clone()),
                super::Mention {
                    source: "Apple Music".into(),
                    link: a.url.clone(),
                    headline: a.title.clone(),
                    ..Default::default()
                },
            );
            record.apply(a);
            records.push(record);
        }
        records.sort_by(|a, b| b.date.cmp(&a.date));
        if records.is_empty() {
            return Err("No other albums found in this storefront.".into());
        }
        return Ok(records);
    }
    if !mbid(&credit.id) {
        return Err("Unknown artist.".into());
    }
    let data = json(
        "https://musicbrainz.org/ws/2/release-group/",
        &[
            ("artist", &credit.id),
            ("type", "album|ep|single"),
            ("limit", "50"),
            ("fmt", "json"),
        ],
    )
    .await?;
    let mut list = Vec::new();
    for group in data["release-groups"].as_array().into_iter().flatten() {
        let id = field(group, "id");
        if !mbid(&id) {
            continue;
        }
        let mut record = Record::new(
            credit.name.clone(),
            field(group, "title"),
            None,
            super::Mention {
                source: "MusicBrainz".into(),
                link: format!("https://musicbrainz.org/release-group/{id}"),
                headline: format!("{} · {}", credit.name, field(group, "title")),
                ..Default::default()
            },
        );
        record.date = field(group, "first-release-date");
        list.push(record);
    }
    list.sort_by(|a, b| b.date.cmp(&a.date));
    if list.is_empty() {
        return Err("No releases listed as a primary artist.".into());
    }
    Ok(list)
}

pub const SERVICES: &[&str] = &[
    "Soundjam",
    "Apple Music",
    "Spotify",
    "TIDAL",
    "YouTube Music",
    "Amazon Music",
    "Qobuz",
    "Bandcamp",
    "Deezer",
    "Discogs",
    "MusicBrainz",
    "Wikipedia",
    "Web search",
];

pub fn service_link(service: &str, r: &Record, notes: Option<&Notes>) -> String {
    let term = format!("{} {}", r.artist, r.title);
    let mut url = Url::parse("https://music.apple.com/").unwrap();
    url.query_pairs_mut().append_pair("q", term.trim());
    let encoded = url.query().unwrap_or("q=").trim_start_matches("q=");
    let q = encoded.replace('+', "%20");
    let (domain, link) = match service {
        "Spotify" => (
            "open.spotify.com",
            format!("https://open.spotify.com/search/{q}/albums"),
        ),
        "TIDAL" => ("tidal.com", format!("https://tidal.com/search?q={q}")),
        "YouTube Music" => (
            "music.youtube.com",
            format!("https://music.youtube.com/search?q={q}"),
        ),
        "Amazon Music" => (
            "music.amazon.com",
            format!("https://music.amazon.com/search/{q}"),
        ),
        "Qobuz" => (
            "qobuz.com",
            format!("https://www.qobuz.com/us-en/search?q={q}"),
        ),
        "Bandcamp" => ("bandcamp.com", format!("https://bandcamp.com/search?q={q}")),
        "Deezer" => ("deezer.com", format!("https://www.deezer.com/search/{q}")),
        "Discogs" => (
            "discogs.com",
            format!("https://www.discogs.com/search/?q={q}&type=release"),
        ),
        "MusicBrainz" => {
            return notes.map(|n| n.url.clone()).unwrap_or_else(|| {
                format!("https://musicbrainz.org/search?query={q}&type=release")
            })
        }
        "Wikipedia" => return format!("https://en.wikipedia.org/w/index.php?search={q}"),
        "Web search" => return format!("https://www.google.com/search?q={q}"),
        _ => {
            return r
                .apple_id
                .as_ref()
                .map(|id| format!("https://music.apple.com/album/{id}"))
                .unwrap_or_else(|| format!("https://music.apple.com/us/search?term={q}"))
        }
    };
    notes
        .into_iter()
        .flat_map(|n| &n.links)
        .chain(r.mentions.iter().flat_map(|m| &m.links))
        .find(|s| {
            feeds::url(s)
                .ok()
                .and_then(|u| {
                    u.host_str()
                        .map(|h| h == domain || h.ends_with(&format!(".{domain}")))
                })
                .unwrap_or(false)
        })
        .cloned()
        .unwrap_or(link)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn credits_group_the_same_artist_and_reject_unrelated_service_links() {
        let mut notes = Notes::default();
        notes.collect(&serde_json::json!({
            "artist-credit":[{"artist":{"id":"abc","name":"Test"}}],
            "relations":[
                {"artist":{"id":"abc","name":"Test"},"type":"instrument","attributes":["piano"]},
                {"work":{"relations":[{"artist":{"id":"abc","name":"Test"},"type":"composer"}]}},
                {"url":{"resource":"https://open.spotify.com.example.org/fake"}}
            ]
        }),0);
        assert_eq!(notes.credits.len(), 1);
        assert_eq!(notes.credits[0].roles, ["Artist", "piano", "composer"]);
        let r = Record {
            title: "A? & B".into(),
            ..Default::default()
        };
        let url = service_link("Spotify", &r, Some(&notes));
        assert!(url.starts_with("https://open.spotify.com/search/"));
        assert!(url.contains("%3F%20%26"));
        notes
            .links
            .push("https://open.spotify.com/album/abc".into());
        assert_eq!(
            service_link("Spotify", &r, Some(&notes)),
            "https://open.spotify.com/album/abc"
        );
    }
}
