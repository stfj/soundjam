//! Favourites, listening history and local playlists.
//!
//! The database keeps only ids for these, so the metadata of every track that
//! enters one of them is stored next to it: an Apple track can then be listed
//! after a restart without asking the catalogue again.

mod history;
pub(crate) use history::History;

use crate::lang::{fill, tr};
use crate::library_lists::List;
use std::collections::HashMap;

use am_core::{Artwork, Track};
use am_db::{track_metadata_key, Db};
use rust_glass::icon::Icon;

use crate::{playlist_cover, App, Message, Screen, Task};

pub(crate) const KIND: &str = "track";
const PLAYLIST_PREFIX: &str = "db:";

/// What the collection pages show.
#[derive(Debug, Clone, Default)]
pub struct Collections {
    pub favourites: Vec<Track>,
    pub playlists: Vec<am_db::Playlist>,
    /// Cover of each local playlist: the first artwork among its tracks.
    pub covers: HashMap<i64, Artwork>,
}

/// A playlist being written, before it exists.
#[derive(Debug, Clone, Default)]
pub struct NewPlaylist {
    pub name: String,
    pub description: String,
    pub only_here: bool,
    /// The picture chosen for it; without one it shows those of its songs.
    pub cover: String,
    /// What the list of songs to choose from is narrowed to.
    pub search: String,
    pub songs: Vec<Track>,
    /// The folder of the account it goes in.
    pub folder: Option<String>,
}

#[derive(Debug, Clone)]
pub enum NewPlaylistMessage {
    Folder(Option<String>),
    Name(String),
    Description(String),
    OnlyHere(bool),
    Search(String),
    /// Puts a song in the playlist, or takes it away.
    Toggle(Box<Track>),
}

impl NewPlaylist {
    fn change(&mut self, change: NewPlaylistMessage) {
        match change {
            NewPlaylistMessage::Folder(folder) => self.folder = folder,
            NewPlaylistMessage::Name(name) => self.name = name,
            NewPlaylistMessage::Description(text) => self.description = text,
            NewPlaylistMessage::OnlyHere(only) => self.only_here = only,
            NewPlaylistMessage::Search(text) => self.search = text,
            NewPlaylistMessage::Toggle(track) => {
                let before = self.songs.len();
                self.songs.retain(|song| song.id != track.id);
                if self.songs.len() == before {
                    self.songs.push(*track);
                }
            }
        }
    }

    pub(crate) fn started(&self) -> bool {
        !self.name.is_empty()
            || !self.description.is_empty()
            || !self.cover.is_empty()
            || !self.songs.is_empty()
    }
}

#[derive(Debug, Clone)]
pub struct CreatedPlaylist {
    pub row: i64,
    pub name: String,
    /// `None` when it stays here; else whether it has songs to send, or why it
    /// is not on the account.
    pub apple: Option<Result<bool, String>>,
    /// Its id on the account and the picture to send there.
    pub cover: Option<(String, String)>,
    /// Its id on the account and the folder to put it in.
    pub folder: Option<(String, String)>,
}

/// The playlist id used by the interface for a local playlist row.
pub fn local_playlist_id(row: i64) -> String {
    format!("{PLAYLIST_PREFIX}{row}")
}

pub fn local_playlist_row(id: &str) -> Option<i64> {
    id.strip_prefix(PLAYLIST_PREFIX)?.parse().ok()
}

pub(crate) async fn remember(db: &Db, track: &Track) -> Result<(), String> {
    let json = serde_json::to_string(track).map_err(|e| e.to_string())?;
    db.set_kv(&track_metadata_key(&track.id.0), &json)
        .await
        .map_err(|e| e.to_string())
}

/// Tracks for `ids`, in order; ids without stored metadata are left out.
pub(crate) async fn resolve(
    db: &Db,
    ids: impl IntoIterator<Item = String>,
) -> Result<Vec<Track>, String> {
    db.cached_tracks(ids).await.map_err(|e| e.to_string())
}

pub(crate) async fn load(db: Db) -> Result<Box<Collections>, String> {
    let error = |e: am_db::DbError| e.to_string();
    let favourites = db.favourites(KIND).await.map_err(error)?;
    let playlists = db.playlists().await.map_err(error)?;
    let mut covers = HashMap::new();
    for playlist in &playlists {
        if let Some(cover) = playlist_cover::stored(&db, playlist.id).await {
            covers.insert(playlist.id, cover);
            continue;
        }
        // Stop at the first cover instead of decoding every song.
        for batch in playlist.items.chunks(32) {
            let ids: Vec<_> = batch.iter().map(|item| item.1.clone()).collect();
            if let Some(cover) = resolve(&db, ids)
                .await?
                .into_iter()
                .find_map(|track| track.artwork)
            {
                covers.insert(playlist.id, cover);
                break;
            }
        }
    }
    Ok(Box::new(Collections {
        favourites: resolve(&db, favourites).await?,
        playlists,
        covers,
    }))
}

