//! Natural-language drafts for the existing playlist editor. No writes or
//! playback are triggered by a model response.
mod client;
use crate::{App, Message, Screen, Task};
use am_core::Track;
use client::{ApiKey, Proposal, Song};
use futures_util::{stream, StreamExt};
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};
use tokio::sync::oneshot;

pub const MAX_SELECTED: usize = 60;
pub const MAX_PROMPT: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Cli,
    Api,
}

impl Default for Provider {
    fn default() -> Self {
        if cfg!(any(target_os = "macos", target_os = "linux")) {
            Self::Cli
        } else {
            Self::Api
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Include,
    Inspire,
    Order,
}

#[derive(Clone, Debug, Default)]
pub struct Preview {
    pub name: String,
    pub description: String,
    pub tracks: Vec<Track>,
    pub skipped: Vec<String>,
}

#[derive(Default)]
pub struct Assistant {
    pub open: bool,
    pub prompt: String,
    pub provider: Provider,
    pub mode: Mode,
    pub key: ApiKey,
    pub preview: Option<Preview>,
    pub error: Option<String>,
    pub progress: Option<&'static str>,
    generation: u64,
    selected: Vec<Track>,
    cancel: Option<oneshot::Sender<()>>,
}

#[derive(Clone, Debug)]
pub enum Action {
    Open(Vec<Track>),
    Close,
    Prompt(String),
    Choose(Provider),
    Key(ApiKey),
    Mode(Mode),
    Generate,
    Cancel,
    Proposed(u64, Result<Proposal, String>),
    Resolved(u64, Preview),
    Apply,
}
fn msg(a: Action) -> Message {
    Message::PlaylistAssistant(Box::new(a))
}

impl Assistant {
    pub fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.cancel = None;
        self.preview = None;
        self.selected.clear();
        self.error = None;
        self.progress = None;
    }
    pub fn reset(&mut self) {
        self.invalidate();
        self.open = false;
        self.prompt.clear();
        self.mode = Mode::Include;
        self.key = ApiKey::default();
    }
    fn working(&mut self, status: &'static str) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        self.progress = Some(status);
        self.cancel = Some(tx);
        rx
    }
    fn current(&mut self, epoch: u64, tracks: &[Track]) -> bool {
        if epoch != self.generation || self.progress.is_none() {
            return false;
        }
        if self.selected != tracks {
            self.invalidate();
            self.error = Some("Your selection changed. Generate a new draft.".into());
            return false;
        }
        true
    }
}

fn normalized(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}
fn identity(title: &str, artist: &str) -> (String, String) {
    (normalized(title), normalized(artist))
}
fn track_key(t: &Track) -> (String, String) {
    identity(&t.title, &t.artist)
}
fn eligible(track: &Track, blocked: &am_config::Blocked) -> bool {
    !track.info.unavailable
        && !track.id.as_str().is_empty()
        && !crate::blocking::stops(blocked, track)
}

enum Row {
    Found(Box<Track>),
    Lookup(Song),
    Skipped(String),
}

/// Selection numbers refer to a private snapshot, never to a database ID.
fn order(
    proposal: Proposal,
    mode: Mode,
    selected: &[Track],
) -> Result<(Preview, Vec<Row>), String> {
    let mut indices = HashSet::new();
    let mut rows = Vec::new();
    let mut known: HashSet<_> = selected.iter().map(track_key).collect();
    for s in proposal.songs {
        if let Some(i) = s.selection.checked_sub(1) {
            if mode == Mode::Inspire {
                continue;
            }
            let t = selected
                .get(i)
                .ok_or("Claude referred to a song outside your selection. Try again.")?;
            if indices.insert(i) {
                rows.push(Row::Found(Box::new(t.clone())));
            } else if mode == Mode::Order {
                return Err("The returned order repeated a song. Try again.".into());
            }
        } else {
            if mode == Mode::Order {
                return Err("The returned order included new songs. Try again.".into());
            }
            let id = identity(&s.title, &s.artist);
            if !id.0.is_empty() && !id.1.is_empty() && known.insert(id) {
                rows.push(Row::Lookup(s));
            }
        }
    }
    if mode == Mode::Order && indices.len() != selected.len() {
        return Err("The returned order omitted a selection. Your playlist is unchanged.".into());
    }
    if mode == Mode::Include {
        for (i, t) in selected.iter().enumerate() {
            if !indices.contains(&i) {
                rows.push(Row::Found(Box::new(t.clone())));
            }
        }
    }
    if rows.is_empty() {
        return Err("No new songs were suggested. Try a different description.".into());
    }
    Ok((
        Preview {
            name: proposal.name,
            description: proposal.description,
            tracks: vec![],
            skipped: vec![],
        },
        rows,
    ))
}

// Match only the requested records locally. Never include unselected library
// metadata in a prompt, and never trust a model-supplied URL or catalog ID.
fn library_matches<'a>(
    rows: &mut [Row],
    library: impl Iterator<Item = &'a Track>,
    blocked: &am_config::Blocked,
) {
    let mut wanted: HashMap<_, _> = rows
        .iter()
        .enumerate()
        .filter_map(|(i, row)| match row {
            Row::Lookup(s) => Some((identity(&s.title, &s.artist), i)),
            _ => None,
        })
        .collect();
    for t in library {
        if wanted.is_empty() {
            break;
        }
        let key = track_key(t);
        if wanted.contains_key(&key) && eligible(t, blocked) {
            if let Some(i) = wanted.remove(&key) {
                rows[i] = Row::Found(Box::new(t.clone()));
            }
        }
    }
}

