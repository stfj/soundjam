//! Shared posts carry no trusted picture. Only Apple Music references can
//! trigger a catalog lookup here. For songs from other clients, use local
//! metadata or the result of a match the listener requested.
use super::*;
use am_core::Artwork;

/// What the cover of a share is looked up by.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Lookup {
    Album(String),
    Playlist(String),
    Song(String),
}

impl Music {
    /// The reference of the share itself, or of its first song that has one.
    fn lookup(&self) -> Option<Lookup> {
        match (self.kind, &self.catalog) {
            (Kind::Album, Some(id)) => Some(Lookup::Album(id.clone())),
            (Kind::Playlist, Some(id)) => Some(Lookup::Playlist(id.clone())),
            (Kind::Song, Some(id)) => Some(Lookup::Song(id.clone())),
            _ => self
                .songs
                .iter()
                .find_map(|s| s.catalog.clone())
                .map(Lookup::Song),
        }
    }
}

impl Friends {
    /// The cover of the share that opens `thread`, once it has been found.
    pub fn cover(&self, thread: &str) -> Option<&Artwork> {
        self.covers.get(thread).and_then(Option::as_ref)
    }

    /// Whether the cover of `thread` has still to be asked for.
    pub fn wants_cover(&self, thread: &str) -> bool {
        !self.covers.contains_key(thread)
    }

    /// Keep the actual match even after leaving the thread. A share from a
    /// different client may lack both the album name and catalog identifiers.
    pub(super) fn remember_song(&mut self, thread: String, track: &Track) {
        if let Some(art) = &track.artwork {
            self.covers.insert(thread.clone(), Some(art.clone()));
        }
        self.matched_songs.insert(thread, track.clone());
    }

    /// The match may finish before the thread is drawn or after a previous
    /// lookup found nothing. Keep an album or playlist's own cover if present.
    pub(super) fn matched_cover(&mut self, tracks: &[Track]) {
        let Page::Thread(id) = &self.page else { return };
        if let Some(track) = tracks.first().filter(|_| self.shared_song(id).is_some()) {
            self.remember_song(id.clone(), track);
            return;
        }
        if let Some(art) = tracks.iter().find_map(|t| t.artwork.as_ref()) {
            self.covers
                .entry(id.clone())
                .or_default()
                .get_or_insert_with(|| art.clone());
        }
    }
}

impl App {
    /// Ask once per thread. An explicit match can fill a missing cover later.
    pub(super) fn find_cover(&mut self, thread: String) -> Task<Message> {
        let f = &mut self.friends;
        if !f.wants_cover(&thread) {
            return Task::none();
        }
        let Some(shared) = f.entries.get(&thread).and_then(|e| e.post.music.as_ref()) else {
            return Task::none();
        };
        let lookup = shared.lookup();
        let tracks = self
            .library
            .tracks
            .iter()
            .chain(&self.favourites)
            .chain(&self.played)
            .chain(&self.now)
            .chain(&self.queue);
        let single = shared.kind == Kind::Song;
        let mut tracks = tracks.filter(|t| single || t.artwork.is_some());
        let local = match (&lookup, shared.kind, shared.songs.as_slice()) {
            (Some(Lookup::Song(id)), ..) => tracks.find(|t| t.id.as_str() == id),
            (Some(Lookup::Album(id)), ..) => tracks.find(|t| {
                t.album_id
                    .as_ref()
                    .is_some_and(|album| album.as_str() == id)
            }),
            (None, Kind::Song, [song]) => tracks.find(|t| playback::same(t, song)),
            _ => None,
        };
        f.covers
            .insert(thread.clone(), local.and_then(|t| t.artwork.clone()));
        if let Some(track) = local.filter(|_| single) {
            f.remember_song(thread.clone(), track);
        }
        let Some(lookup) = lookup.filter(|_| f.cover(&thread).is_none()) else {
            return Task::none();
        };
        let Some(apple) = self.services.apple.read().clone() else {
            return Task::none();
        };
        if let (true, Lookup::Song(id)) = (single, &lookup) {
            let id = id.clone();
            return Task::perform(
                async move {
                    tokio::time::timeout(Duration::from_secs(12), apple.song(&id))
                        .await
                        .ok()?
                        .ok()
                        .map(|s| s.to_track())
                },
                move |track| match track {
                    Some(t) => msg(Action::SongDetails(thread, Box::new(t))),
                    None => msg(Action::Covered(thread, None)),
                },
            );
        }
        Task::perform(
            async move {
                let cover = async {
                    match lookup {
                        Lookup::Album(id) => apple.album(&id).await.ok()?.attributes.artwork,
                        Lookup::Playlist(id) => {
                            let playlist = apple.playlist_first_page(&id).await.ok()?;
                            playlist.attributes.artwork
                        }
                        Lookup::Song(id) => apple.song(&id).await.ok()?.attributes.artwork,
                    }
                };
                tokio::time::timeout(Duration::from_secs(12), cover)
                    .await
                    .ok()
                    .flatten()
                    .map(|cover| cover.to_artwork())
            },
            move |cover| msg(Action::Covered(thread, cover)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(catalog: Option<&str>) -> Song {
        Song {
            title: "Blue Hour".into(),
            artist: "Studio Aurora".into(),
            album: "Chromatic Studies".into(),
            catalog: catalog.map(Into::into),
        }
    }

    #[test]
    fn remote_cover_requests_only_use_catalog_references() {
        let album = Music {
            kind: Kind::Album,
            title: "Chromatic Studies".into(),
            by: "Studio Aurora".into(),
            catalog: Some("42".into()),
            songs: vec![],
        };
        assert_eq!(album.lookup(), Some(Lookup::Album("42".into())));
        let playlist = Music {
            kind: Kind::Playlist,
            catalog: Some("pl.u-example".into()),
            ..album.clone()
        };
        assert_eq!(
            playlist.lookup(),
            Some(Lookup::Playlist("pl.u-example".into()))
        );
        // A playlist of the account travels as its songs: the first one with
        // a reference lends its cover.
        let private = Music {
            kind: Kind::Playlist,
            catalog: None,
            songs: vec![song(None), song(Some("7")), song(Some("8"))],
            ..album.clone()
        };
        assert_eq!(private.lookup(), Some(Lookup::Song("7".into())));
        // Files of the computer have no reference, and nothing is asked.
        let files = Music {
            catalog: None,
            songs: vec![song(None)],
            ..album
        };
        assert_eq!(files.lookup(), None);
    }
}
