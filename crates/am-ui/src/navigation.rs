//! Going back to the pages seen before, and forward again to those left.

use crate::preferences::Page;
use crate::{App, Message, Screen, Task, MAX_HISTORY};

/// A page left with Back.
pub(crate) struct Ahead {
    screen: Screen,
    /// The section, when the page is Settings.
    section: Option<Page>,
}

impl App {
    /// Keeps the page on screen for Back.
    pub(crate) fn remember_page(&mut self) {
        self.history.push(self.screen.clone());
        let excess = self.history.len().saturating_sub(MAX_HISTORY);
        self.history.drain(..excess);
    }

    pub(crate) fn back(&mut self) -> Task<Message> {
        let left = Ahead {
            screen: self.screen.clone(),
            section: self.preferences.page,
        };
        if self.screen == Screen::Settings && self.preferences.page.is_some() {
            let task = self.turn_settings(None);
            self.ahead.push(left);
            return task;
        }
        let Some(previous) = self.history.pop() else {
            return Task::none();
        };
        self.ahead.push(left);
        self.forwarded = false;
        self.reopen(previous)
    }

    /// Returns to the page last left with Back. Opening any other page forgets
    /// it.
    pub(crate) fn forward(&mut self) -> Task<Message> {
        let Some(next) = self.ahead.pop() else {
            return Task::none();
        };
        if self.screen == Screen::Settings && next.screen == Screen::Settings {
            return self.turn_settings(next.section);
        }
        self.remember_page();
        self.forwarded = true;
        self.reopen(next.screen)
    }

    /// Shows another section of Settings without forgetting the pages ahead.
    fn turn_settings(&mut self, section: Option<Page>) -> Task<Message> {
        let ahead = std::mem::take(&mut self.ahead);
        let task = self.open_settings(section, None);
        self.ahead = ahead;
        task
    }

    /// Shows a page seen before and loads what it needs. The page is asked for
    /// now, not with a message: one that arrives after another Back would open
    /// it again.
    fn reopen(&mut self, screen: Screen) -> Task<Message> {
        if Self::is_detail_screen(&self.screen) && !Self::is_detail_screen(&screen) {
            self.invalidate_detail();
        }
        if self.screen == Screen::Friends {
            self.friends.stop_matching();
        }
        self.screen = screen.clone();
        match screen {
            Screen::Album(id) => self.update(Message::OpenAlbum(id)),
            Screen::Playlist(id) => self.update(Message::OpenPlaylist(id)),
            Screen::Artist(name) => self.open_artist_route(name),
            other => self.load_screen(&other),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glass::preview_tests::services;

    async fn app() -> App {
        App::new(services().await).0
    }

    fn go(app: &mut App, messages: impl IntoIterator<Item = Message>) {
        for message in messages {
            drop(app.dispatch(message));
        }
    }

    #[tokio::test]
    async fn forward_returns_to_the_pages_left_with_back() {
        let mut app = app().await;
        app.screen = Screen::Home;
        let pages = [
            Screen::Search,
            Screen::Album("1".into()),
            Screen::Album("2".into()),
            Screen::Playlist("pl.1".into()),
            Screen::Artist("Nora Vale".into()),
        ];
        go(
            &mut app,
            [
                Message::Navigate(Screen::Search),
                Message::OpenAlbum("1".into()),
                Message::OpenAlbum("2".into()),
                Message::OpenPlaylist("pl.1".into()),
                Message::OpenArtist("Nora Vale".into()),
            ],
        );
        // Twice: going forward must leave the way back as it was.
        for _ in 0..2 {
            for page in pages.iter().rev() {
                assert_eq!(&app.screen, page);
                go(&mut app, [Message::Back]);
            }
            assert_eq!(app.screen, Screen::Home);
            assert!(!app.can_go_back());
            for page in &pages {
                go(&mut app, [Message::Forward]);
                assert_eq!(&app.screen, page);
                assert!(app.forwarded);
            }
            go(&mut app, [Message::Forward]);
            assert_eq!(app.screen, pages[4], "nothing further ahead");
        }
        go(&mut app, [Message::Back]);
        assert_eq!(app.detail_owner.as_deref(), Some("pl.1"));
        assert!(app.detail_loading, "its songs are asked for again");
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn opening_another_page_forgets_the_ones_ahead() {
        let mut app = app().await;
        app.screen = Screen::Home;
        go(
            &mut app,
            [
                Message::Navigate(Screen::Songs),
                Message::Back,
                // The page already on screen is no other page.
                Message::Navigate(Screen::Home),
            ],
        );
        assert_eq!(app.ahead.len(), 1);
        go(
            &mut app,
            [Message::Navigate(Screen::Albums), Message::Forward],
        );
        assert_eq!(app.screen, Screen::Albums);
        assert!(app.ahead.is_empty() && !app.forwarded);
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn sections_of_settings_are_pages_too() {
        let mut app = app().await;
        app.screen = Screen::Home;
        go(
            &mut app,
            [
                Message::Navigate(Screen::Settings),
                Message::OpenSettings(Page::Playback, None),
                Message::Back,
            ],
        );
        assert_eq!(app.preferences.page, None);
        go(&mut app, [Message::Back]);
        assert_eq!(app.screen, Screen::Home);
        go(&mut app, [Message::Forward]);
        assert_eq!(
            (&app.screen, app.preferences.page),
            (&Screen::Settings, None)
        );
        go(&mut app, [Message::Forward]);
        assert_eq!(app.preferences.page, Some(Page::Playback));
        assert!(app.ahead.is_empty());
        // Another section is another page.
        go(
            &mut app,
            [Message::Back, Message::OpenSettings(Page::About, None)],
        );
        go(&mut app, [Message::Forward]);
        assert_eq!(app.preferences.page, Some(Page::About));
        app.services.engine.shutdown();
    }
}
