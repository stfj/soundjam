//! The menu behind the three dots of an album or a playlist.

use crate::lang::tr;
use rust_glass::prelude::*;

use super::album::{album_artist_track, album_songs, song_by};
use super::collections::back_item;
use super::{Confirm, GlassApp, PlaylistDeletion};
use crate::collection_menu::{CollectionMessage, ALBUM_DOWNLOAD};
use crate::collections::local_playlist_row;
use crate::library_items::{LibraryMessage, Membership};
use crate::playlist_edit::PlaylistEdit;
use crate::widgets;
use crate::{App, Message, Screen};

const WIDTH: f32 = 300.0;

/// Return a borrowed ID so drawing the header does not format a URL or lock
/// the storefront. A previous page's metadata can still be present on navigation.
fn playlist_share_id<'a>(
    screen: &'a Screen,
    detail: Option<&'a am_core::Playlist>,
) -> Option<&'a str> {
    let Screen::Playlist(id) = screen else {
        return None;
    };
    let id = if id.starts_with("p.") {
        detail
            .filter(|playlist| playlist.id.as_str() == id)?
            .share_id
            .as_deref()?
    } else {
        id.as_str()
    };
    am_applemusic::link::is_catalog_playlist(id).then_some(id)
}

fn playlist_link(app: &App, id: &str) -> String {
    format!(
        "https://music.apple.com/{}/playlist/{id}",
        app.services.storefront.lock().0
    )
}

fn copy_link(ui: &mut Ui, link: String) {
    ui.ctx.copy_text(link);
    ui.ctx.toast(Some(Icon::Check), tr("Link copied"));
}

pub(super) fn playlist_share_button(
    ui: &mut Ui,
    app: &App,
    page: super::album::Page,
    origin: Vec2,
) -> bool {
    use super::album::{navigation, BUTTON};
    let Some(id) = playlist_share_id(&app.screen, app.detail_playlist.as_ref()) else {
        return false;
    };
    let right = origin.x + ui.available_width();
    let row = rect(right - BUTTON, origin.y, BUTTON, BUTTON);
    let share = ui.row_in_rect("playlist-share", row, |ui| {
        navigation::button(ui, page, Icon::Share, tr("Share"), None)
    });
    if share.clicked() {
        copy_link(ui, playlist_link(app, id));
    }
    true
}

/// The page on Apple Music of the open album or playlist, if it has one that
/// other people can open.
fn public_link(app: &App) -> Option<String> {
    let storefront = || app.services.storefront.lock().0.clone();
    match &app.screen {
        Screen::Album(id) if id.bytes().all(|b| b.is_ascii_digit()) => Some(
            app.detail_album
                .as_ref()
                .and_then(|album| album.about.url.clone())
                .unwrap_or_else(|| format!("https://music.apple.com/{}/album/{id}", storefront())),
        ),
        Screen::Playlist(_) => playlist_share_id(&app.screen, app.detail_playlist.as_ref())
            .map(|id| playlist_link(app, id)),
        _ => None,
    }
}

/// Only a link supplied for the open library album can lead to its full release.
fn complete_album(app: &App) -> Option<String> {
    let Screen::Album(id) = &app.screen else {
        return None;
    };
    let album = app.detail_album.as_ref()?;
    if !id.starts_with("l.") || album.id.as_str() != id {
        return None;
    }
    use am_applemusic::link::AppleLink;
    match AppleLink::parse(album.about.url.as_deref()?)? {
        AppleLink::Album { id, song: None } => Some(id),
        _ => None,
    }
}

/// The album whose page is open, also when it is one of the downloads.
fn open_album_id(app: &App) -> Option<&str> {
    match &app.screen {
        Screen::Album(id) => Some(id),
        Screen::DownloadedGroup(id) => id.strip_prefix(ALBUM_DOWNLOAD),
        _ => None,
    }
}

impl GlassApp {
    /// Asks Apple whether what a menu was opened on is in the library.
    pub(super) fn look_up_library(&self, kind: &'static str, id: &str) {
        self.send(Message::Collection(CollectionMessage::Library(
            LibraryMessage::LookUp {
                kind,
                id: id.to_string(),
            },
        )));
    }

    /// Opens on a click of `target`. `tracks` are the songs in the order shown.
    pub(super) fn collection_menu(
        &mut self,
        ui: &mut Ui,
        target: &Response,
        app: &App,
        tracks: &[am_core::Track],
    ) {
        let menu = target.id.with("ctx");
        let face = menu.with("face");
        let mut target = *target;
        target.secondary_clicked |= target.clicked;
        if target.secondary_clicked {
            ui.ctx.set(face, 0u8);
            if let Some(id) = open_album_id(app) {
                self.look_up_library("albums", id);
            }
        }
        context_menu(ui.ctx, &target, WIDTH, |ui| {
            let playable;
            let tracks = if matches!(app.screen, Screen::Album(_)) {
                playable = album_songs(tracks);
                &playable[..]
            } else {
                tracks
            };
            if ui.ctx.get::<u8>(face) == 1 {
                self.collection_playlists(ui, menu, face, app, tracks);
            } else {
                self.collection_actions(ui, menu, face, app, tracks);
            }
        });
    }

