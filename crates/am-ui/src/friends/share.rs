//! Build a draft from the clicked item, independently of the current detail page.
//! Only public catalog IDs or ordered song metadata may leave this Mac.
use super::{msg, numeric, Action, Kind, Music, Page, MAX_SONGS};
use crate::{collections, discovery, App, Message, Screen, Task};
use am_applemusic::link::{is_catalog_playlist, AppleLink};
use std::time::Duration;

#[derive(Debug, Clone)]
pub enum Source {
    Album(String, String, String),
    Playlist(String, String),
    Blog(Box<discovery::Record>),
}

impl Action {
    pub fn album(id: &str, title: &str, artist: &str) -> Self {
        if numeric(id) {
            Self::Share(Music::collection(
                Kind::Album,
                title,
                artist,
                Some(id.into()),
                &[],
            ))
        } else {
            Self::Prepare(Source::Album(id.into(), title.into(), artist.into()))
        }
    }

    pub fn playlist(id: &str, title: &str) -> Self {
        if is_catalog_playlist(id) {
            Self::Share(Music::collection(
                Kind::Playlist,
                title,
                "",
                Some(id.into()),
                &[],
            ))
        } else {
            Self::Prepare(Source::Playlist(id.into(), title.into()))
        }
    }

    pub fn blog_song(record: &discovery::Record, song: &discovery::catalog::Song) -> Self {
        let artist = song
            .artist
            .as_ref()
            .map_or(&record.artist, |credit| &credit.name);
        Self::Share(Music::from_song(super::Song {
            title: super::text(&song.name, 220),
            artist: super::text(artist, 220),
            album: super::text(&record.title, 220),
            catalog: numeric(&song.id).then(|| song.id.clone()),
        }))
    }

    pub fn blog(record: &discovery::Record) -> Self {
        if let Some(id) = record.apple_id.as_deref().filter(|id| numeric(id)) {
            Self::album(id, &record.title, &record.artist)
        } else {
            Self::Prepare(Source::Blog(Box::new(record.clone())))
        }
    }
}

pub(crate) fn album_link(album: &am_core::Album) -> Option<String> {
    match AppleLink::parse(album.about.url.as_deref()?)? {
        AppleLink::Album { id, song: None } if numeric(&id) => Some(id),
        _ => None,
    }
}

impl App {
    pub(super) fn prepare_share(&mut self, source: Source) -> Task<Message> {
        if let Source::Playlist(id, title) = &source {
            if let Some(public) = self
                .playlists
                .iter()
                .find(|p| p.id.as_str() == id)
                .and_then(|p| p.share_id.as_deref())
                .filter(|id| is_catalog_playlist(id))
            {
                let share = Action::playlist(public, title);
                return self.update_friends(share);
            }
        }
        let db = self.db();
        let catalog = self.services.catalog.clone_refs();
        let country = self.services.storefront.lock().0.clone();
        let saved = match &source {
            Source::Album(id, ..) => self.library.saved_album(id),
            _ => None,
        };
        let load = async move {
            let music = match source {
                Source::Playlist(id, title) => {
                    if let Some(row) = collections::local_playlist_row(&id) {
                        let rows = db.playlist_items(row).await.map_err(|e| e.to_string())?;
                        let count = rows.len();
                        if count > MAX_SONGS {
                            return Err("Choose a playlist with up to 300 songs.".into());
                        }
                        let songs =
                            collections::resolve(&db, rows.into_iter().map(|(_, id)| id)).await?;
                        if songs.len() != count {
                            return Err("Some playlist songs are missing from this Mac.".into());
                        }
                        Music::collection(Kind::Playlist, &title, "", None, &songs)
                    } else {
                        let (list, songs) = catalog
                            .apple_playlist(&id)
                            .await
                            .map_err(|_| "Couldn’t load this playlist from Apple Music.")?;
                        let public = list.share_id.filter(|id| is_catalog_playlist(id));
                        Music::collection(Kind::Playlist, &list.name, "", public, &songs)
                    }
                }
                Source::Album(id, title, artist) => {
                    if let Some(name) = id.strip_prefix("local:") {
                        let songs = catalog
                            .local_album_tracks(name)
                            .await
                            .map_err(|e| e.to_string())?;
                        Music::collection(Kind::Album, &title, &artist, None, &songs)
                    } else {
                        let (album, songs) = match catalog.apple_album(&id).await {
                            Ok(data) => data,
                            Err(_) => saved.ok_or("Couldn’t load this album from Apple Music.")?,
                        };
                        Music::collection(
                            Kind::Album,
                            &album.title,
                            &album.artist,
                            album_link(&album),
                            &songs,
                        )
                    }
                }
                Source::Blog(record) => {
                    let album = discovery::catalog::resolve(&record, &country).await?;
                    Music::collection(
                        Kind::Album,
                        &album.title,
                        &album.artist,
                        Some(album.id),
                        &[],
                    )
                }
            };
            if music.catalog.is_none() && music.songs.is_empty() {
                return Err("There are no songs to share in this collection.".into());
            }
            Ok(music)
        };

        let f = &mut self.friends;
        f.begin_share(None);
        let key = f.share_id;
        let prepare = Task::perform(
            async move {
                tokio::time::timeout(Duration::from_secs(45), load)
                    .await
                    .unwrap_or_else(|_| Err("Sharing timed out. Try again.".into()))
            },
            move |result| msg(Action::Prepared(key, result)),
        );
        Task::batch([self.navigate(Screen::Friends), prepare])
    }

