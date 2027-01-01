//! Loading the page of a catalog artist.

use crate::lang::fill;
use std::collections::{HashMap, HashSet};

use am_applemusic::artist::{ArtistCard, ArtistPage, CardLink};
use rust_glass::icon::Icon;

use crate::{App, Message, Screen, Task};

/// Pages kept so that "back" finds them without retaining an unbounded set.
const KEPT: usize = 8;
/// Cards left after the first one shown when the next ones are asked for: a few
/// clicks of the arrow in the widest window.
const AHEAD: usize = 20;

#[derive(Default)]
pub(crate) struct Artists {
    /// By name, which is what `Screen::Artist` carries.
    pub pages: HashMap<String, ArtistPage>,
    pub loading: Option<String>,
    /// First card shown, per artist and row.
    pub first: HashMap<(String, usize), usize>,
    /// Cards on their way, by where Apple has them.
    more: HashSet<String>,
    /// Whose "i" panel is open.
    pub info: Option<String>,
    /// Whose favourite state is on its way to Apple.
    favouring: Option<String>,
    /// Least recently used first; the last entry is the current page.
    order: Vec<String>,
    /// Catalog ids remain available even after a page is evicted, so Back can
    /// reload it without keeping the page itself in memory.
    ids: HashMap<String, String>,
}

impl Artists {
    fn touch(&mut self, name: &str) {
        self.order.retain(|entry| entry != name);
        self.order.push(name.to_string());
    }

    pub(crate) fn remove_page(&mut self, name: &str) {
        self.pages.remove(name);
        self.order.retain(|entry| entry != name);
        self.first.retain(|(artist, _), _| artist != name);
    }

    pub(crate) fn remove_route(&mut self, name: &str) {
        self.remove_page(name);
        self.ids.remove(name);
    }

    fn make_room(&mut self) {
        if self.pages.len() < KEPT {
            return;
        }
        let oldest = self
            .order
            .first()
            .cloned()
            .or_else(|| self.pages.keys().next().cloned());
        if let Some(oldest) = oldest {
            self.remove_page(&oldest);
        }
    }
}

impl App {
    pub(crate) fn open_artist_route(&mut self, name: String) -> Task<Message> {
        match self.artists.ids.get(&name).cloned() {
            Some(id) => self.open_artist_page(id, name),
            None => self.update(Message::OpenArtist(name)),
        }
    }

