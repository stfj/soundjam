//! Fetch untrusted feeds separately from the account and artwork clients.
use super::{Mention, Record, Source};
use chrono::DateTime;
use dom_query::Document;
use reqwest::Url;
use std::net::IpAddr;
use std::time::Duration;

pub const SUGGESTIONS: &[(&str, &str, &str)] = &[
    (
        "Clash",
        "Magazines · Album reviews",
        "https://www.clashmusic.com/reviews/feed/",
    ),
    (
        "Pitchfork",
        "Magazines · Album reviews",
        "https://pitchfork.com/feed/feed-album-reviews/rss",
    ),
    (
        "Stereogum",
        "Blogs · New music",
        "https://www.stereogum.com/feed/",
    ),
    (
        "Aquarium Drunkard",
        "Blogs · Eclectic discoveries",
        "https://aquariumdrunkard.com/feed/",
    ),
    (
        "BrooklynVegan",
        "Blogs · Indie and live music",
        "https://www.brooklynvegan.com/feed/",
    ),
    (
        "Gorilla vs. Bear",
        "Blogs · Independent music",
        "https://www.gorillavsbear.net/feed/",
    ),
    (
        "PopMatters",
        "Magazines · Reviews",
        "https://www.popmatters.com/category/music-reviews/feed",
    ),
    (
        "Bandcamp Daily",
        "Magazines · Independent artists",
        "https://daily.bandcamp.com/feed",
    ),
    (
        "The Bluegrass Situation",
        "Magazines · Roots and folk",
        "https://thebluegrasssituation.com/feed/",
    ),
    (
        "Stones Throw",
        "Labels · Hip-hop and soul",
        "https://www.stonesthrow.com/feed/",
    ),
];

pub fn url(raw: &str) -> Result<Url, String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > 2048 {
        return Err("Enter a website or feed address.".into());
    }
    let raw = if raw.contains("://") {
        raw.to_owned()
    } else {
        format!("https://{raw}")
    };
    let mut u = Url::parse(&raw).map_err(|_| "Check the website address.")?;
    let host = u.host_str().unwrap_or("").trim_end_matches('.');
    if u.scheme() != "https"
        || u.port().is_some()
        || !u.username().is_empty()
        || u.password().is_some()
        || u.domain().is_none()
        || !host.contains('.')
        || [".local", ".localhost", ".internal", ".home", ".lan"]
            .iter()
            .any(|suffix| host.ends_with(suffix))
    {
        return Err("Use a public HTTPS website or feed without embedded credentials.".into());
    }
    u.set_fragment(None);
    Ok(u)
}

fn public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            let [a, b, _, _] = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_documentation()
                || a == 0
                || a >= 224
                || a == 100 && (64..128).contains(&b)
                || a == 198 && (18..=19).contains(&b)
                || a == 192 && b == 0)
        }
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            a & 0xe000 == 0x2000 && a != 0x2002 && !(a == 0x2001 && (b == 0xdb8 || b < 0x200))
        }
    }
}