    pub(super) fn share_smart(&mut self, id: u64) -> Task<Message> {
        let Some(list) = self.smart.lists.iter().find(|p| p.id == id) else {
            return Task::none();
        };
        let mut matches = crate::smart_playlists::Matches::default();
        let (order, _) = matches.rows(self, &list.rules);
        let tracks = crate::smart_playlists::queue(self, &order[..order.len().min(MAX_SONGS + 1)]);
        let music = Music::collection(Kind::Playlist, &list.name, "", None, &tracks);
        self.update_friends(Action::Share(music))
    }
}

impl super::Friends {
    pub(super) fn begin_share(&mut self, music: Option<Music>) {
        self.page(Page::Compose);
        self.share_id += 1;
        self.preparing = music.is_none();
        self.draft = music;
        self.pending = None;
        self.note.clear();
        self.error.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glass::preview_tests::{services, track};

    #[tokio::test]
    async fn local_playlist_keeps_order_and_late_results_never_replace_another_share() {
        let services = services().await;
        let (mut app, _) = App::new(services.clone());
        let row = app
            .db()
            .create_playlist_with_tracks("Local", None, "", &[track(2), track(1), track(2)])
            .await
            .unwrap();
        let id = crate::local_playlist_id(row);
        let (tx, mut messages) = tokio::sync::mpsc::unbounded_channel();
        app.update_friends(Action::playlist(&id, "Local")).spawn(tx);
        assert!(app.friends.preparing);
        while let Some(message) = messages.recv().await {
            if let Message::Friends(a) = message {
                let _ = app.update_friends(*a);
            }
        }
        let f = &app.friends;
        let draft = f.draft.as_ref().unwrap_or_else(|| panic!("{}", f.error));
        assert_eq!(f.page, Page::Compose);
        assert_eq!(draft.catalog, None);
        assert_eq!(
            draft
                .songs
                .iter()
                .map(|s| s.title.as_str())
                .collect::<Vec<_>>(),
            ["Afterglow", "Blue Hour", "Afterglow"]
        );
        assert!(draft.songs.iter().all(|s| s.catalog.is_none()));
        let late = draft.clone();
        let _ = app.update_friends(Action::playlist(&id, "Local"));
        let key = app.friends.share_id;
        let _ = app.update_friends(Action::album("123", "New", "Artist"));
        let _ = app.update_friends(Action::Prepared(key, Ok(late)));
        let draft = app.friends.draft.as_ref().unwrap();
        assert_eq!(draft.catalog.as_deref(), Some("123"));
        assert!(draft.songs.is_empty());
        services.engine.shutdown();
    }
}
