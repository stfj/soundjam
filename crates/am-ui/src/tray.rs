//! The icon next to the clock, from which a hidden window comes back. It is
//! there only while a setting asks for it.
//!
//! The dispatcher tells what to show ([`sync`]), the thread of the window does
//! it ([`take`], [`apply`]): the icon belongs to that thread, also when no
//! frame is drawn.

use std::sync::atomic::{AtomicBool, Ordering};

use parking_lot::Mutex;
use rust_glass::context::Waker;
use tokio::sync::mpsc::UnboundedSender;

use crate::lang::{self, fill, tr};
use crate::song_sound::{Sleep, SoundMsg};
use crate::{App, Message};

#[cfg(any(windows, target_os = "macos"))]
#[path = "tray/icon.rs"]
mod native;
#[cfg(target_os = "linux")]
#[path = "tray/linux.rs"]
mod native;
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod native {
    pub fn apply(_shown: super::Shown) {}
    pub fn there() -> bool {
        false
    }
}

pub(crate) use native::there;

/// The name shown with the icon.
const NAME: &str = "Soundjam";

/// What the icon and its menu depend on.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Shown {
    /// A setting wants the icon.
    pub on: bool,
    /// The window is hidden.
    hidden: bool,
    /// The song in the player, or the station.
    song: Option<am_core::Track>,
    /// The song can be a favourite: a station is not a song to keep.
    keeps: bool,
    favourite: bool,
    shuffle: bool,
    sleep: Option<Left>,
    playing: bool,
    /// The texts change with it.
    language: usize,
    /// An update waits for the app to close.
    pub leaving: bool,
}

/// What the sleep timer waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Left {
    Minutes(u64),
    EndOfSong,
}

/// The entries of the menu.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Entry {
    Window,
    /// The title of the song, only to read.
    Song,
    TogglePlay,
    Previous,
    Next,
    Favourite,
    Shuffle,
    /// It opens the menu of [`Shown::timer`].
    Timer,
    Sleep(Option<Sleep>),
    Quit,
}

/// How a line of the menu is drawn.
pub(crate) struct Line {
    pub entry: Entry,
    /// As it is read: `&` and `_` are not marked for the system.
    pub text: String,
    pub enabled: bool,
    /// For the entries with a mark, whether it is there.
    pub checked: Option<bool>,
}

impl Line {
    fn new(entry: Entry, text: impl Into<String>, enabled: bool) -> Self {
        Self {
            entry,
            text: text.into(),
            enabled,
            checked: None,
        }
    }
}

/// Longer titles would make the menu as wide as the screen.
const LONGEST: usize = 48;

fn shortened(text: &str) -> String {
    if text.chars().count() <= LONGEST {
        return text.to_owned();
    }
    let start: String = text.chars().take(LONGEST - 1).collect();
    format!("{}…", start.trim_end())
}

impl Entry {
    /// Whether a line separates it from the one before.
    fn starts_group(self) -> bool {
        matches!(
            self,
            Self::Song | Self::Favourite | Self::Quit | Self::Sleep(None)
        )
    }
}

impl Shown {
    fn of(app: &App) -> Self {
        let ui = app.config().ui;
        Self {
            on: ui.close_to_tray || ui.minimise_to_tray,
            hidden: hidden(),
            keeps: app.now.is_some() && !app.on_radio(),
            favourite: app
                .now
                .as_ref()
                .is_some_and(|track| app.favourite_ids.contains(&track.id.0)),
            shuffle: app.shuffle,
            sleep: match app.sleeps_in() {
                Some(minutes) => Some(Left::Minutes(minutes)),
                None => app.sleeps().then_some(Left::EndOfSong),
            },
            song: app.now.clone(),
            playing: app.transport == am_audio::Transport::Playing,
            language: lang::current(),
            leaving: app.updater.status == crate::update::Status::Ready,
        }
    }

    /// The lines of the menu. They are always the same, so that the system changes
    /// them in place while the menu is open.
    fn menu(&self) -> Vec<Line> {
        let window = if self.hidden {
            tr("Show Window")
        } else {
            tr("Hide Window")
        };
        let song = match &self.song {
            Some(track) if track.artist.is_empty() => shortened(&track.title),
            Some(track) => shortened(&format!("{} – {}", track.title, track.artist)),
            None => NAME.into(),
        };
        let toggle = if self.playing {
            tr("Pause")
        } else {
            tr("Play")
        };
        let favourite = if self.favourite && self.keeps {
            tr("Remove from Favourites")
        } else {
            tr("Add to Favourites")
        };
        let timer = match self.sleep {
            Some(Left::Minutes(minutes)) => fill("Music stops in {0} minutes", &[&minutes]),
            Some(Left::EndOfSong) => tr("Music stops at the end of this song").into(),
            None => tr("Sleep timer").into(),
        };
        let on = self.song.is_some();
        vec![
            Line::new(Entry::Window, window, true),
            Line::new(Entry::Song, song, false),
            Line::new(Entry::TogglePlay, toggle, on),
            Line::new(Entry::Previous, tr("Previous"), on),
            Line::new(Entry::Next, tr("Next"), on),
            Line::new(Entry::Favourite, favourite, self.keeps),
            Line {
                checked: Some(self.shuffle),
                ..Line::new(Entry::Shuffle, tr("Shuffle"), true)
            },
            Line::new(Entry::Timer, timer, true),
            Line::new(Entry::Quit, tr("Quit"), true),
        ]
    }

