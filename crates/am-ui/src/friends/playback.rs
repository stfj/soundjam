//! Only local matches and tracks returned by the user's own music service
//! reach the audio engine. A shared record never supplies a file or stream URL.
use super::*;
use crate::Repeat;
use am_audio::Transport;
use futures_util::{stream, StreamExt};
use std::collections::VecDeque;

/// The key belongs to a queue occurrence, not the recording. Nothing about
/// the group or sender travels in a Track or the saved playback session.
#[derive(Default)]
pub(super) struct Playback {
    posts: BTreeMap<u64, String>,
    remaining: VecDeque<String>,
    pending: Option<u64>,
    waiting: bool,
}

impl Friends {
    pub(super) fn shared_song(&self, id: &str) -> Option<&Song> {
        let music = self.entries.get(id)?.post.music.as_ref()?;
        match (music.kind, music.songs.as_slice()) {
            (Kind::Song, [song]) => Some(song),
            _ => None,
        }
    }

    pub(super) fn songs_after(&self, id: &str) -> Vec<String> {
        if self.shared_song(id).is_none() {
            return Vec::new();
        }
        // Start where the listener clicked. A selection at the bottom of the
        // feed can still continue from the top, without replaying itself.
        let mut songs = self
            .filtered_threads(Filter::All)
            .filter(|thread| {
                *thread == id
                    || (self.entries[*thread].did != self.me()
                        && self.shared_song(thread).is_some())
            })
            .cloned()
            .collect::<Vec<_>>();
        if let Some(at) = songs.iter().position(|thread| thread == id) {
            songs.rotate_left(at + 1);
            songs.pop();
        }
        songs
    }

    pub(crate) fn end_playback(&mut self) {
        self.playback = Playback::default();
    }

    pub(crate) fn cancel_continuation(&mut self) {
        self.playback.remaining.clear();
        self.playback.pending = None;
        self.playback.waiting = false;
    }

    pub(crate) fn cancel_wait(&mut self) {
        self.playback.waiting = false;
    }
}

pub(super) fn same(t: &Track, s: &Song) -> bool {
    if t.info.unavailable {
        return false;
    }
    if let Some(id) = s.catalog.as_deref() {
        if numeric(t.id.as_str()) {
            return t.id.as_str() == id;
        }
    }
    // Cover lookups scan the local library. Avoid allocating two strings
    // for every row when both names are ASCII.
    let equal = |local: &str, shared: &str| {
        let local = local.trim();
        if local.is_ascii() && shared.is_ascii() {
            local.eq_ignore_ascii_case(shared)
        } else {
            local.to_lowercase() == shared.to_lowercase()
        }
    };
    !s.artist.is_empty()
        && equal(&t.title, &s.title)
        && equal(&t.artist, &s.artist)
        && (s.album.is_empty() || equal(&t.album, &s.album))
}

impl App {
    pub(super) fn listen_shared(&mut self, play: bool) -> Task<Message> {
        let f = &mut self.friends;
        let Page::Thread(id) = &f.page else {
            return Task::none();
        };
        let Some(m) = f.entries.get(id).and_then(|e| e.post.music.as_ref()) else {
            return Task::none();
        };
        if f.matching || m.songs.is_empty() {
            return Task::none();
        }
        if play && !f.tracks.is_empty() {
            return self.play_shared();
        }
        f.match_id += 1;
        let epoch = f.match_id;
        f.matching = true;
        let (tx, cancelled) = oneshot::channel();
        f.cancel_match = Some(tx);
        f.error.clear();
        let songs = m.songs.clone();
        let matching = self.match_songs(&songs);
        Task::perform(
            async move {
                tokio::select! {
                    biased;
                    _ = cancelled => Vec::new(),
                    result = matching => result,
                }
            },
            move |tracks| msg(Action::Matched(epoch, play, tracks)),
        )
    }

