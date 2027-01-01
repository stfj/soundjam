//! A separate Spotify Connect controller. Spotify owns playback and the queue.
mod api;
mod client;
mod oauth;
#[cfg(test)]
mod tests;

use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

use crate::{App, Message, Task};
pub(crate) use api::{cover_url, Command, Item, Kind, Page, View};
use api::{Device, List, Player};
use client::Session;
pub(crate) use oauth::REDIRECT;

type Result<T> = std::result::Result<T, &'static str>;
const OFFLINE: &str = "Couldn’t reach Spotify. Check your connection and try again.";
const FILE: &str = "spotify.dat";

/// Used by the desktop --logout command even if a session is unreadable.
pub fn clear_spotify_session(dir: &Path) -> std::result::Result<(), &'static str> {
    client::remove(&dir.join(FILE))
}

fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

#[derive(Debug, Clone)]
pub enum Action {
    Choose,
    Back,
    Login(String),
    Authorized(u64, Result<Arc<Session>>),
    Switch,
    SignOut,
    Browse(Page),
    Loaded(u64, Result<List>),
    Devices,
    DevicesReady(u64, Result<Vec<Device>>),
    Control(Command),
    Controlled(u64, Result<()>),
    Playing(u64, Result<Player>),
    Refresh,
}

impl Action {
    pub(crate) fn message(self) -> Message {
        Message::Spotify(Box::new(self))
    }
}

#[derive(Default)]
pub(crate) struct Spotify {
    pub visible: bool,
    pub unreadable: bool,
    session: Option<Arc<Session>>,
    pending: Option<Arc<Session>>,
    cancel: Option<oneshot::Sender<()>>,
    // Separate generations for callbacks, navigation and the player. An old
    // response cannot overwrite a new search, device transfer or sign-out.
    generation: u64,
    navigation: u64,
    playback: u64,
    pub error: Option<&'static str>,
    pub page: Page,
    pub previous: Option<Page>,
    pub list: List,
    pub loading: bool,
    pub list_error: Option<&'static str>,
    pub player: Player,
    pub poll_error: Option<&'static str>,
    pub player_error: Option<&'static str>,
    pub controlling: bool,
    polling: bool,
    next_poll: Option<Instant>,
    pub devices: Option<Vec<Device>>,
    pub finding: bool,
}

impl Spotify {
    #[cfg(test)]
    pub(crate) fn fixture(dir: &Path) -> Self {
        let mut state = Self {
            visible: true,
            session: Some(Arc::new(Session::fixture(dir.join(FILE)))),
            ..Self::default()
        };
        state.list.items = ["Chromatic Studies", "Blue Hour", "New Shapes", "Honeycomb"].into_iter().enumerate().map(|(i,title)| {
            Item::parse(&serde_json::json!({"id": i.to_string(), "name": title, "artists":[{"name":"Studio Aurora"}],"album":{"name":"Soft Focus"}}), Kind::Track).unwrap()
        }).collect();
        state.player = Player {
            device: Some("Studio".into()),
            track: Some(state.list.items[0].clone()),
            playing: true,
        };
        state
    }

    pub(crate) fn load(dir: &Path, has_apple: bool) -> Self {
        let path = dir.join(FILE);
        let mut state = Self::default();
        if !has_apple && path.exists() {
            state.visible = true;
            match Session::restore(&path) {
                Ok(session) => state.session = Some(session),
                Err(error) => {
                    state.unreadable = true;
                    state.error = Some(error);
                }
            }
        }
        state
    }

    pub fn connected(&self) -> bool {
        self.session.is_some()
    }
    pub fn switching(&self) -> bool {
        self.pending.is_some()
    }
    pub fn authorizing(&self) -> bool {
        self.cancel.is_some()
    }

    fn reset(&mut self) {
        // Dropping the sender closes the pending listener immediately.
        *self = Self {
            generation: self.generation + 1,
            navigation: self.navigation + 1,
            playback: self.playback + 1,
            ..Default::default()
        };
    }

    pub(crate) fn start(&mut self) -> Task<Message> {
        self.visible = true;
        Task::batch([self.browse(Page::default()), self.poll()])
    }

    fn browse(&mut self, page: Page) -> Task<Message> {
        let Some(session) = self.session.clone() else {
            return Task::none();
        };
        if !matches!(page.view, View::Collection(_)) {
            self.previous = None;
        } else if !matches!(self.page.view, View::Collection(_)) {
            self.previous = Some(self.page.clone());
        }
        self.page = page.clone();
        self.navigation += 1;
        self.list = List::default();
        self.list_error = None;
        self.loading = true;
        let request = self.navigation;
        Task::perform(async move { page.load(&session).await }, move |result| {
            Action::Loaded(request, result).message()
        })
    }

    pub(crate) fn poll(&mut self) -> Task<Message> {
        if self.polling
            || self.controlling
            || self.next_poll.is_some_and(|next| next > Instant::now())
        {
            return Task::none();
        }
        let Some(session) = self.session.clone() else {
            return Task::none();
        };
        self.polling = true;
        let request = self.playback;
        Task::perform(async move { session.player().await }, move |result| {
            Action::Playing(request, result).message()
        })
    }