pub async fn get(url_in: &str, limit: usize) -> Result<(Url, String), String> {
    let mut current = url(url_in)?;
    for _ in 0..5 {
        let host = current.host_str().ok_or("Invalid host.")?;
        let addrs =
            tokio::time::timeout(Duration::from_secs(5), tokio::net::lookup_host((host, 443)))
                .await
                .map_err(|_| "DNS lookup timed out.")?
                .map_err(|_| "Could not find that website.")?
                .filter(|addr| public(addr.ip()))
                .take(12)
                .collect::<Vec<_>>();
        if addrs.is_empty() {
            return Err("The website has no public address.".into());
        }
        // Pin this connection to the addresses checked above. Revalidate all redirects.
        let client = reqwest::Client::builder()
            .no_proxy()
            .https_only(true)
            .user_agent(concat!(
                "Soundjam/",
                env!("CARGO_PKG_VERSION"),
                " ( https://github.com/stfj/soundjam )"
            ))
            .timeout(Duration::from_secs(12))
            .redirect(reqwest::redirect::Policy::none())
            .resolve_to_addrs(host, &addrs)
            .build()
            .map_err(|_| "Could not start the connection.")?;
        let mut response = client
            .get(current.clone())
            .send()
            .await
            .map_err(|_| "Could not connect to the website.")?;
        if response.status().is_redirection() {
            let next = response
                .headers()
                .get("location")
                .and_then(|h| h.to_str().ok())
                .and_then(|s| current.join(s).ok())
                .ok_or("Invalid redirect.")?;
            current = url(next.as_str())?;
            continue;
        }
        if !response.status().is_success() {
            return Err(format!("{} returned {}.", host, response.status()));
        }
        if response
            .content_length()
            .is_some_and(|size| size > limit as u64)
        {
            return Err("Response too large.".into());
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "Interrupted download.")?
        {
            if bytes.len() + chunk.len() > limit {
                return Err("Response too large.".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        return Ok((current, String::from_utf8_lossy(&bytes).into_owned()));
    }
    Err("Too many redirects.".into())
}

fn plain(html: &str, limit: usize) -> String {
    let doc = Document::fragment(html);
    let text = doc.root().text();
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(limit)
        .collect()
}

fn child<'a>(item: roxmltree::Node<'a, '_>, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| {
        item.children()
            .find(|c| c.is_element() && c.tag_name().name() == *key)
            .and_then(|n| n.text())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    })
}
fn safe_link(base: &Url, value: &str) -> Option<String> {
    let link = base.join(value).ok()?;
    url(link.as_str()).ok().map(Into::into)
}
fn discover(base: &Url, html: &str) -> Option<String> {
    let doc = Document::from(html);
    for tag in doc.select("link[rel~=alternate][href]").iter() {
        let kind = tag.attr("type").unwrap_or_default().to_ascii_lowercase();
        if (kind.contains("rss") || kind.contains("atom") || kind.contains("application/xml"))
            && !tag
                .attr("title")
                .unwrap_or_default()
                .to_lowercase()
                .contains("comments")
        {
            if let Some(link) = tag.attr("href").and_then(|s| safe_link(base, &s)) {
                return Some(link);
            }
        }
    }
    if base.host_str()?.ends_with(".substack.com") {
        return safe_link(base, "/feed");
    }
    None
}

fn clean(s: &str) -> String {
    s.trim_matches(|c: char| c.is_whitespace() || "\"'“”‘’«»".contains(c))
        .trim()
        .to_string()
}
fn named(artist: &str, title: &str) -> Option<(String, String)> {
    let artist = clean(artist);
    let title = clean(title);
    let invalid = |s: &str| {
        s.is_empty() || s.len() > 120 || s.split_whitespace().count() > 13 || s.contains("://")
    };
    if invalid(&artist) || invalid(&title) {
        return None;
    }
    let title_lower = title.to_lowercase();
    if [
        "interview",
        "weekly roundup",
        "live at ",
        "podcast",
        "the aquarium drunkard",
        "on tour",
        "vinyl roundup",
        "tour dates",
    ]
    .iter()
    .any(|s| title_lower.starts_with(s))
    {
        return None;
    }
    Some((artist, title))
}

