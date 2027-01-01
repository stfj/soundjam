//! Only local matches and tracks returned by the user's own music service
//! reach the audio engine. A shared record never supplies a file or stream URL.
use super::*;
use futures_util::{stream, StreamExt};

fn same(t: &Track, s: &Song) -> bool {
    if t.info.unavailable {
        return false;
    }
    if let Some(id) = s.catalog.as_deref() {
        if numeric(t.id.as_str()) {
            return t.id.as_str() == id;
        }
    }
    !s.artist.is_empty()
        && t.artist.trim().to_lowercase() == s.artist.to_lowercase()
        && t.title.trim().to_lowercase() == s.title.to_lowercase()
        && (s.album.is_empty() || t.album.trim().to_lowercase() == s.album.to_lowercase())
}

impl App {
    pub(super) fn listen_shared(&mut self, play: bool) -> Task<Message> {
        let f = &mut self.friends;
        let Page::Thread(id) = &f.page else {
            return Task::none();
        };
        let Some(m) = f.entries.get(id).and_then(|e| e.post.music.as_ref()) else {
            return Task::none();
        };
        if f.matching || m.songs.is_empty() {
            return Task::none();
        }
        if play && !f.tracks.is_empty() {
            return Task::done(Message::PlayTracks {
                tracks: f.tracks.clone(),
                start: 0,
            });
        }
        f.match_id += 1;
        let epoch = f.match_id;
        f.matching = true;
        let (tx, cancelled) = oneshot::channel();
        f.cancel_match = Some(tx);
        f.error.clear();
        let mut wanted = BTreeMap::new();
        for s in &m.songs {
            wanted
                .entry(s.title.to_lowercase())
                .or_insert_with(Vec::new);
        }
        for t in self
            .library
            .tracks
            .iter()
            .chain(&self.favourites)
            .chain(&self.played)
        {
            if let Some(items) = wanted.get_mut(&t.title.trim().to_lowercase()) {
                items.push(t);
            }
        }
        let batch = m
            .songs
            .iter()
            .map(|s| {
                let local = wanted
                    .get(&s.title.to_lowercase())
                    .and_then(|items| items.iter().find(|t| same(t, s)))
                    .map(|t| (*t).clone());
                (s.clone(), local)
            })
            .collect::<Vec<_>>();
        let catalog = self
            .services
            .apple
            .read()
            .as_ref()
            .map(|_| self.services.catalog.clone_refs());
        Task::perform(
            async move {
                let catalog = &catalog;
                let search = |(s, matched): (Song, Option<Track>)| async move {
                    if matched.is_some() {
                        return matched;
                    }
                    let query = format!("{} {}", s.title, s.artist);
                    let request = catalog.as_ref()?.search_catalogue(&query, 15);
                    let results = tokio::time::timeout(Duration::from_secs(9), request)
                        .await
                        .ok()?
                        .ok()?;
                    results.tracks.into_iter().find(|t| same(t, &s))
                };
                let tracks = stream::iter(batch)
                    .map(search)
                    .buffered(3)
                    .filter_map(std::future::ready)
                    .collect();
                tokio::select! {
                    biased;
                    _ = cancelled => Vec::new(),
                    result = tracks => result,
                }
            },
            move |tracks| msg(Action::Matched(epoch, play, tracks)),
        )
    }
}
