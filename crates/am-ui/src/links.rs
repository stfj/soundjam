//! Links of Apple Music, opened by the app itself: from its own pages and from
//! other programs. Any other address goes to the browser.

use std::sync::Mutex;

use am_applemusic::link::{AppleLink, Room, Video};
use am_applemusic::search::{Item, Kind};
use tokio::sync::mpsc::UnboundedSender;

use crate::lang::tr;
use crate::search::SearchMsg;
use crate::video::VideoMsg;
use crate::{App, Message, Screen, Task};

static WINDOW: Mutex<Option<UnboundedSender<Message>>> = Mutex::new(None);

/// From now on the links of other programs have a window to open in.
pub(crate) fn listen(input: UnboundedSender<Message>) {
    *WINDOW
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(input);
}

/// Brings the window to the front and opens `link` in it, when it is one of
/// Apple Music. Called from any thread; false until there is a window.
pub fn open_from_outside(link: &str) -> bool {
    let input = WINDOW
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let Some(input) = input else {
        return false;
    };
    if !crate::tray::show() {
        crate::chrome::raise();
    }
    // Opened again without anything to open: showing it is all there is to do.
    if link.is_empty() {
        return true;
    }
    input.send(Message::OutsideLink(link.to_string())).is_ok()
}

impl App {
    pub(crate) fn open_link(&mut self, url: &str) -> Task<Message> {
        match AppleLink::parse(url) {
            Some(link) => self.open_apple_link(link),
            None => {
                if let Err(error) = am_platform::open_url(url) {
                    self.error = Some(error.to_string());
                }
                Task::none()
            }
        }
    }

    /// A link that comes from another program is never sent on to the browser,
    /// which could send it back here.
    pub(crate) fn open_outside_link(&mut self, url: &str) -> Task<Message> {
        match AppleLink::parse(url) {
            Some(link) => self.open_apple_link(link),
            None => {
                self.error = Some(tr("This link doesn’t lead to anything on Apple Music.").into());
                Task::none()
            }
        }
    }

    fn open_apple_link(&mut self, link: AppleLink) -> Task<Message> {
        match link {
            AppleLink::Album { id, song } => {
                self.linked_song = song;
                Task::done(Message::OpenAlbum(id))
            }
            AppleLink::Song(id) => {
                let catalog = self.services.catalog.clone_refs();
                Task::perform(
                    async move {
                        let links = catalog.song_links(&id).await.map_err(|e| e.to_string())?;
                        Ok((id, links.album))
                    },
                    Message::LinkedSong,
                )
            }
            AppleLink::Playlist(id) => Task::done(Message::OpenPlaylist(id)),
            AppleLink::Artist { id, .. } => {
                let catalog = self.services.catalog.clone_refs();
                let asked = id.clone();
                Task::perform(
                    async move {
                        let page = catalog.apple_artist_page(&asked).await;
                        page.map(|page| page.name).map_err(|e| e.to_string())
                    },
                    move |result| Message::LinkedArtist { id, result },
                )
            }
            AppleLink::Station(id) => Task::done(Message::PlayStation(id)),
            AppleLink::Video(video) => self.open_video(video),
            AppleLink::Room(room) => self.open_room(room),
        }
    }

    /// The album of a song, with the song lit in it.
    pub(crate) fn linked_song(
        &mut self,
        result: Result<(String, Option<String>), String>,
    ) -> Task<Message> {
        match result {
            Ok((song, Some(album))) => {
                self.linked_song = Some(song);
                Task::done(Message::OpenAlbum(album))
            }
            Ok((_, None)) => Task::none(),
            Err(error) => {
                self.error = Some(error);
                Task::none()
            }
        }
    }

    pub fn album_on_screen(&self) -> Option<&str> {
        match &self.screen {
            Screen::Album(id) => Some(id),
            _ => None,
        }
    }

    /// The song the link of the open album was about.
    pub(crate) fn is_linked_song(&self, id: &str) -> bool {
        self.linked_song.as_deref() == Some(id)
    }

