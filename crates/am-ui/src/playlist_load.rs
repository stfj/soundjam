//! Loads the playlists of the account: the list first, then what goes with it.

use std::sync::Arc;

use crate::{App, Folders, Message, Pins, Task};

/// Pins or folders of the account playlists, read after the list itself.
#[derive(Debug, Clone)]
pub struct PlaylistExtras {
    /// The account they were asked for.
    account: usize,
    /// The sidebar list that started both independent requests.
    request: u64,
    /// `None` when they were not read: the old ones stay.
    pins: Option<Pins>,
    folders: Option<Folders>,
}

impl PlaylistExtras {
    fn for_sidebar(mut self, account: usize, request: u64, pin_pending: bool) -> Option<Self> {
        if self.account != account || self.request != request {
            return None;
        }
        if pin_pending {
            self.pins = None;
        }
        (self.pins.is_some() || self.folders.is_some()).then_some(self)
    }
}

impl App {
    /// Which account is connected, 0 for none.
    pub(crate) fn account_mark(&self) -> usize {
        let apple = self.services.apple.read();
        apple
            .as_ref()
            .map_or(0, |client| Arc::as_ptr(client) as *const () as usize)
    }

    pub(crate) fn load_playlists(&mut self) -> Task<Message> {
        let cache = &mut self.library_cache;
        // The list and its extras expire together. If this refresh fails,
        // the last displayed rows stay and older replies are still ignored.
        cache.sidebar_request = cache.sidebar_request.wrapping_add(1);
        let request = cache.sidebar_request;
        let catalog = self.services.catalog.clone_refs();
        Task::perform(
            async move {
                catalog
                    .library_playlists(100)
                    .await
                    .map_err(|error| error.to_string())
            },
            move |result| Message::PlaylistsLoaded(request, result),
        )
    }

    /// Shows the playlists at once. The pins need a connection to the cloud
    /// library, slow on the first start, and the folders one request each: they
    /// come later, each on its own.
    pub(crate) fn playlists_loaded(
        &mut self,
        result: Result<Vec<am_core::Playlist>, String>,
    ) -> Task<Message> {
        let playlists = match result {
            Ok(playlists) => playlists,
            Err(error) => {
                tracing::error!(%error, "loading the account playlists failed");
                self.error = Some(error);
                return Task::none();
            }
        };
        tracing::info!(count = playlists.len(), "account playlists loaded");
        // The sidebar and playlist grid request artwork when a row becomes visible.
        let changed = crate::playlist_refresh::playlists_changed(&mut self.playlists, &playlists);
        self.playlists = playlists;
        self.refresh_playlist_links();
        self.remember_sidebar(changed, changed);
        let account = self.account_mark();
        if account == 0 {
            return Task::none();
        }
        let request = self.library_cache.sidebar_request;
        Task::batch([
            self.load_song_pins(),
            self.load_playlist_pins(account, request),
            self.load_playlist_tree(account, request),
        ])
    }

    fn load_playlist_pins(&self, account: usize, request: u64) -> Task<Message> {
        let catalog = self.services.catalog.clone_refs();
        let data_dir = self.services.paths.data_dir.clone();
        Task::perform(
            async move {
                // Prefer the native DAAP pin list used by iOS and the desktop
                // clients. REST remains only a read fallback.
                match catalog.apple_pins_native(&data_dir).await {
                    Ok(pins) => Some(pins),
                    Err(error) => {
                        tracing::warn!(%error, "DAAP pin list failed; using REST fallback");
                        catalog
                            .apple_pins()
                            .await
                            .map_err(|error| tracing::warn!(%error, "both pin readers failed"))
                            .ok()
                    }
                }
            },
            move |pins| {
                Message::PlaylistExtrasLoaded(PlaylistExtras {
                    account,
                    request,
                    pins,
                    folders: None,
                })
            },
        )
    }

    fn load_playlist_tree(&self, account: usize, request: u64) -> Task<Message> {
        let catalog = self.services.catalog.clone_refs();
        Task::perform(
            async move { crate::load_playlist_folders(&catalog).await },
            move |folders| {
                Message::PlaylistExtrasLoaded(PlaylistExtras {
                    account,
                    request,
                    pins: None,
                    folders,
                })
            },
        )
    }

