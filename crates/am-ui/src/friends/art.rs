//! The covers of what friends shared. A shared record carries no picture, so
//! each one is looked up by the Apple Music reference it came with: among the
//! songs of the library first, then in the catalog. Titles and artists are
//! never sent for this, and a share without a reference keeps a plain tile.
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
}

impl App {
    /// Looks the cover of `thread` up, once. Until the answer comes, and when
    /// there is none, the share keeps its plain tile. Covers are not kept from
    /// one launch to the next.
    pub(super) fn find_cover(&mut self, thread: String) -> Task<Message> {
        let f = &mut self.friends;
        if !f.wants_cover(&thread) {
            return Task::none();
        }
        f.covers.insert(thread.clone(), None);
        let shared = f.entries.get(&thread).and_then(|e| e.post.music.as_ref());
        let Some(lookup) = shared.and_then(Music::lookup) else {
            return Task::none();
        };
        let tracks = &self.library.tracks;
        let local = match &lookup {
            Lookup::Song(id) => tracks.iter().find(|t| t.id.as_str() == id),
            Lookup::Album(id) => tracks.iter().find(|t| {
                t.album_id
                    .as_ref()
                    .is_some_and(|album| album.as_str() == id)
            }),
            Lookup::Playlist(_) => None,
        };
        if let Some(cover) = local.and_then(|t| t.artwork.clone()) {
            f.covers.insert(thread, Some(cover));
            return Task::none();
        }
        let Some(apple) = self.services.apple.read().clone() else {
            return Task::none();
        };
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
    fn a_cover_is_looked_up_by_reference_and_never_by_name() {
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