fn radio_activity_container(
    station: Option<&crate::StationPlayback>,
) -> Option<am_applemusic::activity::ActivityContainer> {
    station.and_then(|station| {
        // The songs that go on by themselves count for their own albums: their
        // station is not one the user opened.
        let opened = station.seed.is_none();
        if opened && matches!(&station.source, crate::ContinuationSource::Station) {
            Some(am_applemusic::activity::ActivityContainer::Radio {
                id: station.id.clone(),
                hash: station.hash.clone(),
            })
        } else {
            None
        }
    })
}

/// The local row is committed before its cloud ID. An earlier read can finish
/// loading covers after the linked row was already shown. Carry only that ID
/// forward, never a missing row, its songs, or a match based on its name.
fn keep_playlist_links(
    previous: &[am_db::Playlist],
    incoming: &mut [am_db::Playlist],
    same_library: bool,
) {
    if !same_library || previous.is_empty() {
        return;
    }
    let mut indexed = None;
    for (index, row) in incoming.iter_mut().enumerate() {
        if row.apple_id.as_ref().is_some_and(|id| !id.is_empty()) {
            continue;
        }
        // Usually rows are in the same order. Index them only if they moved.
        let old = match previous.get(index) {
            Some(old) if old.id == row.id => Some(old),
            _ => indexed
                .get_or_insert_with(|| {
                    previous
                        .iter()
                        .map(|p| (p.id, p))
                        .collect::<HashMap<_, _>>()
                })
                .get(&row.id)
                .copied(),
        };
        if let Some(link) = old
            .and_then(|p| p.apple_id.as_ref())
            .filter(|id| !id.is_empty())
        {
            row.apple_id = Some(link.clone());
        }
    }
}

/// Only hide a local copy while its cloud row is actually in the sidebar.
fn index_visible_links(
    links: &mut HashMap<String, i64>,
    locals: &[am_db::Playlist],
    cloud: &[am_core::Playlist],
) {
    links.clear();
    if cloud.is_empty() || !locals.iter().any(|p| p.apple_id.is_some()) {
        return;
    }
    let visible: std::collections::HashSet<_> = cloud.iter().map(|p| p.id.as_str()).collect();
    for local in locals {
        if let Some(id) = local
            .apple_id
            .as_ref()
            .filter(|id| !id.is_empty() && visible.contains(id.as_str()))
        {
            links.insert(id.clone(), local.id);
        }
    }
}

impl App {
    /// Collections and the account sidebar can arrive in either order.
    /// Index links when the lists change, never during frame layout.
    pub(crate) fn refresh_playlist_links(&mut self) {
        index_visible_links(
            &mut self.playlist_links,
            &self.local_playlists,
            &self.playlists,
        );
    }

    pub(crate) fn visible_local_playlists(&self) -> impl Iterator<Item = &am_db::Playlist> + Clone {
        self.local_playlists.iter().filter(|p| {
            p.apple_id
                .as_ref()
                .and_then(|id| self.playlist_links.get(id))
                != Some(&p.id)
        })
    }

    pub(crate) fn linked_playlist(&self, id: &str) -> bool {
        self.playlist_links.contains_key(id)
            || local_playlist_row(id).is_some_and(|row| {
                self.local_playlists.iter().any(|p| {
                    p.id == row && p.apple_id.as_ref().is_some_and(|link| !link.is_empty())
                })
            })
    }

    pub(crate) fn showing_playlist(&self, id: &str) -> bool {
        let Screen::Playlist(current) = &self.screen else {
            return false;
        };
        current == id
            || local_playlist_row(current)
                .is_some_and(|row| self.playlist_links.get(id) == Some(&row))
    }