    pub(crate) fn playlist_extras_loaded(&mut self, extras: PlaylistExtras) {
        let Some(extras) = extras.for_sidebar(
            self.account_mark(),
            self.library_cache.sidebar_request,
            !self.pin_pending.is_empty(),
        ) else {
            return;
        };
        // Compare just the part that arrived. Neither reply needs to copy the tree.
        let mut changed = false;
        if let Some(folders) = extras.folders {
            let previous = std::mem::take(&mut self.playlist_folders);
            self.show_playlist_folders(folders);
            changed = previous != self.playlist_folders;
        }
        if let Some(pins) = extras.pins {
            changed |= self.pinned_playlists != pins;
            self.pinned_playlists = pins;
        }
        self.remember_sidebar(changed, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_current_sidebar_extras_can_change_pins_and_folders() {
        let pins = vec![("p.1".into(), None)];
        let folders = vec![am_core::PlaylistFolder {
            id: "f.1".into(),
            name: "Decades".into(),
            parent: None,
            playlists: vec!["p.2".into()],
        }];
        let reply = |pins, folders| PlaylistExtras {
            account: 1,
            request: 7,
            pins,
            folders,
        };
        for stale in [
            reply(Some(vec![]), None),
            reply(None, Some(vec![])),
            reply(Some(pins.clone()), None),
            reply(None, Some(folders.clone())),
        ] {
            assert!(stale.for_sidebar(1, 8, false).is_none());
        }
        assert!(reply(None, None).for_sidebar(1, 7, false).is_none());
        assert!(reply(Some(pins.clone()), None)
            .for_sidebar(1, 7, true)
            .is_none());
        let both = reply(Some(pins.clone()), Some(folders.clone()));
        assert!(both.clone().for_sidebar(2, 7, false).is_none());
        let pending = both.for_sidebar(1, 7, true).unwrap();
        assert_eq!(pending.pins, None);
        assert_eq!(pending.folders, Some(folders));
        let current = reply(Some(pins.clone()), None)
            .for_sidebar(1, 7, false)
            .unwrap();
        assert_eq!(current.pins, Some(pins));
        assert_eq!(current.folders, None);
        // An empty answer from the current request really does clear the list.
        let empty = reply(None, Some(vec![])).for_sidebar(1, 7, false).unwrap();
        assert_eq!(empty.folders, Some(vec![]));
    }

    fn playlist(id: &str) -> am_core::Playlist {
        am_core::Playlist {
            id: am_core::Id::new(id),
            name: "Mix".into(),
            description: None,
            artwork: None,
            track_count: None,
            curator: None,
            modified: None,
            library_year: None,
            copyright: None,
            share_id: None,
            editable: true,
        }
    }

    #[tokio::test]
    async fn receiving_playlists_does_not_request_every_cover() {
        let services = crate::glass::preview_tests::services().await;
        *services.apple.write() = Some(Arc::new(
            am_applemusic::AppleClient::new(Default::default()).unwrap(),
        ));
        let (mut app, _) = App::new(services.clone());
        let lists: Vec<_> = (0..256)
            .map(|index| {
                let mut list = playlist(&format!("p.{index}"));
                list.artwork = Some(am_core::Artwork {
                    url_template: format!("preview://list-{index}/{{w}}/{{h}}"),
                    width: None,
                    height: None,
                });
                list
            })
            .collect();
        drop(app.playlists_loaded(Ok(lists)));
        assert!(app.artwork_pending.is_empty());

        let mut fresh = crate::account_sync_tests::snapshot();
        fresh.playlists = app.playlists.clone();
        fresh.playlists[0].name = "Renamed".into();
        drop(app.apply_account_sync(fresh));
        assert_eq!(app.playlists[0].name, "Renamed");
        assert!(app.artwork_pending.is_empty());

        // The first visible row can still request its own artwork, once.
        let visible = app.playlists[2].artwork.clone().unwrap();
        for _ in 0..2 {
            drop(app.update(Message::PrefetchArtworks(vec![visible.clone()])));
        }
        assert_eq!(app.artwork_pending.len(), 1);
        services.engine.shutdown();
    }

    #[tokio::test]
    async fn the_list_is_shown_before_its_pins_and_folders() {
        let services = crate::glass::preview_tests::services().await;
        *services.apple.write() = Some(Arc::new(
            am_applemusic::AppleClient::new(Default::default()).expect("client"),
        ));
        let (mut app, _) = App::new(services.clone());
        // Read again at every sync: the list is replaced, not added to.
        for _ in 0..3 {
            drop(app.playlists_loaded(Ok(vec![playlist("p.1"), playlist("p.2")])));
            assert_eq!(app.playlists.len(), 2);
        }
        let folder = am_core::PlaylistFolder {
            id: "p.f".into(),
            name: "Decades".into(),
            parent: None,
            playlists: vec!["p.1".into()],
        };
        let mut extras = PlaylistExtras {
            account: app.account_mark(),
            request: app.library_cache.sidebar_request,
            pins: None,
            folders: Some(vec![folder]),
        };
        app.playlist_extras_loaded(extras.clone());
        assert_eq!(app.playlist_folders.len(), 1);
        let old_folders = extras.clone();
        // Pins that come later leave the folders alone.
        extras.folders = None;
        extras.pins = Some(vec![("p.2".into(), None)]);
        app.playlist_extras_loaded(extras.clone());
        assert_eq!(app.playlist_folders.len(), 1);
        assert_eq!(app.pinned_playlists.len(), 1);
        // A complete sync supersedes both parts of an older sidebar load,
        // even though the account and the playlist IDs are still the same.
        let mut fresh = crate::account_sync_tests::snapshot();
        fresh.playlists = app.playlists.clone();
        fresh.folders = Some(vec![]);
        fresh.pins = Ok(vec![("p.1".into(), None)]);
        drop(app.apply_account_sync(fresh));
        app.playlist_extras_loaded(old_folders);
        app.playlist_extras_loaded(extras.clone());
        assert!(app.playlist_folders.is_empty());
        assert_eq!(app.pinned_playlists[0].0, "p.1");

        extras.request = app.library_cache.sidebar_request;
        app.pin_pending.insert("p.1".into());
        app.playlist_extras_loaded(extras.clone());
        assert_eq!(app.pinned_playlists[0].0, "p.1");
        app.pin_pending.clear();

        // Even a failed newer request leaves the displayed state intact.
        extras.pins = Some(vec![]);
        drop(app.load_playlists());
        drop(app.playlists_loaded(Err("offline".into())));
        app.playlist_extras_loaded(extras.clone());
        assert_eq!(app.pinned_playlists[0].0, "p.1");
        // The answer for an account that is gone is dropped.
        extras.request = app.library_cache.sidebar_request;
        extras.pins = Some(vec![("p.2".into(), None)]);
        *services.apple.write() = None;
        app.pinned_playlists.clear();
        app.playlist_extras_loaded(extras);
        assert!(app.pinned_playlists.is_empty());
        services.engine.shutdown();
    }
}