    fn collection_actions(
        &mut self,
        ui: &mut Ui,
        menu: Id,
        face: Id,
        app: &App,
        tracks: &[am_core::Track],
    ) {
        // A downloaded page also offers to delete what it lists.
        let mut downloaded = None;
        let (id, album) = match &app.screen {
            Screen::Album(id) => (id.as_str(), true),
            Screen::Playlist(id) => (id.as_str(), false),
            Screen::DownloadedGroup(id) => {
                let Some((group, songs)) = app.downloaded_group(id) else {
                    return;
                };
                downloaded = Some((group, songs.len() < group.songs.len()));
                match id.strip_prefix(ALBUM_DOWNLOAD) {
                    Some(album) => (album, true),
                    None => (id.as_str(), false),
                }
            }
            _ => return,
        };
        let close = |ui: &mut Ui| ui.ctx.set_popup(menu, false);
        let item = |ui: &mut Ui, label: &str, icon: Icon| {
            ui.add(MenuItem::new(label).icon(icon)).clicked()
        };
        let catalog = if album {
            id.bytes().all(|b| b.is_ascii_digit())
        } else {
            id.starts_with("pl.")
        };
        let owned = !album && app.playlists.iter().any(|p| p.id.0 == id);

        let membership = app.library_membership(id);
        if catalog && album && app.connected() {
            // The downloads have their own "Delete" below: here it is only said.
            let there = downloaded.is_some() && membership == Membership::In;
            let entry = if there {
                Some((tr("Added to the library"), Icon::Check, false))
            } else {
                membership.adding()
            };
            if let Some((label, icon, enabled)) = entry {
                if ui.add_enabled(enabled, |ui| item(ui, label, icon)) {
                    self.send(Message::Collection(CollectionMessage::AddToLibrary {
                        kind: "albums",
                        id: id.to_string(),
                    }));
                    close(ui);
                }
            }
        } else if catalog && !owned && app.connected() {
            if app.added_to_library(id) {
                ui.add_enabled(false, |ui| {
                    item(ui, tr("Added to the library"), Icon::Check);
                });
            } else if item(ui, tr("Add to Library"), Icon::Plus) {
                self.send(Message::Collection(CollectionMessage::AddToLibrary {
                    kind: "playlists",
                    id: id.to_string(),
                }));
                close(ui);
            }
        }
        if matches!(&app.screen, Screen::Playlist(_)) {
            let shuffle = app.shuffle_by_default(id);
            if ui
                .add(MenuItem::new(tr("Shuffle by Default")).checked(shuffle))
                .clicked()
            {
                self.send(Message::SetPlaylistShuffle(id.to_string(), !shuffle));
                close(ui);
            }
        }
        // Part of the songs would be left out while they are still arriving.
        let ready = !tracks.is_empty() && !app.detail_loading;
        ui.add_enabled(ready, |ui| {
            if ui
                .add(
                    MenuItem::new(tr("Add to Playlist"))
                        .icon(Icon::Folder)
                        .shortcut(">"),
                )
                .clicked()
            {
                ui.ctx.set(face, 1u8);
                ui.ctx.request_repaint();
            }
            if tracks.len() <= crate::playlist_assistant::MAX_SELECTED
                && item(ui, "Create with Claude…", Icon::Compose)
            {
                self.open_assistant(tracks.to_vec());
                close(ui);
            }
            if cfg!(target_os = "macos") && item(ui, "Share with Friends…", Icon::Mail) {
                use crate::friends::{Kind, Music};
                let (kind, by, catalog) = if album {
                    let artist = app
                        .detail_album
                        .as_ref()
                        .map(|a| a.artist.as_str())
                        .or_else(|| tracks.first().map(|t| t.artist.as_str()))
                        .unwrap_or("");
                    let catalog = if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) {
                        Some(id.to_string())
                    } else {
                        complete_album(app)
                    };
                    (Kind::Album, artist, catalog)
                } else {
                    (
                        Kind::Playlist,
                        "",
                        playlist_share_id(&app.screen, app.detail_playlist.as_ref())
                            .map(str::to_owned),
                    )
                };
                self.share_music(Music::collection(
                    kind,
                    &app.detail_title,
                    by,
                    catalog,
                    tracks,
                ));
                close(ui);
            }
            if item(ui, tr("Play Next"), Icon::Forward) {
                self.send(Message::Collection(CollectionMessage::QueueNext(
                    tracks.to_vec(),
                )));
                close(ui);
            }
            if item(ui, tr("Add to Queue"), Icon::Layers) {
                self.send(Message::QueueAdd(tracks.to_vec()));
                close(ui);
            }
        });
        let downloadable = if downloaded.is_some() {
            false
        } else if album {
            catalog
        } else {
            local_playlist_row(id).is_none()
        };
        if downloadable {
            let busy = app.playlist_download().is_some();
            ui.add_enabled(!busy, |ui| {
                let label = if busy {
                    tr("Downloading…")
                } else {
                    tr("Download")
                };
                if item(ui, label, Icon::Download) {
                    self.send(Message::DownloadPlaylist(if album {
                        format!("{ALBUM_DOWNLOAD}{id}")
                    } else {
                        id.to_string()
                    }));
                    close(ui);
                }
            });
        }
        if owned && downloaded.is_none() {
            let pinned = app.pinned_playlists.iter().any(|(pin, _)| pin == id);
            let label = if pinned {
                tr("Unpin")
            } else {
                tr("Pin Playlist")
            };
            if item(ui, label, Icon::Pin) {
                self.send(Message::PlaylistEdit(PlaylistEdit::TogglePin {
                    playlist: id.to_string(),
                    pin: !pinned,
                }));
                close(ui);
            }
        }
        if !album {
            if let Some(&row) = app.playlist_links.get(id) {
                // Keep songs that have not finished syncing reachable.
                if item(ui, tr("Show Local Copy"), Icon::Layers) {
                    self.send(Message::OpenPlaylist(crate::local_playlist_id(row)));
                    close(ui);
                }
            }
        }
        let filed = !album && app.connected() && app.playlists.iter().any(|p| p.id.0 == id);
        if filed && item(ui, tr("Move to Folder…"), Icon::Folder) {
            self.ask_folder_of(id, &app.detail_title);
            close(ui);
        }
        let by_artist = match downloaded {
            Some((group, _)) => group
                .album
                .as_ref()
                .and_then(|album| song_by(tracks, &album.artist)),
            None => album_artist_track(app),
        };
        if let Some(track) = by_artist.filter(|_| album) {
            if item(ui, tr("Show Artist"), Icon::User) {
                self.open_track_artist(track);
                close(ui);
            }
        }
        if let Some(catalog) = complete_album(app) {
            if item(ui, tr("Show Complete Album"), Icon::Music) {
                self.send(Message::OpenAlbum(catalog));
                close(ui);
            }
        }
        if let Some(link) = public_link(app) {
            if item(ui, tr("Share"), Icon::Share) {
                copy_link(ui, link);
                close(ui);
            }
        }
        ui.add_enabled(ready, |ui| {
            if item(ui, tr("Copy Song List"), Icon::Copy) {
                let lines: Vec<String> = tracks
                    .iter()
                    .map(|track| format!("{} — {}", track.title, track.artist))
                    .collect();
                ui.ctx.copy_text(lines.join("\n"));
                ui.ctx.toast(Some(Icon::Check), tr("Song list copied"));
                close(ui);
            }
        });
        if let Some((group, missing)) = downloaded {
            let busy = app.playlist_download().is_some();
            // Also a button of the page, which a narrow window leaves out.
            if missing && !busy && item(ui, tr("Complete"), Icon::Download) {
                self.send(Message::DownloadPlaylist(group.id.clone()));
                close(ui);
            }
            if ui
                .add(MenuItem::new(tr("Delete")).icon(Icon::Trash).destructive())
                .clicked()
            {
                self.confirm = Some(Confirm::RemoveDownloads {
                    id: group.id.clone(),
                    title: group.title.clone(),
                });
                close(ui);
            }
            return;
        }
        let local = !album && local_playlist_row(id).is_some();
        let editable = owned && app.playlists.iter().any(|p| p.id.0 == id && p.editable);
        if (local || editable) && item(ui, tr("Change cover…"), Icon::Camera) {
            self.send(Message::PlaylistCover(crate::CoverMessage::Change(
                id.to_string(),
            )));
            close(ui);
        }
        if (local || editable) && item(ui, tr("Paste cover"), Icon::Photo) {
            self.send(Message::PlaylistCover(crate::CoverMessage::PasteTo(
                id.to_string(),
            )));
            close(ui);
        }
        // The destructive action stays last.
        if album
            && app.connected()
            && membership == Membership::In
            && ui
                .add(
                    MenuItem::new(tr("Delete from Library"))
                        .icon(Icon::Trash)
                        .destructive(),
                )
                .clicked()
        {
            self.confirm = Some(Confirm::RemoveAlbum {
                id: id.to_string(),
                title: app.detail_title.clone(),
                songs: tracks.iter().map(|track| track.id.0.clone()).collect(),
            });
            close(ui);
        }
        if (local || owned)
            && ui
                .add(
                    MenuItem::new(tr("Delete Playlist"))
                        .icon(Icon::Trash)
                        .destructive(),
                )
                .clicked()
        {
            self.playlist_deletion = Some(PlaylistDeletion {
                id: id.to_string(),
                name: app.detail_title.clone(),
                local,
            });
            self.track_deletion = None;
            close(ui);
        }
    }

    /// The playlists every song can be added to, at the end.
    fn collection_playlists(
        &mut self,
        ui: &mut Ui,
        menu: Id,
        face: Id,
        app: &App,
        tracks: &[am_core::Track],
    ) {
        back_item(ui, face);
        let open = match &app.screen {
            Screen::Playlist(id) => id.as_str(),
            _ => "",
        };
        // Apple's playlists take only songs that Apple has.
        let apple = tracks.iter().all(|t| !am_catalog::is_local(&t.id.0));
        let account: Vec<_> = app
            .playlists
            .iter()
            .filter(|p| apple && p.editable && !app.showing_playlist(p.id.as_str()))
            .collect();
        let local: Vec<_> = app
            .visible_local_playlists()
            .filter(|p| local_playlist_row(open) != Some(p.id))
            .collect();
        let rows = local.len() + account.len();
        if rows > 0 {
            ScrollArea::new()
                .id("collection-playlists")
                .height(rows.min(8) as f32 * 38.0)
                .show(ui, |ui| {
                    for playlist in local {
                        let name = widgets::fitted(&playlist.name, 200.0, 17.0);
                        if ui.add(MenuItem::new(&name).icon(Icon::Layers)).clicked() {
                            self.send(Message::Collection(CollectionMessage::AddToLocal {
                                playlist: playlist.id,
                                tracks: tracks.to_vec(),
                            }));
                            ui.ctx.set_popup(menu, false);
                        }
                    }
                    for playlist in account {
                        let name = widgets::fitted(&playlist.name, 200.0, 17.0);
                        if ui.add(MenuItem::new(&name).icon(Icon::Heart)).clicked() {
                            self.send(Message::Collection(CollectionMessage::AddToAccount {
                                playlist: playlist.id.0.clone(),
                                tracks: tracks.to_vec(),
                            }));
                            ui.ctx.set_popup(menu, false);
                        }
                    }
                });
        }
        if ui
            .add(MenuItem::new(tr("New Playlist…")).icon(Icon::Star))
            .clicked()
        {
            self.send(Message::Navigate(Screen::NewPlaylist));
            ui.ctx.set_popup(menu, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_playlist_link_never_uses_private_or_stale_ids() {
        // An entry from the old cache has no share ID.
        let mut saved: am_core::Playlist =
            serde_json::from_str(r#"{"id":"p.one","name":"One"}"#).unwrap();
        let page = Screen::Playlist("p.one".into());
        assert_eq!(playlist_share_id(&page, Some(&saved)), None);
        saved.share_id = Some("pl.u-mix_1".into());
        assert_eq!(playlist_share_id(&page, Some(&saved)), Some("pl.u-mix_1"));
        for other in [
            "p.two",
            "db:8",
            "smart:3",
            "pl.",
            "pl.a/track",
            "pl.a?other",
        ] {
            let page = Screen::Playlist(other.into());
            assert_eq!(playlist_share_id(&page, Some(&saved)), None);
        }
        saved.share_id = Some("p.private".into());
        assert_eq!(playlist_share_id(&page, Some(&saved)), None);
        assert_eq!(
            playlist_share_id(&Screen::Playlist("pl.public".into()), None),
            Some("pl.public")
        );
    }

    #[tokio::test]
    async fn only_the_matching_library_album_offers_the_complete_edition() {
        let services = crate::glass::preview_tests::services().await;
        let app = crate::glass::preview_tests::preview_app(services.clone());
        {
            let mut state = app.app.lock();
            let mut album = state.library.albums[0].clone();
            album.id = am_core::Id::new("l.saved");
            album.about.url = Some("https://music.apple.com/gb/album/42".to_owned());
            state.detail_album = Some(album);
            for (screen, expected) in [
                (Screen::Album("l.saved".into()), Some("42")),
                (Screen::Album("l.different".into()), None),
                (Screen::Album("42".into()), None),
                (Screen::Playlist("p.saved".into()), None),
            ] {
                state.screen = screen;
                assert_eq!(complete_album(&state).as_deref(), expected);
            }
            state.screen = Screen::Album("l.saved".into());
            for url in [None, Some("https://music.apple.com/gb/song/42")] {
                state.detail_album.as_mut().unwrap().about.url = url.map(str::to_owned);
                assert!(complete_album(&state).is_none());
            }
        }
        services.engine.shutdown();
    }
}