async fn resolve(
    mut preview: Preview,
    rows: Vec<Row>,
    catalog: Option<am_catalog::Catalog>,
    blocked: am_config::Blocked,
) -> Preview {
    let resolve_one = |row| async {
        let Row::Lookup(song) = row else { return row };
        let label = format!("{} — {}", song.title, song.artist);
        let Some(catalog) = &catalog else {
            return Row::Skipped(label);
        };
        let query = format!("{} {}", song.title, song.artist);
        let wanted = identity(&song.title, &song.artist);
        let results =
            tokio::time::timeout(Duration::from_secs(9), catalog.search_catalogue(&query, 15))
                .await;
        let Ok(Ok(results)) = results else {
            return Row::Skipped(format!("{label} (search failed)"));
        };
        if let Some(t) = results
            .tracks
            .into_iter()
            .find(|t| track_key(t) == wanted && eligible(t, &blocked))
        {
            Row::Found(Box::new(t))
        } else {
            Row::Skipped(label)
        }
    };
    // Keep the proposed sequence even when later lookups finish first.
    let mut resolved = Box::pin(stream::iter(rows).map(resolve_one).buffered(3));
    let mut ids = HashSet::new();
    while let Some(row) = resolved.next().await {
        match row {
            Row::Found(t) if ids.insert(t.id.clone()) => preview.tracks.push(*t),
            Row::Skipped(s) => preview.skipped.push(s),
            _ => {}
        }
    }
    preview
}