    /// The menu inside the one of the sleep timer.
    fn timer(&self) -> Vec<Line> {
        let minutes = [15, 30, 45, 60, 90].map(|minutes| {
            let entry = Entry::Sleep(Some(Sleep::After(minutes)));
            Line::new(entry, fill("{0} minutes", &[&minutes]), true)
        });
        let end = Entry::Sleep(Some(Sleep::EndOfSong));
        let off = tr("Turn off the timer");
        minutes
            .into_iter()
            .chain([
                Line::new(end, tr("End of the song"), true),
                Line::new(Entry::Sleep(None), off, self.sleep.is_some()),
            ])
            .collect()
    }
}

/// What the window has to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Order {
    Show,
    Hide,
    Quit,
}

#[derive(Default)]
struct State {
    waker: Option<Waker>,
    input: Option<UnboundedSender<Message>>,
    shown: Shown,
    /// `shown` changed since the window saw it.
    fresh: bool,
    orders: Vec<Order>,
}

static STATE: Mutex<State> = Mutex::new(State {
    waker: None,
    input: None,
    shown: Shown {
        on: false,
        hidden: false,
        song: None,
        keeps: false,
        favourite: false,
        shuffle: false,
        sleep: None,
        playing: false,
        language: 0,
        leaving: false,
    },
    fresh: false,
    orders: Vec::new(),
});
/// The window is hidden, and only the icon is left.
static HIDDEN: AtomicBool = AtomicBool::new(false);
static LEAVING: AtomicBool = AtomicBool::new(false);
static MISSING: AtomicBool = AtomicBool::new(false);

/// Whether the window hides instead of closing or being minimised. Never
/// without an icon to bring it back, and never when the app has to close.
pub(crate) fn hides(chosen: bool, leaving: bool, there: impl FnOnce() -> bool) -> bool {
    chosen && !leaving && there()
}

/// From now on there is a window that takes orders.
pub(crate) fn install(waker: Option<Waker>, input: UnboundedSender<Message>) {
    let mut state = STATE.lock();
    state.waker = waker;
    state.input = Some(input);
}

/// Tells the icon what `app` is doing, when that changed.
pub(crate) fn sync(app: &App) {
    let shown = Shown::of(app);
    {
        let mut state = STATE.lock();
        if state.shown == shown {
            return;
        }
        state.shown = shown;
        state.fresh = true;
    }
    wake();
}

/// Has the window look at [`take`] again.
fn wake() {
    let waker = STATE.lock().waker.clone();
    if let Some(waker) = waker {
        waker.wake();
    }
}

fn order(order: Order) {
    STATE.lock().orders.push(order);
    wake();
}

/// What changed for the icon, and what the window has to do.
pub(crate) fn take() -> (Option<Shown>, Vec<Order>) {
    let mut state = STATE.lock();
    let fresh = std::mem::take(&mut state.fresh);
    (
        fresh.then(|| state.shown.clone()),
        std::mem::take(&mut state.orders),
    )
}

/// Adds, changes or removes the icon. Only from the thread of the window.
pub(crate) fn apply(shown: Shown) {
    native::apply(shown);
}

/// An entry of the menu was chosen.
fn chosen(entry: Entry) {
    let message = match entry {
        Entry::Window if hidden() => return order(Order::Show),
        Entry::Window => return order(Order::Hide),
        Entry::Quit => return order(Order::Quit),
        Entry::TogglePlay => Message::TogglePlay,
        Entry::Previous => Message::Previous,
        Entry::Next => Message::Next,
        Entry::Shuffle => Message::ToggleShuffle,
        Entry::Sleep(sleep) => Message::Sound(SoundMsg::Sleep(sleep)),
        Entry::Favourite => {
            let song = STATE.lock().shown.song.clone();
            match song {
                Some(track) => Message::ToggleFavourite(Box::new(track)),
                None => return,
            }
        }
        // One is only read, the other only opens.
        Entry::Song | Entry::Timer => return,
    };
    if let Some(input) = &STATE.lock().input {
        let _ = input.send(message);
    }
}

/// Brings a hidden window back, from any thread. False when it isn't hidden.
pub(crate) fn show() -> bool {
    let hidden = hidden();
    if hidden {
        order(Order::Show);
    }
    hidden
}

pub(crate) fn hidden() -> bool {
    HIDDEN.load(Ordering::Acquire)
}

/// Called right before the window is hidden or shown.
pub(crate) fn set_hidden(on: bool) {
    HIDDEN.store(on, Ordering::Release);
    #[cfg(target_os = "macos")]
    native::app_hidden(on);
}