    pub(crate) fn listed_playlist_art<'a>(
        &'a self,
        p: &'a am_core::Playlist,
    ) -> Option<&'a Artwork> {
        if let Some(upload) = self.cover_uploads.get(p.id.as_str()) {
            return Some(&upload.preview);
        }
        p.artwork.as_ref().or_else(|| {
            self.playlist_links
                .get(p.id.as_str())
                .and_then(|row| self.local_covers.get(row))
        })
    }

    /// Whether a playlist of the account can hold this song.
    pub(crate) fn can_travel(&self, id: &str) -> bool {
        !am_catalog::is_local(id) || self.is_shared(id)
    }

    pub(crate) fn queue_to_playlist(&mut self) -> Task<Message> {
        // Match the editor's one selection per song. Keep any work already
        // in the form, including a chosen cover and custom order.
        let mut seen: std::collections::HashSet<_> = self
            .new_playlist
            .songs
            .iter()
            .map(|song| song.id.as_str())
            .collect();
        let mut queue = self.queue_songs().peekable();
        if queue.peek().is_none() {
            return Task::none();
        }
        let added: Vec<_> = queue
            .filter(|song| seen.insert(song.id.as_str()))
            .cloned()
            .collect();
        if added.iter().any(|song| !self.can_travel(song.id.as_str())) {
            self.new_playlist.only_here = true;
        }
        self.playlist_assistant.invalidate();
        self.new_playlist.songs.extend(added);
        self.new_playlist.search.clear();
        self.navigate(Screen::NewPlaylist)
    }

    /// Songs to start a playlist with: the ones that match the search, or what
    /// was played and liked last.
    pub(crate) fn new_playlist_choices(&self, limit: usize) -> Vec<&Track> {
        let form = &self.new_playlist;
        let share = !form.only_here && self.services.apple.read().is_some();
        let words = form.search.trim().to_lowercase();
        let mut seen = std::collections::HashSet::new();
        let chosen = form.songs.iter().filter(|_| words.is_empty());
        chosen
            .chain(&self.played)
            .chain(&self.favourites)
            .chain(&self.library.tracks)
            .filter(|track| !share || self.can_travel(&track.id.0))
            .filter(|track| {
                words.is_empty()
                    || track.title.to_lowercase().contains(&words)
                    || track.artist.to_lowercase().contains(&words)
            })
            .filter(|track| seen.insert(track.id.0.as_str()))
            .take(limit.max(if words.is_empty() {
                form.songs.len()
            } else {
                0
            }))
            .collect()
    }

    pub(crate) fn db(&self) -> Db {
        self.services.catalog.db().clone()
    }

    /// Reconciles a linked local playlist after its SQLite mutation has
    /// completed. Local-only playlists do not start a network task.
    pub(crate) fn sync_local_playlist(
        &self,
        playlist: i64,
        upload_id: Option<String>,
    ) -> Task<Message> {
        let catalog = self.services.catalog.clone_refs();
        let data_dir = self.services.paths.data_dir.clone();
        Task::perform(
            async move {
                let upload_directory = upload_id.as_deref().map(|_| data_dir.as_path());
                catalog
                    .sync_local_playlist_to_apple(playlist, upload_id.as_deref(), upload_directory)
                    .await
                    .map_err(|error| error.to_string())
            },
            move |result| Message::LocalPlaylistSynced { playlist, result },
        )
    }

    /// Adds a started track to the local history and, for Apple catalog
    /// tracks, publishes the same start event to MusicKit. The two tasks are
    /// independent: a telemetry failure must not hide the local history.
    pub(crate) fn record_play(&mut self, track: &Track, label: String) -> Task<Message> {
        // The radio is not a song: it has no place among the ones listened to.
        if am_applemusic::radio::is_radio(track.id.as_str()) {
            self.activity_started_at_ms = None;
            self.activity_container = None;
            return Task::none();
        }
        let receipt = if self.history_mode == crate::HistoryMode::Detailed {
            let Some(receipt) = self.listening_time.begin(track.id.as_str(), label) else {
                return Task::none();
            };
            self.listening_time.rate(self.effect_for(Some(track)).speed);
            Some(receipt)
        } else {
            None
        };
        let activity_track = track.clone();
        let radio_container = radio_activity_container(self.station.as_ref());
        let activity_container = radio_container.or_else(|| match &self.screen {
            // Only when it was started here: the next song of the queue may
            // begin while the page of another album is open.
            Screen::Album(id) if self.detail_tracks.iter().any(|t| t.id == track.id) => Some(
                am_applemusic::activity::ActivityContainer::Album(id.clone()),
            ),
            _ => track
                .album_id
                .as_ref()
                .map(|id| am_applemusic::activity::ActivityContainer::Album(id.0.clone())),
        });
        let started_at_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .min(u64::MAX as u128) as u64;
        self.activity_started_at_ms = Some(started_at_ms);
        self.activity_container = activity_container.clone();
        if let Some(am_applemusic::activity::ActivityContainer::Album(id)) = &activity_container {
            self.home.just_played(id, track);
        }
        let catalog = self.services.catalog.clone_refs();
        let local = if self.history_mode == crate::HistoryMode::Off {
            Task::none()
        } else {
            self.recent.record(self.db(), track.clone(), receipt)
        };
        let remote = Task::perform(
            async move {
                catalog
                    .apple_track_started(&activity_track, activity_container)
                    .await
                    .map_err(|error| error.to_string())
            },
            Message::PlayActivitySent,
        );
        Task::batch([local, remote])
    }

    /// Ends the current remote activity before a track transition. The local
    /// history is intentionally not changed here; only telemetry is best-effort.
    pub(crate) fn finish_activity(&mut self, end_reason_type: u8) -> Task<Message> {
        let Some(started_at_ms) = self.activity_started_at_ms.take() else {
            return Task::none();
        };
        let container = self.activity_container.take();
        let Some(track) = self.now.clone() else {
            return Task::none();
        };
        let position_ms = if end_reason_type == 7 {
            self.duration_ms.unwrap_or(self.position_ms)
        } else {
            self.position_ms
        };
        let catalog = self.services.catalog.clone_refs();
        Task::perform(
            async move {
                catalog
                    .apple_track_ended(
                        &track,
                        container,
                        0,
                        position_ms,
                        started_at_ms,
                        end_reason_type,
                    )
                    .await
                    .map_err(|error| error.to_string())
            },
            Message::PlayActivitySent,
        )
    }

    pub(crate) fn open_local_playlist(&mut self, row: i64) -> Task<Message> {
        let id = local_playlist_id(row);
        let db = self.db();
        let playlist = self.local_playlists.iter().find(|p| p.id == row);
        self.detail_title = playlist.map_or_else(|| tr("Playlist").into(), |p| p.name.clone());
        let result_id = id.clone();
        let load = Task::perform(
            async move {
                let items = db.playlist_items(row).await.map_err(|e| e.to_string())?;
                let tracks = resolve(&db, items.into_iter().map(|(_, id)| id)).await?;
                let stored = db
                    .playlists()
                    .await
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .find(|p| p.id == row);
                let (name, description) = stored.map_or_else(
                    || (tr("Playlist").to_string(), None),
                    |p| (p.name, p.description),
                );
                let cover = playlist_cover::stored(&db, row).await;
                Ok((
                    am_core::Playlist {
                        id: am_core::Id::new(local_playlist_id(row)),
                        name,
                        description,
                        artwork: cover
                            .or_else(|| tracks.first().and_then(|t: &Track| t.artwork.clone())),
                        track_count: u32::try_from(tracks.len()).ok(),
                        curator: None,
                        modified: None,
                        library_year: None,
                        copyright: None,
                        share_id: None,
                        editable: true,
                    },
                    tracks,
                    None,
                ))
            },
            move |result| Message::PlaylistLoaded {
                id: result_id,
                result,
            },
        );
        Task::batch([self.navigate(Screen::Playlist(id)), load])
    }

    pub(crate) fn update_collections(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::LoadCollections => {
                return Task::batch([
                    Task::perform(load(self.db()), Message::CollectionsLoaded),
                    self.recent.read(self.db()),
                ]);
            }
            Message::PlayRecorded(result) => match result {
                Ok(()) => return self.recent.read(self.db()),
                Err(error) => self.error = Some(error),
            },
            Message::RecentLoaded { request, result } => {
                if !self.recent.current(request) {
                    return Task::none();
                }
                match result {
                    Ok(mut songs) => {
                        self.freshen(&mut songs);
                        self.played = songs;
                        if self.screen == Screen::History {
                            let covers = self
                                .played
                                .iter()
                                .filter_map(|t| t.artwork.clone())
                                .take(24)
                                .collect::<Vec<_>>();
                            if !covers.is_empty() {
                                return Task::done(Message::PrefetchArtworks(covers));
                            }
                        }
                    }
                    Err(error) => self.error = Some(error),
                }
            }
            Message::LocalPlaylistChanged {
                playlist,
                collections,
                upload_id,
            } => {
                let should_sync = collections.is_ok();
                let task = self.update_collections(Message::CollectionsLoaded(collections));
                return if should_sync {
                    Task::batch([
                        task,
                        Task::done(Message::SyncLocalPlaylist {
                            playlist,
                            upload_id,
                        }),
                    ])
                } else {
                    task
                };
            }
            Message::SyncLocalPlaylist {
                playlist,
                upload_id,
            } => return self.sync_local_playlist(playlist, upload_id),
            Message::LocalPlaylistSynced { playlist, result } => match result {
                Ok(true) => {
                    let name = self
                        .local_playlists
                        .iter()
                        .find(|row| row.id == playlist)
                        .map(|row| row.name.clone())
                        .unwrap_or_else(|| tr("Playlist").to_string());
                    let status = fill("Playlist “{0}” synced with the cloud", &[&name]);
                    self.status = Some(status.clone());
                    self.notify(Icon::Check, status);
                    return Task::done(Message::LoadPlaylists);
                }
                Ok(false) => {}
                Err(error) => {
                    self.status = None;
                    self.error = Some(fill(
                        "Playlist saved here, but not synced with the cloud: {0}",
                        &[&error],
                    ));
                }
            },
            Message::PlayActivitySent(result) => {
                match result {
                    Ok(true) => {
                        self.home.stale = true;
                        return self.refresh_open_home();
                    }
                    Ok(false) => {}
                    Err(error) => {
                        tracing::warn!(%error, "MusicKit play-activity write failed");
                    }
                }
                return Task::none();
            }
            Message::CollectionsLoaded(Ok(collections)) => {
                let mut collections = *collections;
                self.freshen(&mut collections.favourites);
                self.local_favourites = collections.favourites;
                let generation = self.library_cache.login;
                keep_playlist_links(
                    &self.local_playlists,
                    &mut collections.playlists,
                    self.local_playlist_generation == generation,
                );
                self.local_playlist_generation = generation;
                self.local_playlists = collections.playlists;
                self.refresh_playlist_links();
                self.local_covers = collections.covers;
                self.rebuild_favourites();
                let artwork: Vec<_> = self
                    .favourites
                    .iter()
                    .filter_map(|track| track.artwork.clone())
                    .take(24)
                    .chain(self.local_covers.values().cloned())
                    .collect();
                if !artwork.is_empty() {
                    return Task::done(Message::PrefetchArtworks(artwork));
                }
            }
            Message::CollectionsLoaded(Err(error)) => {
                // Do not leave an optimistic heart behind when the database
                // or the Apple rating request failed.
                self.rebuild_favourites();
                self.status = None;
                self.error = Some(error);
            }
            Message::FavouriteFailed(removed, error) => {
                if let Some(account) = &mut self.account_favourites {
                    account.extend(removed);
                }
                self.remember_list(List::Favourites);
                return self.update_collections(Message::CollectionsLoaded(Err(error)));
            }
            Message::ToggleFavourite(track) => {
                let db = self.db();
                let catalog = self.services.catalog.clone_refs();
                let favourite = !self.favourite_ids.contains(&track.id.0);
                let apple_rating = !am_catalog::is_local(&track.id.0);
                let status = if favourite {
                    fill("Added to favourites: {0}", &[&track.title])
                } else {
                    fill("Removed from favourites: {0}", &[&track.title])
                };
                self.status = Some(status.clone());
                self.notify(Icon::Heart, status);
                // Shown at once; the reload below confirms what was stored.
                self.smart.library_changed();
                if favourite {
                    self.favourite_ids.insert(track.id.0.clone());
                } else {
                    self.favourite_ids.remove(&track.id.0);
                }
                if apple_rating {
                    self.library_lists.favourite_changed();
                }
                // The favourites last read from Apple still hold a song that is
                // being removed, and would bring its heart back.
                let mut removed = Vec::new();
                if let (false, Some(account)) = (favourite, &mut self.account_favourites) {
                    let (gone, kept) = std::mem::take(account)
                        .into_iter()
                        .partition(|song| Self::same_song(song, &track));
                    removed = gone;
                    *account = kept;
                    self.remember_list(List::Favourites);
                }
                return self.follow_favourite(
                    track,
                    favourite,
                    move |track| async move {
                        // Catalog and library songs use Apple's kind-aware
                        // rating endpoint as well as the local metadata cache.
                        // Files that exist only on this computer stay local.
                        if apple_rating {
                            catalog
                                .set_apple_favourite(&track.id.0, favourite)
                                .await
                                .map_err(|e| e.to_string())?;
                        }
                        remember(&db, &track).await?;
                        db.set_favourite(KIND, &track.id.0, favourite)
                            .await
                            .map_err(|e| e.to_string())?;
                        load(db).await
                    },
                    move |result| match result {
                        Ok(collections) => Message::CollectionsLoaded(Ok(collections)),
                        Err(error) => Message::FavouriteFailed(removed.clone(), error),
                    },
                );
            }
            Message::OpenArtist(name) => {
                self.replace_detail(None);
                self.detail_tracks = self.tracks_of_artist(&name).into();
                self.detail_artwork = self
                    .detail_tracks
                    .iter()
                    .find_map(|track| track.artwork.clone());
                self.detail_title = name.clone();
                self.detail_loading = false;
                // The library list shows the songs of the library, not the catalog page.
                self.artists.remove_route(&name);
                return self.navigate(Screen::Artist(name));
            }
            Message::NewPlaylist(change) => {
                let toggle = matches!(change, NewPlaylistMessage::Toggle(_));
                self.new_playlist.change(change);
                if toggle {
                    self.playlist_assistant.invalidate();
                    if self.new_playlist.songs.is_empty() {
                        self.playlist_assistant.mode = Default::default();
                    }
                }
            }
            Message::CreatePlaylist => {
                let connected = self.services.apple.read().is_some();
                let form = std::mem::take(&mut self.new_playlist);
                let name = form.name.trim().to_string();
                if name.is_empty() {
                    self.new_playlist = form;
                    return Task::none();
                }
                self.playlist_assistant.reset();
                let share = connected && !form.only_here;
                // A song that is only here cannot be in a playlist of the account.
                let songs: Vec<Track> = form
                    .songs
                    .into_iter()
                    .filter(|song| !share || self.can_travel(&song.id.0))
                    .collect();
                let description = form.description.trim().to_string();
                let cover = form.cover;
                let known = |id: &String| self.playlist_folders.iter().any(|it| it.id == *id);
                let folder = form.folder.filter(known);
                let db = self.db();
                let catalog = self.services.catalog.clone_refs();
                return Task::perform(
                    async move {
                        let error = |e: am_db::DbError| e.to_string();
                        let description = (!description.is_empty()).then_some(description.as_str());
                        let row = db
                            .create_playlist_with_tracks(&name, description, &cover, &songs)
                            .await
                            .map_err(error)?;
                        if !share {
                            return Ok(CreatedPlaylist {
                                row,
                                name,
                                apple: None,
                                cover: None,
                                folder: None,
                            });
                        }
                        // The local playlist is safe: creating it on Apple's
                        // servers too is reported apart, without undoing it.
                        let apple = catalog
                            .create_apple_playlist(&name, description)
                            .await
                            .map_err(|e| e.to_string());
                        // When the cloud playlist was created, link it to the
                        // local row so that deleting either side removes both.
                        if let Ok(id) = &apple {
                            if let Err(error) = db.set_playlist_apple_id(row, id).await {
                                tracing::warn!(%error, "can't link the local playlist to the cloud one");
                            }
                            // Link the cloud playlist to its catalog
                            // counterpart: without it the official Apple
                            // clients hide its pin on the other devices.
                            if let Err(error) = catalog.link_apple_playlist_catalog(id).await {
                                tracing::warn!(%error, "can't link the playlist to the catalogue");
                            }
                        }
                        let cover = apple
                            .as_ref()
                            .ok()
                            .filter(|_| !cover.is_empty())
                            .map(|id| (id.clone(), cover));
                        let folder = apple.as_ref().ok().cloned().zip(folder);
                        let apple = Some(apple.map(|_| !songs.is_empty()));
                        Ok(CreatedPlaylist {
                            row,
                            name,
                            apple,
                            cover,
                            folder,
                        })
                    },
                    Message::PlaylistCreated,
                );
            }
            Message::PlaylistCreated(Ok(CreatedPlaylist {
                row,
                name,
                apple,
                cover,
                folder,
            })) => {
                let mut tasks = vec![
                    Task::done(Message::LoadCollections),
                    Task::done(Message::OpenPlaylist(local_playlist_id(row))),
                    Task::done(Message::LoadPlaylists),
                ];
                if let Some((playlist, folder)) = folder {
                    let folder = Some(folder);
                    let into = crate::playlist_folders::FolderMessage::Move { playlist, folder };
                    tasks.push(Task::done(Message::PlaylistFolder(into)));
                }
                if let Some((id, picture)) = cover {
                    tasks.push(self.send_playlist_cover(id, name.clone(), picture));
                }
                match apple {
                    None => self.notify(Icon::Check, fill("Playlist “{0}” created", &[&name])),
                    Some(Ok(has_songs)) => {
                        self.notify(
                            Icon::Check,
                            fill("Playlist “{0}” created on all your devices", &[&name]),
                        );
                        if has_songs {
                            tasks.push(Task::done(Message::SyncLocalPlaylist {
                                playlist: row,
                                upload_id: None,
                            }));
                        }
                    }
                    Some(Err(error)) => {
                        tracing::warn!(playlist = %name, %error, "the cloud playlist was not created");
                        self.error = Some(fill(
                            "Playlist created here, but not in the cloud: {0}",
                            &[&error],
                        ))
                    }
                }
                return Task::batch(tasks);
            }
            Message::PlaylistCreated(Err(error)) => self.error = Some(error),
            Message::AddToPlaylist {
                playlist,
                track,
                front,
            } => {
                let db = self.db();
                let status = fill("Added to the playlist: {0}", &[&track.title]);
                self.status = Some(status.clone());
                self.notify(Icon::Check, status);
                let upload_id = am_catalog::local_row(&track.id.0).map(|_| track.id.0.clone());
                return Task::perform(
                    async move {
                        remember(&db, &track).await?;
                        if front {
                            db.prepend_playlist_item(playlist, KIND, &track.id.0)
                                .await
                                .map_err(|e| e.to_string())?;
                        } else {
                            db.append_playlist_item(playlist, KIND, &track.id.0)
                                .await
                                .map_err(|e| e.to_string())?;
                        }
                        load(db).await
                    },
                    move |collections| Message::LocalPlaylistChanged {
                        playlist,
                        collections,
                        upload_id,
                    },
                );
            }
            Message::AddToPlaylistRandom { playlist, track } => {
                let db = self.db();
                let status = fill("Added to the playlist: {0}", &[&track.title]);
                self.status = Some(status.clone());
                self.notify(Icon::Check, status);
                let upload_id = am_catalog::local_row(&track.id.0).map(|_| track.id.0.clone());
                return Task::perform(
                    async move {
                        remember(&db, &track).await?;
                        db.append_playlist_item(playlist, KIND, &track.id.0)
                            .await
                            .map_err(|e| e.to_string())?;
                        // It went in last: move it to a random place.
                        let len = db
                            .playlist_items(playlist)
                            .await
                            .map_err(|e| e.to_string())?
                            .len();
                        let nanos = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map_or(0, |d| d.subsec_nanos() as usize);
                        let to = (nanos ^ (nanos >> 9)) % len.max(1);
                        if len > 1 && to != len - 1 {
                            db.move_playlist_item(playlist, len - 1, to)
                                .await
                                .map_err(|e| e.to_string())?;
                        }
                        load(db).await
                    },
                    move |collections| Message::LocalPlaylistChanged {
                        playlist,
                        collections,
                        upload_id,
                    },
                );
            }
            _ => {}
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_delayed_local_read_keeps_only_the_confirmed_links_for_matching_rows() {
        let row = |id, link: Option<&str>| am_db::Playlist {
            id,
            name: "Mix".into(),
            description: None,
            apple_id: link.map(str::to_owned),
            library_year: None,
            items: vec![],
        };
        let mut linked = [row(17, Some("p.1")), row(18, None), row(19, Some("p.3"))];
        linked[0].items.push((KIND.into(), "old".into()));
        let mut delayed = [row(18, None), row(17, None), row(20, None)];
        delayed[1].items.push((KIND.into(), "new".into()));
        let (cloud, _) = crate::glass::preview_tests::filed_playlists();
        let mut visible = HashMap::new();
        index_visible_links(&mut visible, &linked, &cloud);
        assert_eq!(visible.get("p.1"), Some(&17));
        index_visible_links(&mut visible, &linked, &[]);
        assert!(visible.is_empty());
        // The delayed read finishes while the remote list is temporarily empty.
        keep_playlist_links(&linked, &mut delayed, true);
        assert_eq!(delayed[1].apple_id.as_deref(), Some("p.1"));
        assert_eq!(delayed[1].items[0].1, "new");
        assert!(delayed[0].apple_id.is_none() && delayed[2].apple_id.is_none());
        assert!(!delayed.iter().any(|p| p.id == 19));
        index_visible_links(&mut visible, &delayed, &cloud);
        assert_eq!(visible, HashMap::from([("p.1".to_owned(), 17)]));
        index_visible_links(&mut visible, &[], &cloud);
        assert!(visible.is_empty());

        let mut next = [row(17, Some(""))];
        keep_playlist_links(&linked, &mut next, true);
        assert_eq!(next[0].apple_id.as_deref(), Some("p.1"));
        next[0].apple_id = Some("p.replacement".into());
        keep_playlist_links(&linked, &mut next, true);
        assert_eq!(next[0].apple_id.as_deref(), Some("p.replacement"));
        next[0].apple_id = None;
        keep_playlist_links(&linked, &mut next, false);
        assert!(next[0].apple_id.is_none());
    }

    fn track(id: &str) -> Track {
        Track {
            id: am_core::Id::new(id),
            title: id.into(),
            artist: "a".into(),
            album: "b".into(),
            album_id: None,
            artist_id: None,
            artwork: None,
            duration_ms: Some(1),
            disc_number: None,
            track_number: None,
            qualities: Vec::new(),
            has_lyrics: false,
            is_favourite: false,
            info: Default::default(),
        }
    }

    #[test]
    fn active_musickit_station_supplies_the_radio_activity_container() {
        let station = crate::StationPlayback {
            id: "ra.6835545002".into(),
            hash: Some("station-hash".into()),
            next: None,
            generation: 1,
            loading: false,
            ready: true,
            play_when_loaded: false,
            source: crate::ContinuationSource::Station,
            last_page_ids: None,
            similar: Vec::new(),
            seed: None,
        };
        let container = radio_activity_container(Some(&station)).expect("radio container");
        assert_eq!(
            container,
            am_applemusic::activity::ActivityContainer::Radio {
                id: "ra.6835545002".into(),
                hash: Some("station-hash".into()),
            }
        );
        assert!(radio_activity_container(None).is_none());
    }

    #[tokio::test]
    async fn queue_opens_a_draft_without_writing_or_changing_playback() {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        app.screen = Screen::Queue;
        app.queue = ["past", "now", "next", "now", "local:4"]
            .map(track)
            .to_vec();
        app.queue_index = 1;
        app.now = Some(track("now"));
        app.mark_similar(vec![track("suggestion")]);
        let queue = app.queue.clone();
        assert_eq!(queue.last().unwrap().id.as_str(), "suggestion");
        drop(app.dispatch(Message::QueueToPlaylist));
        assert_eq!(app.screen, Screen::NewPlaylist);
        assert!(app.new_playlist.only_here);
        assert_eq!(
            app.new_playlist.songs,
            ["now", "next", "local:4"].map(track)
        );
        assert_eq!(app.queue, queue);
        assert_eq!(app.queue_index, 1);
        assert_eq!(app.now, Some(track("now")));
        assert!(app.db().playlists().await.unwrap().is_empty());

        // The ordinary editor is still in charge of the final selection.
        app.new_playlist.name = "Mix".into();
        app.new_playlist
            .change(NewPlaylistMessage::Toggle(Box::new(track("next"))));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        app.dispatch(Message::CreatePlaylist).spawn(tx);
        assert!(matches!(
            rx.recv().await,
            Some(Message::PlaylistCreated(Ok(_)))
        ));
        let saved = app.db().playlists().await.unwrap();
        assert_eq!(
            saved[0].items,
            [(KIND.into(), "now".into()), (KIND.into(), "local:4".into())]
        );
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn adding_the_queue_keeps_an_unfinished_playlist() {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        app.screen = Screen::Queue;
        app.now = Some(track("ra.live"));
        drop(app.dispatch(Message::QueueToPlaylist));
        assert_eq!(app.screen, Screen::Queue);
        app.new_playlist.name = "Draft".into();
        app.new_playlist.cover = "chosen".into();
        app.new_playlist.search = "old query".into();
        app.new_playlist.songs = vec![track("first"), track("now")];
        app.queue = ["now", "second"].map(track).to_vec();
        app.now = Some(track("now"));
        drop(app.dispatch(Message::QueueToPlaylist));
        let draft = &app.new_playlist;
        assert_eq!(draft.name, "Draft");
        assert_eq!(draft.cover, "chosen");
        assert!(draft.search.is_empty() && !draft.only_here);
        assert_eq!(draft.songs, ["first", "now", "second"].map(track));
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn collections_survive_with_their_metadata() {
        let db = Db::open_memory().await.expect("db");
        for id in ["1", "2"] {
            remember(&db, &track(id)).await.expect("metadata");
        }
        db.set_favourite(KIND, "1", true).await.expect("favourite");
        db.record_play(KIND, "2", 0, false).await.expect("play");
        let row = db.create_playlist("Mix", None).await.expect("playlist");
        db.append_playlist_item(row, KIND, "2").await.expect("item");

        let loaded = load(db.clone()).await.expect("load");
        assert_eq!(loaded.favourites, vec![track("1")]);
        assert_eq!(history::recent(&db).await.unwrap(), vec![track("2")]);
        assert_eq!(loaded.playlists.len(), 1);
        assert_eq!(
            local_playlist_row(&local_playlist_id(loaded.playlists[0].id)),
            Some(row)
        );
        assert_eq!(local_playlist_row("pl.abc"), None);
    }

    #[tokio::test]
    async fn clearing_history_separates_earlier_and_later_writes() {
        let db = Db::open_memory().await.unwrap();
        let mut history = History::default();
        let before = history.record(db.clone(), track("same"), None);
        let clear = history.clear(db.clone());
        let after = history.record(db.clone(), track("same"), None);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        // The same track is played again. Its task gets to run first.
        after.spawn(tx.clone());
        tokio::task::yield_now().await;
        assert!(rx.try_recv().is_err());
        clear.spawn(tx.clone());
        for _ in 0..2 {
            assert!(matches!(
                rx.recv().await,
                Some(Message::HistoryCleared(Ok(())) | Message::PlayRecorded(Ok(())))
            ));
        }
        before.spawn(tx);
        assert!(matches!(
            rx.recv().await,
            Some(Message::PlayRecorded(Ok(())))
        ));
        assert_eq!(db.play_count(KIND).await.unwrap(), 1);
        assert_eq!(history::recent(&db).await.unwrap(), [track("same")]);
    }

    #[tokio::test]
    async fn a_late_recent_list_cannot_undo_clear_history() {
        let db = Db::open_memory().await.unwrap();
        let mut history = History::default();
        db.record_play(KIND, "old", 0, false).await.unwrap();
        remember(&db, &track("old")).await.unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        history.read(db.clone()).spawn(tx.clone());
        let Some(Message::RecentLoaded { request, result }) = rx.recv().await else {
            panic!("history result");
        };
        assert_eq!(result.unwrap(), [track("old")]);
        assert!(history.current(request));
        let clear = history.clear(db.clone());
        assert!(!history.current(request));
        clear.spawn(tx);
        assert!(matches!(
            rx.recv().await,
            Some(Message::HistoryCleared(Ok(())))
        ));
        assert!(history::recent(&db).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_saved_queue_keeps_order_and_covers_across_batches() {
        let db = Db::open_memory().await.unwrap();
        let mut songs: Vec<_> = (0..513).map(|i| track(&i.to_string())).collect();
        songs[33].artwork = Some(Artwork {
            url_template: "preview://first".into(),
            width: None,
            height: None,
        });
        songs[256].artwork = Some(Artwork {
            url_template: "preview://later".into(),
            width: None,
            height: None,
        });
        let row = db
            .create_playlist_with_tracks("Mix", Some("Draft"), "", &songs)
            .await
            .unwrap();
        let loaded = load(db.clone()).await.unwrap();
        assert_eq!(loaded.covers.get(&row), songs[33].artwork.as_ref());
        let mut ids: Vec<_> = loaded.playlists[0]
            .items
            .iter()
            .map(|(_, id)| id.clone())
            .collect();
        assert_eq!(ids.len(), songs.len());
        db.set_kv(&track_metadata_key("broken"), "{").await.unwrap();
        ids.extend(["missing".into(), "broken".into(), "1".into()]);
        songs.push(track("1"));
        assert_eq!(resolve(&db, ids).await.unwrap(), songs);
    }
}