    fn update(&mut self, action: Action) -> Task<Message> {
        let Some(session) = self.session.clone() else {
            return Task::none();
        };
        match action {
            Action::Browse(page) => return self.browse(page),
            Action::Loaded(request, result) if request == self.navigation => {
                self.loading = false;
                match result {
                    Ok(list) => self.list = list,
                    Err(error) => self.list_error = Some(error),
                }
            }
            Action::Refresh => {
                self.next_poll = None;
                self.player_error = None;
                return Task::batch([self.browse(self.page.clone()), self.poll()]);
            }
            Action::Devices if !self.finding => {
                if self.devices.take().is_none() {
                    self.finding = true;
                    let generation = self.generation;
                    return Task::perform(async move { session.devices().await }, move |result| {
                        Action::DevicesReady(generation, result).message()
                    });
                }
            }
            Action::DevicesReady(generation, result) if generation == self.generation => {
                self.finding = false;
                match result {
                    Ok(devices) => self.devices = Some(devices),
                    Err(error) => self.player_error = Some(error),
                }
            }
            Action::Control(command) if !self.controlling => {
                self.playback += 1;
                self.controlling = true;
                self.polling = false;
                self.player_error = None;
                self.devices = None;
                let request = self.playback;
                let command = command.in_view(&self.page.view);
                return Task::perform(
                    async move { session.control(command).await },
                    move |result| Action::Controlled(request, result).message(),
                );
            }
            Action::Controlled(request, result) if request == self.playback => {
                self.controlling = false;
                self.player_error = result.err();
                // Connect commands are asynchronous. Wait for the receiver to
                // apply the command before reading its actual playback state.
                self.next_poll = Some(Instant::now() + Duration::from_millis(750));
            }
            Action::Playing(request, result) if request == self.playback => {
                self.polling = false;
                let delay = match result {
                    Ok(player) => {
                        self.poll_error = None;
                        self.player = player;
                        if self.player.playing {
                            10
                        } else {
                            30
                        }
                    }
                    Err(error) => {
                        self.poll_error = Some(error);
                        60
                    }
                };
                self.next_poll = Some(Instant::now() + Duration::from_secs(delay));
            }
            _ => {}
        }
        Task::none()
    }
}

impl App {
    pub(crate) fn update_spotify(&mut self, action: Action) -> Task<Message> {
        let state = &mut self.spotify;
        match action {
            Action::Choose if !state.visible && !self.account_busy => {
                state.visible = true;
            }
            Action::SignOut if state.unreadable => {
                if let Err(error) = clear_spotify_session(&self.services.paths.data_dir) {
                    state.error = Some(error);
                } else {
                    state.reset();
                }
            }
            Action::Back if !state.connected() => {
                if state.unreadable {
                    state.cancel = None;
                    state.pending = None;
                    state.generation += 1;
                } else {
                    state.reset();
                }
            }
            Action::Login(id) if state.visible && !state.authorizing() && !state.connected() => {
                let id = id.trim().to_owned();
                if !valid_id(&id) {
                    state.error =
                        Some("Enter the 32-character Client ID from your Spotify app settings.");
                    return Task::none();
                }
                let path = self.services.paths.data_dir.join(FILE);
                let (cancel, cancelled) = oneshot::channel();
                state.cancel = Some(cancel);
                state.error = None;
                state.generation += 1;
                let generation = state.generation;
                let login = async move {
                    tokio::select! {
                        biased;
                        _ = cancelled => Err("Sign-in cancelled."),
                        result = Session::login(id, path) => result,
                    }
                };
                return Task::perform(login, move |result| {
                    Action::Authorized(generation, result).message()
                });
            }
            Action::Authorized(generation, result)
                if generation == state.generation && state.authorizing() =>
            {
                state.cancel = None;
                match result {
                    Ok(session) => {
                        state.pending = Some(session);
                        if self.services.apple.read().is_none()
                            && !self.services.session.path().exists()
                        {
                            return self.update_spotify(Action::Switch);
                        }
                    }
                    Err(error) => state.error = Some(error),
                }
            }
            Action::Switch if state.pending.is_some() => {
                let session = state.pending.as_ref().unwrap().clone();
                let switching =
                    self.services.apple.read().is_some() || self.services.session.path().exists();
                if let Err(error) = session.save() {
                    state.error = Some(error);
                    if !switching {
                        state.pending = None;
                    }
                    return Task::none();
                }
                if switching {
                    drop(self.update(Message::DisconnectAccount));
                    if self.services.apple.read().is_some() || self.services.session.path().exists()
                    {
                        let _ = session.close();
                        self.spotify.error = Some("Couldn’t sign out of Apple Music. Check folder permissions and try again.");
                        self.spotify.pending = None;
                        return Task::none();
                    }
                }
                self.stop_playback();
                self.spotify.reset();
                self.spotify.session = Some(session);
                return self.spotify.start();
            }
            Action::SignOut if state.connected() => {
                if let Err(error) = state.session.as_ref().unwrap().close() {
                    state.error = Some(error);
                } else {
                    state.reset();
                }
            }
            _ => return state.update(action),
        }
        Task::none()
    }
}