impl App {
    pub(crate) fn update_assistant(&mut self, action: Action) -> Task<Message> {
        let state = &mut self.playlist_assistant;
        match action {
            Action::Open(tracks) => {
                state.open = true;
                if !tracks.is_empty() {
                    state.invalidate();
                    let mut ids: HashSet<_> = self
                        .new_playlist
                        .songs
                        .iter()
                        .map(|t| t.id.clone())
                        .collect();
                    let add: Vec<_> = tracks
                        .into_iter()
                        .filter(|t| !t.info.unavailable && ids.insert(t.id.clone()))
                        .collect();
                    if ids.len() > MAX_SELECTED {
                        state.error = Some(format!(
                            "Choose up to {MAX_SELECTED} songs. Your original selection is unchanged."
                        ));
                    } else {
                        if add.iter().any(|t| !self.can_travel(t.id.as_str())) {
                            self.new_playlist.only_here = true;
                        }
                        self.new_playlist.songs.extend(add);
                        self.new_playlist.search.clear();
                    }
                }
                return self.navigate(Screen::NewPlaylist);
            }
            Action::Close => {
                state.invalidate();
                state.open = false;
                state.key = ApiKey::default();
            }
            Action::Cancel => state.invalidate(),
            Action::Prompt(s) => {
                state.invalidate();
                state.prompt = s.chars().take(MAX_PROMPT).collect();
            }
            Action::Choose(provider) => {
                state.invalidate();
                state.provider = provider;
                state.key = ApiKey::default();
            }
            Action::Key(key) => state.key = key,
            Action::Mode(mode) => {
                state.invalidate();
                state.mode = mode;
            }
            Action::Generate => {
                if !state.open || state.progress.is_some() {
                    return Task::none();
                }
                state.invalidate();
                let tracks = &self.new_playlist.songs;
                if tracks.len() > MAX_SELECTED
                    || state.prompt.trim().is_empty()
                    || (state.mode == Mode::Order && tracks.len() < 2)
                {
                    state.error = Some(format!(
                        "Enter a request and select up to {MAX_SELECTED} songs. Reordering needs at least two."
                    ));
                    return Task::none();
                }
                let selected = tracks.clone();
                state.selected.clone_from(&selected);
                let prompt = state.prompt.clone();
                let (epoch, provider, mode) = (state.generation, state.provider, state.mode);
                let key = std::mem::take(&mut state.key);
                let cancel = state.working("Asking Claude…");
                return Task::perform(
                    async move {
                        let work = client::request(provider, key, &prompt, mode, &selected);
                        tokio::select! {
                            _ = cancel => Err("Cancelled".into()),
                            result = tokio::time::timeout(Duration::from_secs(120), work) =>
                                result.unwrap_or_else(|_| Err("Claude timed out. Try fewer songs.".into()))
                        }
                    },
                    move |result| msg(Action::Proposed(epoch, result)),
                );
            }
            Action::Proposed(epoch, result) => {
                if !state.current(epoch, &self.new_playlist.songs) {
                    return Task::none();
                }
                let (preview, mut rows) =
                    match result.and_then(|p| order(p, state.mode, &state.selected)) {
                        Ok(proposed) => proposed,
                        Err(reason) => {
                            state.invalidate();
                            state.error = Some(reason);
                            return Task::none();
                        }
                    };
                let blocked = self.services.config.lock().library.blocked.clone();
                library_matches(
                    &mut rows,
                    self.library
                        .tracks
                        .iter()
                        .chain(&self.favourites)
                        .chain(&self.played),
                    &blocked,
                );
                let catalog = self
                    .services
                    .apple
                    .read()
                    .as_ref()
                    .map(|_| self.services.catalog.clone_refs());
                let cancel = state.working("Matching songs in Soundjam…");
                return Task::perform(
                    async move {
                        tokio::select! {
                            _ = cancel => None,
                            preview = resolve(preview, rows, catalog, blocked) => Some(preview)
                        }
                    },
                    move |result| msg(Action::Resolved(epoch, result.unwrap_or_default())),
                );
            }
            Action::Resolved(epoch, preview) => {
                if !state.current(epoch, &self.new_playlist.songs) {
                    return Task::none();
                }
                state.cancel = None;
                state.progress = None;
                state.preview = Some(preview);
            }
            Action::Apply => {
                if state.selected != self.new_playlist.songs {
                    state.invalidate();
                    state.error = Some("Your selection changed. Generate a new draft.".into());
                    return Task::none();
                }
                let Some(preview) = state.preview.take().filter(|p| !p.tracks.is_empty()) else {
                    return Task::none();
                };
                state.reset();
                if preview
                    .tracks
                    .iter()
                    .any(|t| !self.can_travel(t.id.as_str()))
                {
                    self.new_playlist.only_here = true;
                }
                let form = &mut self.new_playlist;
                if form.name.trim().is_empty() {
                    form.name = preview.name;
                }
                if form.description.trim().is_empty() {
                    form.description = preview.description;
                }
                form.songs = preview.tracks;
                form.search.clear();
            }
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    pub(super) fn song(id: &str, title: &str, artist: &str) -> Track {
        Track {
            id: am_core::Id::new(id),
            title: title.into(),
            artist: artist.into(),
            album: "Record".into(),
            album_id: None,
            artist_id: None,
            artwork: None,
            duration_ms: None,
            disc_number: None,
            track_number: None,
            qualities: vec![],
            has_lyrics: false,
            is_favourite: false,
            info: Default::default(),
        }
    }

    fn suggestion(title: &str, artist: &str) -> Song {
        Song {
            selection: 0,
            title: title.into(),
            artist: artist.into(),
        }
    }
    fn reference(selection: usize) -> Song {
        Song {
            selection,
            ..suggestion("Untrusted title", "Untrusted artist")
        }
    }
    fn proposal(songs: Vec<Song>) -> Proposal {
        Proposal {
            name: "New name".into(),
            description: "A curated sequence".into(),
            songs,
        }
    }
    #[tokio::test]
    async fn reorder_requires_a_permutation_and_keeps_real_records() {
        let selected = [song("one", "One", "A"), song("two", "Two", "B")];
        for invalid in [vec![1], vec![1, 2, 1], vec![0, 1, 2], vec![1, 3]] {
            let p = proposal(invalid.into_iter().map(reference).collect());
            assert!(order(p, Mode::Order, &selected).is_err());
        }
        let (preview, rows) = order(
            proposal(vec![reference(2), reference(1)]),
            Mode::Order,
            &selected,
        )
        .unwrap();
        let result = resolve(preview, rows, None, Default::default()).await;
        assert_eq!(result.tracks, [selected[1].clone(), selected[0].clone()]);
    }

    #[tokio::test]
    async fn inspiration_omits_seeds_duplicates_and_unplayable_recommendations() {
        let selected = [song("seed", "Song. One", "A")];
        let mut library = [
            song("next", "New Song", "M"),
            song("no", "Other", "N"),
            song("unavailable", "Gone", "A"),
        ];
        library[2].info.unavailable = true;
        let blocked = am_config::Blocked {
            artists: vec!["N".into()],
            ..Default::default()
        };
        let model = proposal(vec![
            reference(1),
            suggestion("Song One", "A"),
            suggestion("NEW song", "m"),
            suggestion("New Song", "M"),
            suggestion("Other", "N"),
            suggestion("Gone", "A"),
            suggestion("Missing", "B"),
        ]);
        let (preview, mut rows) = order(model, Mode::Inspire, &selected).unwrap();
        library_matches(&mut rows, library.iter(), &blocked);
        let out = resolve(preview, rows, None, blocked).await;
        assert_eq!(out.tracks, [library[0].clone()]);
        assert_eq!(out.skipped, ["Other — N", "Gone — A", "Missing — B"]);
    }

    #[tokio::test]
    async fn generate_stages_local_matches_and_create_saves_after_review() {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        let seed = song("seed", "Song One", "A");
        let local = song("local:44", "Another", "B");
        app.library.tracks.push(local.clone());
        drop(app.dispatch(msg(Action::Open(vec![seed.clone(), seed.clone()]))));
        assert_eq!(app.screen, Screen::NewPlaylist);
        app.new_playlist.name = "My own name".into();
        app.new_playlist.folder = Some("retain".into());
        drop(app.dispatch(msg(Action::Prompt("Mix these with one more song".into()))));
        // Drop the unscheduled request and feed a synthetic response through
        // the same update path. No Claude installation or network required.
        drop(app.dispatch(msg(Action::Generate)));
        let epoch = app.playlist_assistant.generation;
        let model = proposal(vec![
            suggestion("Another", "B"),
            suggestion("Lost", "Unknown"),
        ]);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        app.dispatch(msg(Action::Proposed(epoch, Ok(model))))
            .spawn(tx);
        drop(app.dispatch(rx.recv().await.unwrap()));
        assert_eq!(app.new_playlist.songs, std::slice::from_ref(&seed));
        let preview = app.playlist_assistant.preview.as_ref().unwrap();
        assert_eq!(preview.skipped, ["Lost — Unknown"]);
        assert_eq!(preview.tracks, [local.clone(), seed.clone()]);
        drop(app.dispatch(msg(Action::Apply)));
        assert_eq!(app.new_playlist.songs, [local, seed]);
        assert_eq!(app.new_playlist.name, "My own name");
        assert_eq!(app.new_playlist.description, "A curated sequence");
        assert_eq!(app.new_playlist.folder.as_deref(), Some("retain"));
        assert!(app.new_playlist.only_here);
        assert!(!app.playlist_assistant.open);
        assert!(app.db().playlists().await.unwrap().is_empty());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        app.dispatch(Message::CreatePlaylist).spawn(tx);
        assert!(matches!(
            rx.recv().await,
            Some(Message::PlaylistCreated(Ok(_)))
        ));
        let saved = app.db().playlists().await.unwrap();
        assert_eq!(
            saved[0]
                .items
                .iter()
                .map(|(_, id)| id.as_str())
                .collect::<Vec<_>>(),
            ["local:44", "seed"]
        );
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn cancel_edit_and_selection_changes_discard_late_responses() {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        drop(app.dispatch(msg(Action::Open(vec![]))));
        drop(app.dispatch(msg(Action::Prompt("Make a mix".into()))));
        for change in [
            msg(Action::Cancel),
            msg(Action::Prompt("Other mix".into())),
            Message::NewPlaylist(crate::NewPlaylistMessage::Toggle(Box::new(song(
                "seed", "One", "A",
            )))),
            msg(Action::Close),
        ] {
            drop(app.dispatch(msg(Action::Generate)));
            assert!(app.playlist_assistant.progress.is_some());
            let epoch = app.playlist_assistant.generation;
            drop(app.dispatch(change));
            drop(app.dispatch(msg(Action::Proposed(epoch, Err("late".into())))));
            drop(app.dispatch(msg(Action::Resolved(epoch, Preview::default()))));
            assert!(app.playlist_assistant.progress.is_none());
            assert!(app.playlist_assistant.preview.is_none());
            assert!(app.playlist_assistant.error.is_none());
        }
        app.services.engine.shutdown();
    }
}