    fn match_songs(
        &self,
        songs: &[Song],
    ) -> impl std::future::Future<Output = Vec<Track>> + Send + 'static {
        let mut wanted = BTreeMap::new();
        for s in songs {
            wanted
                .entry(s.title.to_lowercase())
                .or_insert_with(Vec::new);
        }
        for t in self
            .library
            .tracks
            .iter()
            .chain(&self.favourites)
            .chain(&self.played)
        {
            if let Some(items) = wanted.get_mut(&t.title.trim().to_lowercase()) {
                items.push(t);
            }
        }
        let batch = songs
            .iter()
            .map(|s| {
                let local = wanted
                    .get(&s.title.to_lowercase())
                    .and_then(|items| items.iter().find(|t| same(t, s)))
                    .map(|t| (*t).clone());
                (s.clone(), local)
            })
            .collect::<Vec<_>>();
        let apple = self.services.apple.read().clone();
        let catalog = apple.as_ref().map(|_| self.services.catalog.clone_refs());
        async move {
            let catalog = &catalog;
            let apple = &apple;
            let search = |(s, matched): (Song, Option<Track>)| async move {
                if matched.is_some() {
                    return matched;
                }
                if let (Some(id), Some(apple)) = (&s.catalog, apple) {
                    if let Ok(Ok(song)) =
                        tokio::time::timeout(Duration::from_secs(9), apple.song(id)).await
                    {
                        let track = song.to_track();
                        if same(&track, &s) {
                            return Some(track);
                        }
                    }
                }
                let query = format!("{} {}", s.title, s.artist);
                let request = catalog.as_ref()?.search_catalogue(&query, 15);
                let results = tokio::time::timeout(Duration::from_secs(9), request)
                    .await
                    .ok()?
                    .ok()?;
                results.tracks.into_iter().find(|t| same(t, &s))
            };
            stream::iter(batch)
                .map(search)
                .buffered(3)
                .filter_map(std::future::ready)
                .collect()
                .await
        }
    }

    pub(super) fn play_shared(&mut self) -> Task<Message> {
        let Page::Thread(thread) = self.friends.page.clone() else {
            return Task::none();
        };
        let tracks = self.friends.tracks.clone();
        if self.is_remote_controlling() || tracks.is_empty() {
            return self.play_tracks(tracks, 0);
        }
        self.play_after_load = None;
        // A previously selected Repeat One would keep the chain from starting.
        if self.repeat == Repeat::One && self.friends.shared_song(&thread).is_some() {
            self.repeat = Repeat::Off;
        }
        let play = self.play_tracks(tracks, 0);
        self.queue_source = Some("Friends".into());
        self.friends.playback.posts = (0..self.queue.len())
            .filter_map(|i| self.queue_key(i).map(|key| (key, thread.clone())))
            .collect();
        self.friends.playback.remaining = self.friends.following_songs.clone().into();
        Task::batch([play, self.prepare_friend_song()])
    }

    fn playing_share(&self) -> Option<&Entry> {
        if self.is_remote_controlling()
            || self.now.as_ref()?.id != self.queue.get(self.queue_index)?.id
        {
            return None;
        }
        let thread = self
            .friends
            .playback
            .posts
            .get(&self.queue_key(self.queue_index)?)?;
        self.friends.entries.get(thread)
    }

    pub(crate) fn playing_friend(&self) -> Option<&str> {
        self.playing_share().map(|e| e.did.as_str())
    }

    pub(crate) fn playing_shared_song(&self) -> bool {
        self.playing_share()
            .and_then(|e| e.post.music.as_ref())
            .is_some_and(|m| m.kind == Kind::Song)
    }

    /// Resolve one song ahead, independently of which screen is now open.
    pub(crate) fn prepare_friend_song(&mut self) -> Task<Message> {
        if self.friends.playback.pending.is_some()
            || !self.upcoming().is_empty()
            || self.playing_friend().is_none()
        {
            return Task::none();
        }
        let Some(key) = self.queue_key(self.queue_index) else {
            return Task::none();
        };
        while let Some(thread) = self.friends.playback.remaining.pop_front() {
            let Some(song) = self.friends.shared_song(&thread) else {
                continue;
            };
            let matching = self.match_songs(std::slice::from_ref(song));
            self.friends.playback.pending = Some(key);
            return Task::perform(matching, move |tracks| {
                msg(Action::NextSong(
                    key,
                    thread,
                    tracks.into_iter().next().map(Box::new),
                ))
            });
        }
        self.friends.cancel_wait();
        Task::none()
    }

    pub(crate) fn friend_song_pending(&self) -> bool {
        self.friends.playback.pending.is_some()
            && self.friends.playback.pending == self.queue_key(self.queue_index)
            && self.upcoming().is_empty()
            && !self.is_remote_controlling()
    }

    pub(crate) fn wait_for_friend_song(&mut self) {
        self.friends.playback.waiting = true;
        self.transport = Transport::Ended;
    }

    pub(super) fn next_friend_song(
        &mut self,
        key: u64,
        thread: String,
        track: Option<Box<Track>>,
    ) -> Task<Message> {
        if self.friends.playback.pending != Some(key) {
            return Task::none();
        }
        let still_next = self.friend_song_pending();
        self.friends.playback.pending = None;
        if !still_next {
            self.friends.cancel_wait();
            return Task::none();
        }
        let Some(track) = track.filter(|t| {
            self.friends.entries.contains_key(&thread)
                && !t.info.unavailable
                && !self.queue.iter().any(|played| played.id == t.id)
        }) else {
            return self.prepare_friend_song();
        };
        self.friends.remember_song(thread.clone(), &track);
        let next = self.queue.len();
        self.enqueue(vec![*track]);
        if let Some(key) = self.queue_key(next) {
            self.friends.playback.posts.insert(key, thread);
        }
        if std::mem::take(&mut self.friends.playback.waiting)
            && self.transport != Transport::Paused
            && !self.handoffs.pause_pending
        {
            if let Some(track) = self.advance() {
                return self.play(track);
            }
        }
        Task::none()
    }
}