/// The user chose to quit: from now on closing really closes.
pub(crate) fn leave() {
    LEAVING.store(true, Ordering::Release);
}

pub(crate) fn leaving() -> bool {
    LEAVING.load(Ordering::Acquire)
}

/// A setting wants the icon, but this desktop has no place for it.
pub(crate) fn missing() -> bool {
    MISSING.load(Ordering::Acquire)
}

pub(crate) fn check_missing() {
    let on = STATE.lock().shown.on;
    MISSING.store(on && !there(), Ordering::Release);
}

/// The icon of the app as `size` × `size` pixels in RGBA order.
fn picture(size: u32) -> Option<Vec<u8>> {
    let icon = crate::app_icon::load()?;
    let icon = image::RgbaImage::from_raw(icon.width, icon.height, icon.rgba)?;
    let filter = image::imageops::FilterType::Lanczos3;
    Some(image::imageops::resize(&icon, size, size, filter).into_raw())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_hides_only_when_it_can_come_back() {
        assert!(hides(true, false, || true));
        assert!(!hides(true, false, || false), "no icon to bring it back");
        assert!(!hides(true, true, || true), "quit from the menu");
        assert!(!hides(false, false, || panic!("not asked when off")));
    }

    #[test]
    fn the_menu_follows_the_window_and_the_song() {
        lang::tests::only_here("en-GB");
        let shown = Shown::default();
        let texts = |shown: &Shown| -> Vec<String> {
            shown.menu().into_iter().map(|line| line.text).collect()
        };
        assert_eq!(
            texts(&shown),
            [
                "Hide Window",
                NAME,
                "Play",
                "Previous",
                "Next",
                "Add to Favourites",
                "Shuffle",
                "Sleep timer",
                "Quit"
            ]
        );
        // Without a song nothing of it can be chosen.
        let on = |shown: &Shown| -> Vec<bool> {
            shown.menu().into_iter().map(|line| line.enabled).collect()
        };
        assert_eq!(
            on(&shown),
            [true, false, false, false, false, false, true, true, true]
        );
        let playing = Shown {
            hidden: true,
            song: Some(song("Rock & Roll", "Led Zeppelin")),
            keeps: true,
            favourite: true,
            shuffle: true,
            sleep: Some(Left::Minutes(15)),
            playing: true,
            ..shown
        };
        assert_eq!(
            texts(&playing)[..3],
            ["Show Window", "Rock & Roll – Led Zeppelin", "Pause"]
        );
        assert_eq!(
            texts(&playing)[5..8],
            [
                "Remove from Favourites",
                "Shuffle",
                "Music stops in 15 minutes"
            ]
        );
        assert_eq!(playing.menu()[6].checked, Some(true));
        // The title is only read.
        assert!(playing
            .menu()
            .iter()
            .all(|line| line.enabled != (line.entry == Entry::Song)));
        // A station plays, but can't be a favourite.
        let station = Shown {
            keeps: false,
            ..playing.clone()
        };
        assert_eq!(texts(&station)[5], "Add to Favourites");
        assert!(!station.menu()[5].enabled);
        lang::tests::only_here("it");
        assert_eq!(texts(&playing)[8], "Esci");
    }

    fn song(title: &str, artist: &str) -> am_core::Track {
        am_core::Track {
            title: title.into(),
            artist: artist.into(),
            ..crate::glass::preview_tests::track(1)
        }
    }

    #[test]
    fn the_timer_is_turned_off_only_when_it_is_on() {
        let off = |sleep| {
            let lines = Shown {
                sleep,
                ..Shown::default()
            }
            .timer();
            let last = lines.last().expect("a line");
            assert_eq!(last.entry, Entry::Sleep(None));
            last.enabled
        };
        assert!(!off(None));
        assert!(off(Some(Left::EndOfSong)));
        assert!(off(Some(Left::Minutes(3))));
    }

    #[test]
    fn a_long_title_is_cut_between_letters() {
        assert_eq!(shortened("Più"), "Più");
        let long = shortened(&"è".repeat(200));
        assert_eq!(long.chars().count(), LONGEST);
        assert!(long.ends_with('…'));
    }

    #[tokio::test]
    async fn the_icon_is_wanted_only_with_a_setting() {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        assert!(!Shown::of(&app).on);
        for (closed, minimised) in [(true, false), (false, true), (true, true)] {
            let _ = app.dispatch(Message::SetTray { closed, minimised });
            let ui = app.config().ui;
            assert_eq!((ui.close_to_tray, ui.minimise_to_tray), (closed, minimised));
            assert!(Shown::of(&app).on);
        }
        let _ = app.reset_settings(crate::preferences::Page::General);
        assert!(!Shown::of(&app).on);
        app.services.engine.shutdown();
    }

    #[test]
    fn the_picture_has_the_size_asked_for() {
        assert_eq!(picture(16).expect("icon").len(), 16 * 16 * 4);
    }
}