fn guess(headline: &str, link: &str) -> Option<(String, String)> {
    let mut text = headline;
    for p in [
        "Album Review: ",
        "Album review: ",
        "Review: ",
        "REVIEW: ",
        "Track Review: ",
        "Premiere: ",
        "New Music: ",
        "Listen: ",
        "Stream: ",
        "new ",
    ] {
        if let Some(s) = text.strip_prefix(p) {
            text = s;
        }
    }
    for suffix in [
        " | Album Review",
        " Album Review",
        " review",
        " (Album Review)",
        " [Album Review]",
    ] {
        if let Some(s) = text.strip_suffix(suffix) {
            text = s;
        }
    }
    if let Some((_, slug)) = link.split_once("/reviews/albums/") {
        let slug = slug.trim_matches('/').split(['?', '#']).next()?;
        let title = super::norm(text);
        for (at, _) in slug.match_indices('-') {
            if super::norm(&slug[at + 1..]) == title {
                let artist = slug[..at]
                    .split('-')
                    .map(|s| {
                        let mut chars = s.chars();
                        chars
                            .next()
                            .map(|c| c.to_uppercase().to_string() + chars.as_str())
                            .unwrap_or_default()
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                return named(&artist, text);
            }
        }
    }
    for marker in [
        " Announce New Album ",
        " Announces New Album ",
        " Reveal New Album ",
        " Announces Debut Album ",
        " Share New Song ",
        " Shares New Song ",
        " Shares New Single ",
        " Share New Single ",
        " Announce New EP ",
        " Announces New EP ",
        " Releases New Album ",
        " Drops New Single ",
    ] {
        if let Some((a, t)) = text.split_once(marker) {
            return named(a, t.split([',', ';']).next()?);
        }
    }
    for sep in [" :: ", " – ", " — ", " - ", ": ", " • "] {
        if let Some((a, t)) = text.split_once(sep) {
            if matches!(
                a.to_lowercase().as_str(),
                "interview"
                    | "premiere"
                    | "new music"
                    | "news"
                    | "exclusive"
                    | "watch"
                    | "tour news"
                    | "basic folk"
                    | "the working songwriter"
                    | "the aquarium drunkard show"
                    | "track by track"
            ) {
                return None;
            }
            return named(a, t.split(" (Feat.").next().unwrap_or(t));
        }
    }
    if let Some((t, a)) = text.split_once(" by ") {
        return named(a, t);
    }
    None
}

fn apple(link: &Url) -> Option<String> {
    if link.host_str()? != "music.apple.com" {
        return None;
    }
    let path: Vec<_> = link.path_segments()?.filter(|s| !s.is_empty()).collect();
    let id = path.last()?;
    (path.contains(&"album") && id.len() <= 18 && id.bytes().all(|b| b.is_ascii_digit()))
        .then(|| id.to_string())
}

pub(super) fn parse(base: &Url, xml: &str) -> Result<(String, Vec<Record>), String> {
    let options = roxmltree::ParsingOptions {
        nodes_limit: 65_536,
        ..Default::default()
    };
    let doc = roxmltree::Document::parse_with_options(xml, options)
        .map_err(|_| "Couldn’t read this RSS or Atom feed.")?;
    let root = doc.root_element();
    if !matches!(root.tag_name().name(), "feed" | "rss" | "RDF") {
        return Err("No RSS or Atom feed found.".into());
    }
    let channel = root
        .children()
        .find(|n| n.has_tag_name("channel"))
        .unwrap_or(root);
    let name = plain(
        child(channel, &["title"]).unwrap_or(base.host_str().unwrap_or("Website")),
        68,
    );
    let mut records = Vec::new();
    for item in root
        .descendants()
        .filter(|n| n.is_element() && matches!(n.tag_name().name(), "item" | "entry"))
        .take(50)
    {
        let title = plain(child(item, &["title"]).unwrap_or(""), 240);
        let Some(link) = item
            .children()
            .filter(|n| {
                n.has_tag_name("link") && n.attribute("rel").unwrap_or("alternate") == "alternate"
            })
            .filter_map(|n| n.attribute("href").or_else(|| n.text()))
            .find_map(|s| safe_link(base, s))
        else {
            continue;
        };
        let when = child(item, &["pubDate", "published", "date", "updated"])
            .and_then(|t| {
                DateTime::parse_from_rfc2822(t)
                    .or_else(|_| DateTime::parse_from_rfc3339(t))
                    .ok()
            })
            .map(|d| d.timestamp())
            .unwrap_or(0);
        let html = child(item, &["encoded", "content", "description", "summary"]).unwrap_or("");
        let mut end = html.len().min(64 * 1024);
        while !html.is_char_boundary(end) {
            end -= 1;
        }
        let html = &html[..end];
        let mut mention = Mention {
            source: base.to_string(),
            link: link.clone(),
            headline: title.clone(),
            published: when,
            excerpt: plain(html, 650),
            links: vec![],
        };
        let content = Document::fragment(html);
        let by_title = guess(&title, &link);
        let mut ids = Vec::new();
        for href in content
            .select("a[href]")
            .iter()
            .filter_map(|e| e.attr("href"))
            .map(|s| s.to_string())
            .chain(std::iter::once(link.clone()))
        {
            let Some(dest) = base.join(&href).ok().and_then(|u| url(u.as_str()).ok()) else {
                continue;
            };
            if let Some(id) = apple(&dest) {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            } else if mention.links.len() < 12
                && (dest.path().contains("/album/")
                    || dest.path().contains("/albums/")
                    || dest.path().contains("/release/")
                    || dest.path() == "/playlist" && dest.host_str() == Some("music.youtube.com"))
            {
                let address = dest.to_string();
                if !mention.links.contains(&address) {
                    mention.links.push(address);
                }
            }
            if ids.len() >= 8 {
                break;
            }
        }
        if ids.is_empty() {
            if let Some((artist, album)) = by_title {
                records.push(Record::new(artist, album, None, mention));
            } else {
                // Roundups and newsletters often put each record in a heading.
                let mut headings = Vec::new();
                for section in content
                    .select("h2, h3, h4, p > strong:first-child")
                    .iter()
                    .take(30)
                {
                    let text = section.text();
                    if ![" – ", " — ", " - ", " :: "]
                        .iter()
                        .any(|s| text.contains(s))
                    {
                        continue;
                    }
                    if let Some(pair) = guess(text.trim(), "") {
                        if !headings.contains(&pair) {
                            headings.push(pair);
                        }
                    }
                    if headings.len() >= 8 {
                        break;
                    }
                }
                if headings.len() > 1 {
                    mention.links.clear();
                }
                for (artist, album) in headings {
                    records.push(Record::new(artist, album, None, mention.clone()));
                }
            }
        } else {
            if ids.len() > 1 {
                mention.links.clear();
            }
            for id in &ids {
                let (artist, album) = by_title
                    .clone()
                    .filter(|_| ids.len() == 1)
                    .unwrap_or_else(|| ("".to_owned(), title.clone()));
                records.push(Record::new(
                    artist,
                    album,
                    Some(id.clone()),
                    mention.clone(),
                ));
            }
        }
    }
    Ok((name, records))
}

pub async fn fetch(source: Source) -> Result<(Source, Vec<Record>), String> {
    let (mut base, mut xml) = get(&source.url, 4 * 1024 * 1024).await?;
    if let Some(link) = ({
        let lower = xml
            .trim_start()
            .chars()
            .take(300)
            .collect::<String>()
            .to_ascii_lowercase();
        lower.contains("<html") || lower.contains("<!doctype html")
    })
    .then(|| discover(&base, &xml))
    .flatten()
    {
        (base, xml) = get(&link, 4 * 1024 * 1024).await?;
    }
    let (title, mut records) = parse(&base, &xml)?;
    let source = Source {
        name: if source.name.is_empty() {
            title
        } else {
            source.name
        },
        url: base.to_string(),
        last: chrono::Utc::now().timestamp(),
        changed: source.changed,
    };
    for r in &mut records {
        r.mentions[0].source.clone_from(&source.url);
    }
    Ok((source, records))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_public_web_addresses() {
        assert_eq!(
            url("music.example.com/#x").unwrap().as_str(),
            "https://music.example.com/"
        );
        for addr in [
            "file:///etc/hosts",
            "https://foo:pass@example.org/",
            "http://example.org",
            "localhost",
            "127.1",
            "https://[::1]",
            "home.local",
            "example.org:3000",
            "0x7f000001",
        ] {
            assert!(url(addr).is_err(), "{addr}");
        }
        for addr in [
            "169.254.169.254",
            "127.0.0.1",
            "192.168.2.3",
            "::ffff:127.0.0.1",
            "::1",
            "fd00::1",
            "100.64.0.1",
            "fe80::1",
        ] {
            assert!(!public(addr.parse().unwrap()));
        }
        assert!(public("8.8.8.8".parse().unwrap()));
    }
    #[test]
    fn discovers_and_reads_atom() {
        let base = url("music.example.com").unwrap();
        let feed = discover(
            &base,
            r#"<link rel="alternate" href="/rss" type="application/atom+xml">"#,
        )
        .unwrap();
        assert_eq!(feed, "https://music.example.com/rss");
        let (title,items)=parse(&base,r#"<feed xmlns="http://www.w3.org/2005/Atom"><title>Weekly</title>
         <entry><link rel="self" href="ignore"/><link href="/review"/><title>A &amp; B — Étoile</title>
         <updated>2025-08-12T05:10:08Z</updated><summary>&lt;p&gt;An album&lt;/p&gt;</summary></entry>
         <entry><title>Artist – Skip</title><link href="file:///no"/></entry></feed>"#).unwrap();
        assert_eq!(title, "Weekly");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].artist, "A & B");
        assert_eq!(items[0].title, "Étoile");
        let m = &items[0].mentions[0];
        assert_eq!(m.link, "https://music.example.com/review");
        assert_eq!(m.excerpt, "An album");
        assert!(m.published > 0);
    }
    #[test]
    fn newsletter_headings_and_album_links() {
        let (_,records)=parse(&url("writer.example.com").unwrap(),r#"<rss><channel><item><title>My picks</title><link>https://writer.example.com/post</link>
        <description><![CDATA[<h2>Artist — Record</h2><a href="https://open.spotify.com/album/abc">Album</a>]]></description></item></channel></rss>"#).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].title, "Record");
        assert_eq!(
            super::super::catalog::service_link("Spotify", &records[0], None),
            "https://open.spotify.com/album/abc"
        );
    }

    #[test]
    fn reads_rss_with_multiple_catalog_links() {
        let (_,records)=parse(&url("writer.example.com").unwrap(),r#"<rss><channel><title>Journal</title><item><title>Records of the week</title><link>https://writer.example.com/this-week</link>
        <description><![CDATA[<a href="https://music.apple.com/us/album/a/123?i=777">First</a>
        <a href="https://music.apple.com/album/123">Again</a>
        <a href="https://music.apple.com/gb/album/b/456">Second</a>]]></description></item></channel></rss>"#).unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[1].apple_id.as_deref(), Some("456"));
        assert_eq!(
            guess(
                "Lunar Sea",
                "https://example.com/reviews/albums/test-artist-lunar-sea/"
            ),
            Some(("Test Artist".into(), "Lunar Sea".into()))
        );
    }
    #[tokio::test]
    #[ignore = "opt-in public metadata and RSS requests, no account or audio"]
    async fn live_discovery() {
        let (_, records) = fetch(Source {
            url: SUGGESTIONS[0].2.into(),
            ..Default::default()
        })
        .await
        .unwrap();
        assert!(!records.is_empty());
        eprintln!("{} release candidates", records.len());
        let r = Record::new(
            "Miles Davis".into(),
            "Kind of Blue".into(),
            None,
            Mention::default(),
        );
        let a = super::super::catalog::resolve(&r, "us").await;
        let c = super::super::catalog::credits(&r).await;
        eprintln!(
            "Album: {:?}, credits: {:?}",
            a.as_ref().map(|a| &a.id),
            c.as_ref().map(|n| n.credits.len())
        );
        let a = a.unwrap();
        let tracks = super::super::catalog::tracklist(&a.id, "us").await.unwrap();
        assert!(!tracks.is_empty());
        let artist = super::super::catalog::performers(&tracks)[0];
        let related = super::super::catalog::other_releases(artist, "us")
            .await
            .unwrap();
        eprintln!(
            "{} tracks, {} related releases from Apple",
            tracks.len(),
            related.len()
        );
        match c {
            Ok(notes) => assert!(!notes.credits.is_empty()),
            Err(e) if e.contains("503 Service Unavailable") => {
                eprintln!("MusicBrainz busy, verified artist fallback")
            }
            Err(e) => panic!("{e}"),
        }
    }
}