    fn open_room(&mut self, room: Room) -> Task<Message> {
        self.search.clear();
        let cleared = self.suggest();
        let (Room::Curator(id) | Room::Collection(id) | Room::Grouping(id)) = &room;
        let id = id.clone();
        let place = Item {
            kind: Kind::Category,
            id: id.clone(),
            title: String::new(),
            subtitle: String::new(),
            artwork: None,
            url: None,
            explicit: false,
            track: None,
        };
        self.search_state.pages.clear();
        self.search_state.category = Some((place, None));
        let catalog = self.services.catalog.clone_refs();
        let load = Task::perform(
            async move { catalog.apple_room(&room).await.map_err(|e| e.to_string()) },
            move |result| Message::Search(SearchMsg::RoomLoaded(id, result)),
        );
        Task::batch([cleared, self.navigate(Screen::Search), load])
    }

    pub(crate) fn open_video(&mut self, video: Video) -> Task<Message> {
        self.update_video(VideoMsg::Open(video))
    }
}

/// The name of a band alone can be ambiguous. Prefer the recording's linked
/// pages, and use this only for a missing relationship or a text-only share.
impl App {
    pub(crate) fn find_credit(&self, artist: String, album: Option<String>) -> Task<Message> {
        let term = match &album {
            Some(title) => format!("{title} {artist}").trim().to_string(),
            None => artist.clone(),
        };
        if term.trim().is_empty() {
            return Task::none();
        }
        let local = match &album {
            None if !self.tracks_of_artist(&artist).is_empty() => {
                Some(Message::OpenArtist(artist.clone()))
            }
            Some(title) => self
                .library
                .albums
                .iter()
                .find(|a| {
                    a.title.eq_ignore_ascii_case(title) && a.artist.eq_ignore_ascii_case(&artist)
                })
                .map(|a| Message::OpenAlbum(a.id.0.clone())),
            _ => None,
        };
        let fallback = local.unwrap_or_else(|| Message::SearchMusic(term.clone()));
        let Some(apple) = self.services.apple.read().clone() else {
            return Task::done(fallback);
        };
        Task::perform(
            async move {
                let results = tokio::time::timeout(
                    std::time::Duration::from_secs(8),
                    apple.search_page(&term),
                )
                .await
                .ok()?
                .ok()?;
                matching_credit(
                    &artist,
                    album.as_deref(),
                    results.iter().flat_map(|s| &s.items),
                )
            },
            move |page| page.unwrap_or(fallback),
        )
    }
}

fn matching_credit<'a>(
    artist: &str,
    album: Option<&str>,
    items: impl Iterator<Item = &'a Item>,
) -> Option<Message> {
    let same = |a: &str, b: &str| a.trim().to_lowercase() == b.trim().to_lowercase();
    let mut matches = items.filter(|i| match album {
        None => i.kind == Kind::Artist && same(&i.title, artist),
        Some(title) => i.kind == Kind::Album && same(&i.title, title) && same(&i.subtitle, artist),
    });
    let item = matches.next()?;
    if matches.any(|other| other.id != item.id) {
        return None;
    }
    Some(match album {
        None => Message::OpenArtistPage {
            id: item.id.clone(),
            name: item.title.clone(),
        },
        Some(_) => Message::OpenAlbum(item.id.clone()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_only_unambiguous_catalog_credits() {
        let artist = Item {
            kind: Kind::Artist,
            id: "1".into(),
            title: "Studio Aurora".into(),
            subtitle: String::new(),
            artwork: None,
            url: None,
            explicit: false,
            track: None,
        };
        let album = Item {
            kind: Kind::Album,
            id: "2".into(),
            title: "Chromatic Studies".into(),
            subtitle: artist.title.clone(),
            ..artist.clone()
        };
        let other = Item {
            id: "3".into(),
            ..artist.clone()
        };
        let items = [&artist, &album, &artist];
        assert!(
            matches!(matching_credit("Studio Aurora",None,items.into_iter()),Some(Message::OpenArtistPage{id,..}) if id=="1")
        );
        assert!(
            matches!(matching_credit("studio aurora",Some("Chromatic Studies"),items.into_iter()),Some(Message::OpenAlbum(id)) if id=="2")
        );
        assert!(matching_credit(
            "Different artist",
            Some("Chromatic Studies"),
            items.into_iter()
        )
        .is_none());
        assert!(matching_credit("Studio Aurora", None, [&artist, &other].into_iter()).is_none());
    }
}