    pub(crate) fn open_artist_page(&mut self, id: String, name: String) -> Task<Message> {
        self.error = None;
        self.artists.ids.insert(name.clone(), id.clone());
        let navigate = self.navigate(Screen::Artist(name.clone()));
        if self
            .artists
            .pages
            .get(&name)
            .is_some_and(|page| page.id == id)
        {
            self.artists.touch(&name);
            return Task::batch([navigate, self.look_up_release(&name)]);
        }
        self.artists.remove_page(&name);
        self.artists.loading = Some(name.clone());
        let catalog = self.services.catalog.clone_refs();
        let load = Task::perform(
            async move {
                catalog
                    .apple_artist_page(&id)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |result| Message::ArtistLoaded {
                name: name.clone(),
                result: result.map(Box::new),
            },
        );
        Task::batch([navigate, load])
    }

    /// Asks Apple whether the release on the card of an artist's page is in the
    /// library already.
    pub(crate) fn look_up_release(&mut self, name: &str) -> Task<Message> {
        let page = self.artists.pages.get(name);
        let release = page.and_then(|page| page.featured.as_ref());
        match release.map(|release| release.card.link.clone()) {
            Some(CardLink::Album(id)) => self.look_up_library("albums", id),
            _ => Task::none(),
        }
    }

    pub(crate) fn artist_loaded(&mut self, name: String, result: Result<Box<ArtistPage>, String>) {
        if result
            .as_ref()
            .is_ok_and(|page| self.artists.ids.get(&name).is_some_and(|id| id != &page.id))
        {
            return;
        }
        if self.artists.loading.as_ref() == Some(&name) {
            self.artists.loading = None;
        }
        match result {
            Ok(page) => {
                if !self.artists.pages.contains_key(&name) {
                    self.artists.make_room();
                }
                self.artists.pages.insert(name.clone(), *page);
                self.artists.touch(&name);
            }
            Err(error) => self.error = Some(error),
        }
    }

    /// Turns a row to another card, and asks for more of them near its end.
    pub(crate) fn turn_artist_row(
        &mut self,
        name: String,
        row: usize,
        first: usize,
    ) -> Task<Message> {
        self.artists.first.insert((name.clone(), row), first);
        // Row 0 is the top songs.
        let Some(index) = row.checked_sub(1) else {
            return Task::none();
        };
        let page = self.artists.pages.get(&name);
        let Some(shelf) = page.and_then(|page| page.shelves.get(index)) else {
            return Task::none();
        };
        let Some(next) = shelf.next.clone() else {
            return Task::none();
        };
        if first + AHEAD < shelf.cards.len() || !self.artists.more.insert(next.clone()) {
            return Task::none();
        }
        let (view, shape) = (shelf.view, shelf.shape);
        let catalog = self.services.catalog.clone_refs();
        let from = next.clone();
        Task::perform(
            async move {
                catalog
                    .apple_artist_cards(view, shape, &from)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |result| Message::ArtistCardsLoaded {
                artist: name.clone(),
                row,
                from: next.clone(),
                result,
            },
        )
    }

    pub(crate) fn artist_cards_loaded(
        &mut self,
        name: &str,
        row: usize,
        from: &str,
        result: Result<(Vec<ArtistCard>, Option<String>), String>,
    ) {
        self.artists.more.remove(from);
        let page = self.artists.pages.get_mut(name);
        let shelf = page.and_then(|page| page.shelves.get_mut(row.checked_sub(1)?));
        // The page may have been loaded again in the meantime.
        let Some(shelf) = shelf.filter(|shelf| shelf.next.as_deref() == Some(from)) else {
            return;
        };
        match result {
            Ok((cards, next)) => {
                shelf.cards.extend(cards);
                shelf.next = next;
            }
            // The next click on the arrow asks again.
            Err(error) => self.error = Some(error),
        }
    }

    /// Shown at once; a refusal takes it back.
    pub(crate) fn toggle_favourite_artist(&mut self, name: String) -> Task<Message> {
        if self.artists.favouring.is_some() {
            return Task::none();
        }
        let Some(page) = self.artists.pages.get_mut(&name) else {
            return Task::none();
        };
        let Some(before) = page.favourite else {
            return Task::none();
        };
        page.favourite = Some(!before);
        let id = page.id.clone();
        self.artists.favouring = Some(name.clone());
        let catalog = self.services.catalog.clone_refs();
        Task::perform(
            async move {
                catalog
                    .set_apple_favourite_artist(&id, !before)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |result| Message::ArtistFavourited {
                name: name.clone(),
                favourite: !before,
                result,
            },
        )
    }

    pub(crate) fn artist_favourited(
        &mut self,
        name: String,
        favourite: bool,
        result: Result<(), String>,
    ) {
        self.artists.favouring = None;
        match result {
            Ok(()) if favourite => {
                self.notify(Icon::Star, fill("{0} is in your favourites", &[&name]));
            }
            Ok(()) => {
                self.notify(
                    Icon::StarOutline,
                    fill("{0} is no longer in your favourites", &[&name]),
                );
            }
            Err(error) => {
                if let Some(page) = self.artists.pages.get_mut(&name) {
                    page.favourite = Some(!favourite);
                }
                self.error = Some(fill("Favourites not updated: {0}", &[&error]));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use am_applemusic::artist::{ArtistShelf, CardShape};

    #[tokio::test]
    async fn a_refused_favourite_is_taken_back() {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        let page = ArtistPage {
            id: "7".into(),
            name: "Name".into(),
            favourite: Some(false),
            ..ArtistPage::default()
        };
        app.artists.pages.insert("Name".into(), page);
        let state = |app: &App| app.artists.pages["Name"].favourite;

        let _ = app.toggle_favourite_artist("Name".into());
        assert_eq!(state(&app), Some(true));
        // A second click waits for the answer to the first one.
        let _ = app.toggle_favourite_artist("Name".into());
        assert_eq!(state(&app), Some(true));

        app.artist_favourited("Name".into(), true, Err("no".into()));
        assert_eq!(state(&app), Some(false));
        assert!(app.error.is_some());

        let _ = app.toggle_favourite_artist("Name".into());
        app.artist_favourited("Name".into(), true, Ok(()));
        assert_eq!(state(&app), Some(true));
    }

    #[tokio::test]
    async fn a_row_asks_for_more_cards_near_its_end() {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        let cards = |range: std::ops::Range<usize>| -> Vec<ArtistCard> {
            let card = |index: usize| ArtistCard {
                title: index.to_string(),
                subtitle: String::new(),
                artwork: None,
                link: CardLink::Album(index.to_string()),
            };
            range.map(card).collect()
        };
        let page = ArtistPage {
            name: "Name".into(),
            shelves: vec![ArtistShelf {
                title: "Singles & EPs".into(),
                shape: CardShape::Cover,
                cards: cards(0..100),
                view: "singles",
                next: Some("/100".into()),
            }],
            ..ArtistPage::default()
        };
        app.artists.pages.insert("Name".into(), page);
        let shelf = |app: &App| {
            let shelf = &app.artists.pages["Name"].shelves[0];
            (shelf.cards.len(), shelf.next.clone())
        };
        let asking = |app: &App| app.artists.more.contains("/100");

        // The top songs, then a card far from the end.
        let _ = app.turn_artist_row("Name".into(), 0, 95);
        let _ = app.turn_artist_row("Name".into(), 1, 5);
        assert!(!asking(&app));
        let _ = app.turn_artist_row("Name".into(), 1, 80);
        assert!(asking(&app));

        // A refusal keeps the cards, and the next click asks again.
        app.artist_cards_loaded("Name", 1, "/100", Err("no".into()));
        assert_eq!(shelf(&app), (100, Some("/100".into())));
        assert!(app.error.is_some() && !asking(&app));
        let _ = app.turn_artist_row("Name".into(), 1, 85);
        assert!(asking(&app));

        // The same answer twice counts once.
        for _ in 0..2 {
            app.artist_cards_loaded("Name", 1, "/100", Ok((cards(100..132), None)));
            assert_eq!(shelf(&app), (132, None));
        }
        let _ = app.turn_artist_row("Name".into(), 1, 130);
        assert!(app.artists.more.is_empty());
    }
}
