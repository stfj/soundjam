//! Play order: shuffle, repeat and moving through the queue.

mod entries;
mod spacing;
pub use entries::history::Command as EditCommand;
pub(crate) use entries::history::History;
pub(crate) use entries::Entries;

use crate::lang::tr;
use am_connect::RemoteCommand;
use am_core::Track;
use rand::seq::SliceRandom;
use rand::Rng;

use crate::{App, Message, Repeat, Task};

/// A row can move between drawing a control and dispatching its action.
/// The key belongs to the occurrence, the indices to that particular frame.
#[derive(Clone, Copy, Debug)]
pub struct Row {
    index: usize,
    key: u64,
    current: usize,
}

impl Row {
    fn capture(entries: &Entries, index: usize, current: usize) -> Option<Self> {
        Some(Self {
            index,
            key: entries.key_at(index)?,
            current,
        })
    }

    pub(super) fn resolve(self, entries: &Entries, current: usize) -> Option<usize> {
        (self.current == current && entries.key_at(self.index) == Some(self.key))
            .then_some(self.index)
    }

    pub(super) fn upcoming(self, entries: &Entries, current: usize) -> Option<usize> {
        self.resolve(entries, current)?.checked_sub(current + 1)
    }
}

impl Repeat {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Off => tr("Don’t Repeat"),
            Self::All => tr("Repeat All"),
            Self::One => tr("Repeat Song"),
        }
    }
}

/// How much station history remains available through Previous without
/// growing an open-ended station queue forever.
const STATION_HISTORY: usize = 32;

/// Start a shuffled queue at the selected occurrence. Toggling shuffle
/// during playback keeps the entire prefix through the current song.
fn shuffled_from(
    tracks: &[Track],
    entries: &mut Entries,
    start: usize,
    first: usize,
    skipped: impl Fn(&Track) -> bool,
) -> Vec<Track> {
    let mut shuffled = tracks.to_vec();
    entries.remember();
    entries.shuffle(&mut shuffled, start, first);
    entries.filter(&mut shuffled, None, first + 1, |song, _| skipped(song));
    entries.group_upcoming(&mut shuffled, first + 1);
    shuffled
}

/// The index after `index`, wrapping when the whole queue repeats.
fn following(index: usize, len: usize, repeat: Repeat) -> Option<usize> {
    if index + 1 < len {
        Some(index + 1)
    } else if repeat == Repeat::All && len > 0 {
        Some(0)
    } else {
        None
    }
}

/// Whether Apple has something to play for `track`.
pub(crate) fn playable(track: &Track) -> bool {
    !track.info.unavailable
}

impl App {
    pub(super) fn repeat_queue_edit(&mut self, command: EditCommand) {
        if self.is_remote_controlling() {
            return;
        }
        if self.queue_history.run(
            command,
            &mut self.queue_entries,
            &mut self.queue,
            self.unshuffled.as_mut(),
            self.queue_index,
        ) {
            self.sync_preloader();
        }
    }

    /// Number a newly received queue as a replacement. A late menu action
    /// from the previous snapshot must not use the same index in this one.
    pub(crate) fn number_received_queue(&mut self) {
        self.queue_history.clear();
        self.queue_entries.replace(self.queue.len());
        if self.unshuffled.is_some() {
            self.queue_entries.remember();
        }
    }

    pub(crate) fn queue_key(&self, index: usize) -> Option<u64> {
        self.queue_entries.key_at(index)
    }

    pub(crate) fn queue_row(&self, index: usize) -> Option<Row> {
        Row::capture(&self.queue_entries, index, self.queue_index)
    }

    pub(crate) fn play_queue_row(&self, index: usize) -> Message {
        // Static previews populate the track list directly, without entry keys.
        self.queue_row(index)
            .map_or(Message::PlayQueued(index), Message::PlayQueueRow)
    }

    fn align_entries(&mut self) {
        let original = self.unshuffled.as_deref();
        if !self.queue_entries.aligned(&self.queue, original) {
            self.queue_history.clear();
            self.queue_entries = self.queue_entries.restored(&self.queue, original);
        }
    }

    fn shuffle_from(&mut self, start: usize, first: usize, space_artists: bool) {
        let mut entries = std::mem::take(&mut self.queue_entries);
        let mut shuffled = shuffled_from(&self.queue, &mut entries, start, first, |track| {
            self.left_out_of_shuffle(track)
        });
        if space_artists {
            entries.spread_artists(&mut shuffled, first);
            // The similar songs still come after the chosen ones.
            entries.group_upcoming(&mut shuffled, first + 1);
        }
        self.unshuffled = Some(std::mem::replace(&mut self.queue, shuffled));
        self.queue_entries = entries;
        self.queue_index = first;
    }

    /// Replaces the queue and starts the track at `start`.
    pub(crate) fn play_tracks(&mut self, tracks: Vec<Track>, start: usize) -> Task<Message> {
        self.start_list(tracks, start, self.space_artists)
    }

    /// The caller restores the station after replacing the queue. Keep its
    /// usual shuffle even on the first page, while no station is attached.
    pub(crate) fn play_station_tracks(
        &mut self,
        tracks: Vec<Track>,
        start: usize,
    ) -> Task<Message> {
        self.start_list(tracks, start, false)
    }

    fn start_list(
        &mut self,
        mut tracks: Vec<Track>,
        start: usize,
        space_artists: bool,
    ) -> Task<Message> {
        if tracks.is_empty() {
            return Task::none();
        }
        let start = start.min(tracks.len() - 1);
        // Choosing one that cannot be played does nothing; the others of a
        // list leave the unavailable ones behind.
        if tracks[start].info.unavailable {
            return Task::none();
        }
        let start = tracks[..start].iter().filter(|t| playable(t)).count();
        tracks.retain(playable);
        if self.is_remote_controlling() {
            self.command_remote(RemoteCommand::PlayTracks {
                tracks,
                start,
                queue_source: self.page_title(),
            });
            return Task::none();
        }
        self.skipped = 0;
        self.friends.end_playback();
        // A normal playlist or album replaces the station continuation.
        self.station = None;
        self.queue_source = None;
        self.queue_entries.replace(tracks.len());
        self.queue_history.clear();
        self.queue = tracks;
        self.queue_index = start;
        self.unshuffled = None;
        if self.shuffle {
            self.shuffle_from(start, 0, space_artists);
        }
        let track = self.queue[self.queue_index].clone();
        self.play(track)
    }

    /// Turns shuffle on and plays `tracks`, beginning anywhere.
    pub(crate) fn play_shuffled(&mut self, mut tracks: Vec<Track>) -> Task<Message> {
        tracks.retain(playable);
        if tracks.is_empty() {
            return Task::none();
        }
        self.command_remote(RemoteCommand::SetShuffle { enabled: true });
        self.shuffle = true;
        let wanted: Vec<usize> = (0..tracks.len())
            .filter(|index| !self.left_out_of_shuffle(&tracks[*index]))
            .collect();
        let wanted = wanted.choose(&mut rand::thread_rng());
        let start = wanted.copied().unwrap_or(0);
        self.play_tracks(tracks, start)
    }

    pub(crate) fn enqueue(&mut self, tracks: Vec<Track>) {
        self.append_tracks(tracks, false);
    }

    pub(crate) fn append_tracks(&mut self, mut tracks: Vec<Track>, suggested: bool) {
        tracks.retain(playable);
        if self.is_remote_controlling() {
            self.command_remote(RemoteCommand::Enqueue { tracks });
            return;
        }
        if tracks.is_empty() {
            return;
        }
        self.queue_history.clear();
        self.align_entries();
        let original_at = self.unshuffled.as_ref().map(Vec::len);
        if let Some(original) = self.unshuffled.as_mut() {
            original.extend(tracks.iter().cloned());
        }
        // What the user adds plays before what goes on by itself.
        let at = if suggested {
            self.queue.len()
        } else {
            self.queue_index + 1 + self.chosen_upcoming()
        };
        let at = at.min(self.queue.len());
        self.queue_entries.insert(at, original_at, tracks.len());
        if suggested {
            self.queue_entries.mark_tail(at);
        }
        self.queue.splice(at..at, tracks);
        self.sync_preloader();
    }

    /// The songs after the current one.
    pub(crate) fn upcoming(&self) -> &[Track] {
        self.queue.get(self.queue_index + 1..).unwrap_or_default()
    }

    /// How many of the upcoming songs come before the similar ones.
    pub(crate) fn chosen_upcoming(&self) -> usize {
        self.queue_entries.chosen(self.upcoming().len())
    }

    /// Current song and the chosen part of Up Next, in the order shown.
    /// A live stream and the automatic suggestions aren't playlist entries.
    pub(crate) fn queue_songs(&self) -> impl Iterator<Item = &Track> {
        let current = self
            .now
            .as_ref()
            .or_else(|| self.queue.get(self.queue_index));
        let chosen = self.upcoming().iter().enumerate().filter_map(|(i, song)| {
            (!self.queue_entries.suggested_at(self.queue_index + 1 + i)).then_some(song)
        });
        current
            .into_iter()
            .chain(chosen)
            .filter(|t| playable(t) && !am_applemusic::radio::is_radio(t.id.as_str()))
    }

    /// Moves an upcoming song. It joins the part of the queue it lands in.
    pub(crate) fn move_upcoming(&mut self, from: usize, to: usize) {
        let first = self.queue_index + 1;
        let count = self.upcoming().len();
        if from >= count {
            return;
        }
        let to = to.min(count - 1);
        if from == to {
            return;
        }
        let id = self.queue[first + from].id.0.clone();
        if self.command_remote(RemoteCommand::Move { from, to, id }) {
            return;
        }
        self.align_entries();
        let chosen = self.chosen_upcoming();
        // Without the moved song, the chosen ones end here.
        let end = if from < chosen { chosen - 1 } else { chosen };
        let similar = if chosen < count {
            to > end || (to == end && from >= chosen)
        } else {
            self.queue_entries.suggested_at(first + from)
        };
        if self.queue_history.move_row(
            &mut self.queue_entries,
            &mut self.queue,
            self.queue_index,
            first + from,
            first + to,
            similar,
        ) {
            self.sync_preloader();
        }
    }

    pub(crate) fn autoplay(&self) -> bool {
        self.services.config.lock().audio.autoplay
    }

    /// Whether similar songs follow this queue: always with autoplay, and
    /// without it after a searched song.
    pub(crate) fn goes_on(&self) -> bool {
        self.autoplay()
            || self.station.as_ref().is_some_and(|station| {
                station.source == crate::ContinuationSource::Similar || station.seed.is_some()
            })
    }

    /// Takes the similar songs out of the queue, and asks for no more.
    pub(crate) fn drop_similar(&mut self) {
        let asked = self.station.as_ref().is_some_and(|station| {
            station.source == crate::ContinuationSource::Similar || station.seed.is_some()
        });
        if !asked && !self.queue_entries.has_suggestions() {
            return;
        }
        self.drop_upcoming_where(|_, suggested| suggested);
        self.queue_entries.forget_suggestions();
        self.station = None;
        self.sync_preloader();
    }

    /// Inserts immediately after the current track, so it is the next one to
    /// play. The original order is updated too when shuffle is on.
    pub(crate) fn enqueue_first(&mut self, track: Track) {
        if !playable(&track) {
            return;
        }
        if self.is_remote_controlling() {
            let track = Box::new(track);
            self.command_remote(RemoteCommand::PlayNext { track });
            return;
        }
        self.queue_history.clear();
        self.align_entries();
        let current = self.queue_entries.original_index(self.queue_index);
        let at = if self.queue.is_empty() {
            0
        } else {
            (self.queue_index + 1).min(self.queue.len())
        };
        let original_at = self.unshuffled.as_mut().map(|original| {
            let index = current.map_or(original.len(), |index| index + 1);
            original.insert(index, track.clone());
            index
        });
        self.queue_entries.insert(at, original_at, 1);
        self.queue.insert(at, track);
        self.sync_preloader();
    }

    /// Inserts at a random upcoming position rather than always at the end.
    pub(crate) fn enqueue_random(&mut self, track: Track) {
        if !playable(&track) {
            return;
        }
        if self.is_remote_controlling() {
            return self.enqueue(vec![track]);
        }
        self.queue_history.clear();
        self.align_entries();
        let current = self.queue_entries.original_index(self.queue_index);
        let at = if self.queue.is_empty() {
            0
        } else {
            let first = self.queue_index + 1;
            let last = (first + self.chosen_upcoming()).min(self.queue.len());
            if first >= last {
                last
            } else {
                rand::thread_rng().gen_range(first..=last)
            }
        };
        let original_at = self.unshuffled.as_mut().map(|original| {
            let first = current.map_or(0, |index| index + 1);
            let original_at = if first >= original.len() {
                original.len()
            } else {
                rand::thread_rng().gen_range(first..=original.len())
            };
            original.insert(original_at, track.clone());
            original_at
        });
        self.queue_entries.insert(at, original_at, 1);
        self.queue.insert(at, track);
        self.sync_preloader();
    }

    /// Removes one upcoming occurrence without changing the current track.
    pub(crate) fn remove_upcoming(&mut self, id: &str) -> bool {
        let Some(index) = self
            .queue
            .iter()
            .enumerate()
            .skip(self.queue_index + 1)
            .find(|(_, track)| track.id.0 == id)
            .map(|(index, _)| index)
        else {
            return false;
        };
        self.remove_upcoming_at(index)
    }

    /// A remote Remove names a song and acts on the first upcoming copy.
    /// Never offer that command for a different occurrence.
    pub(crate) fn can_remove_queue_row(&self, index: usize) -> bool {
        if index <= self.queue_index || index >= self.queue.len() {
            return false;
        }
        !self.is_remote_controlling()
            || !self.queue[self.queue_index + 1..index]
                .iter()
                .any(|other| other.id == self.queue[index].id)
    }

    pub(super) fn remove_upcoming_at(&mut self, index: usize) -> bool {
        if !self.can_remove_queue_row(index) {
            return false;
        }
        if self.is_remote_controlling() {
            self.command_remote(RemoteCommand::Remove {
                id: self.queue[index].id.0.clone(),
            });
        } else {
            self.align_entries();
            if !self.queue_history.remove(
                &mut self.queue_entries,
                &mut self.queue,
                self.unshuffled.as_mut(),
                self.queue_index,
                index,
            ) {
                return false;
            }
            self.sync_preloader();
        }
        let status = tr("Song removed from the queue").to_string();
        self.status = Some(status.clone());
        self.notify(rust_glass::icon::Icon::Check, status);
        true
    }

    pub(crate) fn drop_upcoming_where(&mut self, gone: impl Fn(&Track, bool) -> bool) {
        self.queue_history.clear();
        self.align_entries();
        self.queue_entries.filter(
            &mut self.queue,
            self.unshuffled.as_mut(),
            self.queue_index + 1,
            gone,
        );
    }

    /// Empties the queue after the current song, which goes on playing. What
    /// would have continued it goes too; with autoplay, similar songs are
    /// looked for again when the song ends.
    pub(crate) fn clear_upcoming(&mut self) -> bool {
        self.friends.cancel_continuation();
        if self.upcoming().is_empty() {
            return false;
        }
        if self.command_remote(RemoteCommand::ClearUpcoming) {
            return true;
        }
        self.drop_upcoming_where(|_, _| true);
        self.queue_entries.forget_suggestions();
        self.station = None;
        self.queue_source = None;
        self.sync_preloader();
        true
    }

    /// Shuffles what is still to come, or puts the queue back in order.
    pub(crate) fn toggle_shuffle(&mut self) {
        let enabled = !self.shuffle;
        if self.command_remote(RemoteCommand::SetShuffle { enabled }) {
            return;
        }
        self.queue_history.clear();
        self.align_entries();
        self.shuffle = !self.shuffle;
        if self.shuffle {
            if self.queue_index < self.queue.len() {
                self.shuffle_from(
                    self.queue_index,
                    self.queue_index,
                    self.space_artists && self.station.is_none(),
                );
            }
        } else if let Some(original) = self.unshuffled.take() {
            // An edited snapshot can be missing the current occurrence.
            // Keep the visible queue in that case instead of changing songs.
            if let Some(index) = self.queue_entries.restore_order(self.queue_index) {
                self.queue_index = index;
                self.queue = original;
                self.queue_entries
                    .group_upcoming(&mut self.queue, index + 1);
            }
        }
        self.sync_preloader();
    }

    /// Drops only station history that is already behind the current track.
    /// Upcoming tracks, including tracks added by the user, are untouched.
    pub(crate) fn prune_station_history(&mut self) {
        if self.station.is_none() {
            return;
        }
        let remove = self.queue_index.saturating_sub(STATION_HISTORY);
        if remove == 0 || remove >= self.queue.len() {
            return;
        }
        self.align_entries();
        self.queue_entries.prune(remove, self.unshuffled.as_mut());
        self.queue_history.clear();
        self.queue.drain(..remove);
        self.queue_index -= remove;
    }

    /// Place in the queue of the next track, if there is one.
    pub(crate) fn following_index(&self) -> Option<usize> {
        let len = self.queue.len();
        // Do not preload the opener while the next share is being matched.
        if self.friend_song_pending() || (len == 1 && self.playing_shared_song()) {
            return None;
        }
        let next = following(self.queue_index, len, self.repeat)?;
        if next != 0 || !self.shuffled_repeat() {
            return Some(next);
        }

        // Pick a different opener without immediately repeating the last song.
        // Looking ahead must always give the same answer until we cross over.
        let middle = len - 2;
        let start = self.shuffle_draw % middle;
        let first = &self.queue[0].id;
        let last = &self.queue[len - 1].id;
        let different = (0..middle)
            .map(|offset| 1 + (start + offset) % middle)
            .find(|&i| self.queue[i].id != *last && self.queue[i].id != *first);
        Some(different.unwrap_or(0))
    }

    pub(crate) fn shuffled_repeat(&self) -> bool {
        self.shuffle && self.repeat == Repeat::All && self.station.is_none() && self.queue.len() > 2
    }

    /// Moves to the next track, if the queue has one.
    pub(crate) fn advance(&mut self) -> Option<Track> {
        let next = self.following_index()?;
        self.queue_history.clear();
        if self.shuffled_repeat() && self.queue_index + 1 == self.queue.len() {
            // Reuse this queue, including duplicates and manual edits. Leave
            // the original order available for turning shuffle off.
            self.align_entries();
            self.queue_entries.shuffle(&mut self.queue, next, 0);
            if self.space_artists {
                self.queue_entries.spread_artists(&mut self.queue, 0);
            }
            self.shuffle_draw = rand::random();
            self.queue_index = 0;
        } else {
            self.queue_index = next;
        }
        self.queue.get(self.queue_index).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(index: usize) -> Track {
        Track {
            id: am_core::Id::new(index.to_string()),
            title: index.to_string(),
            artist: String::new(),
            album: String::new(),
            album_id: None,
            artist_id: None,
            artwork: None,
            duration_ms: None,
            disc_number: None,
            track_number: None,
            qualities: Vec::new(),
            has_lyrics: false,
            is_favourite: false,
            info: Default::default(),
        }
    }

    #[test]
    fn shuffle_starts_at_the_chosen_track_and_keeps_every_track() {
        let tracks: Vec<_> = (0..20).map(track).collect();
        let mut entries = Entries::default();
        entries.replace(tracks.len());
        let shuffled = shuffled_from(&tracks, &mut entries, 7, 0, |_| false);
        assert_eq!(shuffled[0], tracks[7]);
        assert_ne!(shuffled, tracks);
        let mut ids: Vec<usize> = shuffled
            .iter()
            .map(|t| t.title.parse().expect("number"))
            .collect();
        ids.sort_unstable();
        assert_eq!(ids, (0..20).collect::<Vec<_>>());
    }

    #[tokio::test]
    async fn previous_can_restart_before_going_back_one_song() {
        use am_audio::Transport;

        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        app.queue = (0..3).map(track).collect();
        app.queue_index = 2;
        app.now = Some(track(2));
        app.transport = Transport::Playing;
        app.position_ms = 15_000;
        drop(app.dispatch(Message::Previous));
        assert_eq!(app.queue_index, 1, "off by default");

        drop(app.dispatch(Message::ToggleRestartOnPrevious));
        for transport in [Transport::Playing, Transport::Paused] {
            app.transport = transport;
            app.position_ms = 3_000;
            app.scrubbing = Some(500.0);
            drop(app.dispatch(Message::Previous));
            assert_eq!(app.position(), 0);
            assert_eq!(app.transport, transport);
            assert_eq!(app.queue_index, 1);
            assert_eq!(app.now, Some(track(1)));
        }
        drop(app.dispatch(Message::Previous));
        assert_eq!(app.queue_index, 0, "press again to go back");
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn previous_still_skips_near_the_start_after_the_end_and_on_air() {
        use am_audio::Transport;

        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        drop(app.dispatch(Message::ToggleRestartOnPrevious));
        let mut live = track(1);
        live.id = am_core::Id::new("ra.live");
        live.album = crate::home::ON_AIR.into();
        for (song, transport, position) in [
            (track(1), Transport::Playing, 2_999),
            (track(1), Transport::Ended, 90_000),
            (live, Transport::Playing, 10_000),
        ] {
            app.queue = vec![track(0), song.clone()];
            app.queue_index = 1;
            app.now = Some(song);
            app.transport = transport;
            app.position_ms = position;
            drop(app.dispatch(Message::Previous));
            assert_eq!(app.queue_index, 0);
            assert_eq!(app.now, Some(track(0)));
        }
        app.services.engine.shutdown();
    }

    #[test]
    fn queue_edit_restores_the_exact_shuffled_suggestion_and_original() {
        let mut original = [0, 1, 2, 1, 3].map(track).to_vec();
        let mut queue = original.clone();
        let mut entries = Entries::default();
        entries.replace(queue.len());
        entries.remember();
        // One copy is hidden from shuffle, a different copy is automatic.
        entries.filter(&mut queue, None, 1, |song, _| song.id == track(2).id);
        entries.move_to(2, 3);
        let auto = queue.remove(2);
        queue.push(auto);
        entries.mark_tail(3);
        let before = entries.clone();
        let mut edits = History::default();
        assert!(edits.remove(&mut entries, &mut queue, Some(&mut original), 0, 3));
        assert_eq!(original, [0, 1, 2, 3].map(track));
        assert_eq!(queue, [0, 1, 3].map(track));
        assert_eq!(entries.chosen(2), 2);
        let undo = edits.command(false).unwrap();
        assert!(!undo.redo);
        assert!(edits.run(undo, &mut entries, &mut queue, Some(&mut original), 0));
        assert_eq!(entries, before);
        assert_eq!(entries.chosen(3), 2);
        assert_eq!(original, [0, 1, 2, 1, 3].map(track));
        assert_eq!(queue, [0, 1, 3, 1].map(track));
        assert!(!edits.run(undo, &mut entries, &mut queue, Some(&mut original), 0));
        let redo = edits.command(true).unwrap();
        assert!(redo.redo);
        assert!(edits.run(redo, &mut entries, &mut queue, Some(&mut original), 0));
        assert_eq!(original, [0, 1, 2, 3].map(track));
        assert_eq!(queue, [0, 1, 3].map(track));
    }

    #[test]
    fn queue_edit_drag_preserves_both_sides_of_the_suggestion_boundary() {
        let mut queue = [0, 1, 2, 1].map(track).to_vec();
        let mut entries = Entries::default();
        entries.replace(queue.len());
        entries.mark_tail(3);
        let before = entries.clone();
        let mut edits = History::default();
        assert!(edits.move_row(&mut entries, &mut queue, 0, 3, 1, false));
        assert_eq!(entries.chosen(3), 3);
        let moved = entries.clone();
        assert!(edits.run(
            edits.command(false).unwrap(),
            &mut entries,
            &mut queue,
            None,
            0
        ));
        assert_eq!(entries, before);
        assert_eq!(queue, [0, 1, 2, 1].map(track));
        assert!(edits.run(
            edits.command(true).unwrap(),
            &mut entries,
            &mut queue,
            None,
            0
        ));
        assert_eq!(entries, moved);
        assert_eq!(queue, [0, 1, 1, 2].map(track));
    }

    #[test]
    fn queue_edit_restores_an_empty_tail_and_rejects_stale_commands() {
        let mut edits = History::default();
        let mut queue = [0, 1].map(track).to_vec();
        let mut entries = Entries::default();
        entries.replace(queue.len());
        assert!(!edits.remove(&mut entries, &mut queue, None, 0, 0));
        assert_eq!(edits.command(false), None);
        assert!(edits.remove(&mut entries, &mut queue, None, 0, 1));
        assert_eq!(queue, [track(0)]);
        let undo = edits.command(false).unwrap();
        assert!(edits.run(undo, &mut entries, &mut queue, None, 0));
        let redo = edits.command(true).unwrap();
        assert!(edits.remove(&mut entries, &mut queue, None, 0, 1));
        assert!(!edits.run(redo, &mut entries, &mut queue, None, 0));
        assert!(!edits.run(undo, &mut entries, &mut queue, None, 0));
        let latest = edits.command(false).unwrap();
        entries.replace(1);
        assert!(!edits.run(latest, &mut entries, &mut queue, None, 0));
        assert_eq!(queue, [track(0)]);
        assert_eq!(edits.command(false), None);
    }

    #[test]
    fn queue_edit_cannot_move_a_song_that_started_playing() {
        let mut queue = [0, 1, 2].map(track).to_vec();
        let mut entries = Entries::default();
        entries.replace(queue.len());
        let mut edits = History::default();
        assert!(edits.move_row(&mut entries, &mut queue, 0, 2, 1, false));
        let undo = edits.command(false).unwrap();
        assert!(!edits.run(undo, &mut entries, &mut queue, None, 1));
        assert_eq!(queue, [0, 2, 1].map(track));
        assert!(edits.move_row(&mut entries, &mut queue, 0, 1, 2, false));
        let undo = edits.command(false).unwrap();
        edits.clear();
        assert!(!edits.run(undo, &mut entries, &mut queue, None, 0));
    }

    #[test]
    fn queue_edit_can_walk_back_through_a_move_and_two_removals() {
        let mut queue = [0, 1, 2, 1, 3].map(track).to_vec();
        let mut original = queue.clone();
        let mut entries = Entries::default();
        entries.replace(queue.len());
        entries.remember();
        entries.mark_tail(3);
        let before = entries.clone();
        let mut edits = History::default();
        assert!(edits.move_row(&mut entries, &mut queue, 0, 3, 1, false));
        assert!(edits.remove(&mut entries, &mut queue, Some(&mut original), 0, 2));
        assert!(edits.remove(&mut entries, &mut queue, Some(&mut original), 0, 1));
        let after = entries.clone();
        let step = |edits: &mut History,
                    entries: &mut Entries,
                    queue: &mut Vec<Track>,
                    original: &mut Vec<Track>,
                    redo| {
            let command = edits.command(redo).unwrap();
            assert!(edits.run(command, entries, queue, Some(original), 0));
            assert!(!edits.run(command, entries, queue, Some(original), 0));
        };
        for _ in 0..3 {
            step(&mut edits, &mut entries, &mut queue, &mut original, false);
        }
        assert_eq!(entries, before);
        assert_eq!(queue, original);
        assert_eq!(queue, [0, 1, 2, 1, 3].map(track));
        assert!(edits.command(false).is_none());
        for _ in 0..3 {
            step(&mut edits, &mut entries, &mut queue, &mut original, true);
        }
        assert_eq!(entries, after);
        assert_eq!(queue, [0, 2, 3].map(track));
        assert_eq!(queue, original);
        step(&mut edits, &mut entries, &mut queue, &mut original, false);
        assert!(edits.command(true).is_some());
        assert!(edits.move_row(&mut entries, &mut queue, 0, 1, 2, false));
        assert_eq!(edits.command(true), None);
    }

    #[test]
    fn queue_edit_keeps_only_the_latest_thirty_two_actions() {
        let mut queue = (0..40).map(track).collect();
        let mut entries = Entries::default();
        entries.replace(40);
        let mut edits = History::default();
        for _ in 0..39 {
            assert!(edits.remove(&mut entries, &mut queue, None, 0, 1));
        }
        for _ in 0..32 {
            let undo = edits.command(false).unwrap();
            assert!(edits.run(undo, &mut entries, &mut queue, None, 0));
        }
        assert_eq!(edits.command(false), None);
        assert_eq!(queue.len(), 33);
        assert_eq!(queue[0], track(0));
        assert_eq!(queue[1], track(8));
        assert_eq!(queue[32], track(39));
        edits.clear();
        assert!(edits.is_empty());
    }

    #[test]
    fn removing_a_moved_copy_also_removes_that_copy_from_the_original_order() {
        let mut original = [0, 1, 2, 1].map(track).to_vec();
        let mut entries = Entries::default();
        entries.replace(original.len());
        entries.remember();
        let first = entries.key_at(1).unwrap();
        let second = entries.key_at(3).unwrap();
        // Bring the last copy ahead of the first. Its menu still means that
        // occurrence even though the two songs are identical.
        entries.move_to(3, 1);
        let row = Row::capture(&entries, 1, 0).unwrap();
        assert_eq!(row.key, second);
        let index = row.resolve(&entries, 0).unwrap();
        let _ = entries.remove(index, Some(&mut original));
        assert_eq!(entries.key_at(1), Some(first));
        assert_eq!(row.resolve(&entries, 0), None);
        assert_eq!(entries.restore_order(0), Some(0));
        assert_eq!(original, [0, 1, 2].map(track));
        assert_eq!(entries.key_at(1), Some(first));
    }

    #[test]
    fn delayed_queue_actions_require_the_same_row_and_playhead() {
        let mut entries = Entries::default();
        entries.replace(4);
        let from = Row::capture(&entries, 1, 0).unwrap();
        let to = Row::capture(&entries, 3, 0).unwrap();
        assert_eq!(from.upcoming(&entries, 0), Some(0));
        assert_eq!(to.upcoming(&entries, 0), Some(2));
        assert_eq!(from.resolve(&entries, 1), None);
        assert_eq!(to.upcoming(&entries, 1), None);
        let playing = Row::capture(&entries, 1, 1).unwrap();
        assert_eq!(playing.upcoming(&entries, 1), None);

        // Only the destination shifted. The drop must still be rejected.
        entries.insert(2, None, 1);
        assert_eq!(from.upcoming(&entries, 0), Some(0));
        assert_eq!(to.upcoming(&entries, 0), None);
        entries.insert(1, None, 1);
        assert_eq!(from.resolve(&entries, 0), None);
        assert_eq!(entries.key_at(2), Some(from.key));

        // A replacement with the same song IDs and indices gets new keys.
        let refreshed = Row::capture(&entries, 2, 0).unwrap();
        entries.replace(6);
        assert_eq!(refreshed.resolve(&entries, 0), None);
        assert!(Row::capture(&entries, 6, 0).is_none());
    }

    #[test]
    fn old_shuffled_queues_assign_each_copy_once() {
        let visible = [1, 1, 2].map(track);
        let original = [1, 2, 1].map(track);
        let entries = Entries::default().restored(&visible, Some(&original));
        assert_eq!(entries.original_index(0), Some(0));
        assert_eq!(entries.original_index(1), Some(2));
        assert_eq!(entries.original_index(2), Some(1));
    }

    fn round_trip(queue: Vec<Track>, entries: Entries, original: Option<Vec<Track>>) -> Entries {
        let state = crate::session::SessionState {
            queue,
            queue_entries: entries,
            unshuffled: original,
            ..Default::default()
        };
        let json = serde_json::to_string(&state).unwrap();
        let saved: crate::session::SessionState = serde_json::from_str(&json).unwrap();
        saved
            .queue_entries
            .restored(&saved.queue, saved.unshuffled.as_deref())
    }

    #[test]
    fn cached_suggestion_boundary_matches_a_scan_after_queue_edits() {
        fn check(entries: &Entries, len: usize) {
            // Repeated Previous, including across a promoted suggestion.
            for first in (1..=len).rev() {
                let scanned = (first..len)
                    .rposition(|index| !entries.suggested_at(index))
                    .map_or(0, |offset| offset + 1);
                assert_eq!(entries.chosen(len - first), scanned, "starting at {first}");
            }
        }
        let mut entries = Entries::default();
        entries.replace(1853);
        entries.mark_tail(1);
        assert_eq!(entries.chosen(1852), 0);
        entries.move_suggestion(1851, false);
        assert_eq!(entries.chosen(1852), 1851);

        let mut queue = [0, 1, 2, 3, 4, 1, 5].map(track).to_vec();
        entries.replace(queue.len());
        check(&entries, queue.len());
        // The ambiguous 1s stay manual, interleaved with known suggestions.
        let legacy = ["1", "2", "4", "5"].map(String::from);
        entries.migrate_suggestions(&legacy, &queue, None);
        check(&entries, queue.len());
        let _ = entries.remove(5, None);
        queue.remove(5);
        check(&entries, queue.len());
        entries.insert(5, None, 1);
        queue.insert(5, track(5));
        check(&entries, queue.len());
        let moved = queue.remove(6);
        queue.insert(1, moved);
        entries.move_to(6, 1);
        check(&entries, queue.len());
        entries.move_suggestion(1, false);
        entries.mark_tail(4);
        check(&entries, queue.len());
        queue[5].title = "hidden".into();
        let mut shuffled = shuffled_from(&queue, &mut entries, 0, 0, |t| t.title == "hidden");
        check(&entries, shuffled.len());
        entries = round_trip(shuffled.clone(), entries, Some(queue.clone()));
        check(&entries, shuffled.len());
        entries.filter(&mut shuffled, Some(&mut queue), 1, |t, auto| {
            auto && t.id.as_str() == "4"
        });
        check(&entries, shuffled.len());
        assert_eq!(entries.restore_order(0), Some(0));
        check(&entries, queue.len());
        entries.group_upcoming(&mut queue, 1);
        check(&entries, queue.len());
        entries.prune(2, None);
        check(&entries, queue.len() - 2);
        entries.forget_suggestions();
        check(&entries, queue.len() - 2);
    }

    #[test]
    fn suggested_copies_survive_shuffle_and_restore_without_claiming_manual_copies() {
        let mut original = [0, 1, 2].map(track).to_vec();
        let mut entries = Entries::default().restored(&original, None);
        entries.mark_tail(1);
        // A plain, consecutive range omits the current array in the snapshot.
        entries = round_trip(original.clone(), entries, None);
        assert_eq!(entries.chosen(2), 0);
        let automatic = entries.key_at(1);
        for _ in 0..2 {
            entries.insert(1, None, 1);
            original.insert(1, track(1));
        }
        assert_eq!(entries.chosen(4), 2);
        let mut visible = shuffled_from(&original, &mut entries, 0, 0, |_| false);
        assert_eq!(entries.chosen(4), 2);
        assert!(!entries.suggested_at(1) && !entries.suggested_at(2));
        assert!(entries.suggested_at(3) && entries.suggested_at(4));
        entries = round_trip(visible.clone(), entries, Some(original.clone()));
        entries.filter(&mut visible, Some(&mut original), 1, |_, automatic| {
            automatic
        });
        assert_eq!(visible, [0, 1, 1].map(track));
        assert_eq!(entries.restore_order(0), Some(0));
        assert_eq!(original, [0, 1, 1].map(track));
        assert!((0..3).all(|index| entries.key_at(index) != automatic));
        assert!(!entries.has_suggestions());
    }

    #[test]
    fn dragging_a_suggestion_changes_only_its_key_in_both_orders() {
        let mut original = [0, 3, 1, 1, 2].map(track).to_vec();
        let mut entries = Entries::default().restored(&original, None);
        entries.mark_tail(2);
        entries.remember();
        let moved = entries.key_at(3);
        entries.move_to(3, 1);
        entries.move_suggestion(1, false);
        assert_eq!(entries.chosen(4), 2);
        assert_eq!(entries.restore_order(0), Some(0));
        entries.group_upcoming(&mut original, 1);
        assert_eq!(entries.key_at(2), moved);
        assert!(!entries.suggested_at(2) && entries.suggested_at(3));
        entries.filter(&mut original, None, 1, |song, auto| {
            auto && song.id.as_str() == "1"
        });
        assert_eq!(original, [0, 3, 1, 2].map(track));
        assert_eq!(entries.key_at(2), moved);
        assert!(entries.suggested_at(3));
    }

    #[test]
    fn legacy_suggestions_require_matching_counts_including_played_and_hidden_copies() {
        // 1 has a played copy. 2 has an extra copy excluded from shuffle.
        // 3 appears twice in both the queue and the legacy suggestion list.
        // 4 has lost a copy since the old list was written. 5 is unique.
        let original = [1, 0, 1, 2, 2, 3, 3, 4, 5].map(track);
        let visible = [1, 0, 1, 2, 3, 3, 4, 5].map(track);
        let mut entries = Entries::default().restored(&visible, Some(&original));
        let ids = ["1", "2", "3", "3", "4", "4", "5"].map(String::from);
        entries.migrate_suggestions(&ids, &visible, Some(&original));
        let marked: Vec<_> = (0..visible.len())
            .filter(|&i| entries.suggested_at(i))
            .collect();
        assert_eq!(marked, [4, 5, 7]);
        assert_eq!(entries.restore_order(1), Some(1));
        let marked: Vec<_> = (0..original.len())
            .filter(|&i| entries.suggested_at(i))
            .collect();
        assert_eq!(marked, [5, 6, 8]);
    }

    #[test]
    fn an_explicit_empty_suggestion_set_wins_over_legacy_ids() {
        let queue = [0, 1].map(track).to_vec();
        let mut entries = Entries::default().restored(&queue, None);
        entries.mark_tail(1);
        entries.move_suggestion(1, false);
        let mut saved = round_trip(queue.clone(), entries, None);
        saved.migrate_suggestions(&["1".into()], &queue, None);
        assert!(!saved.has_suggestions());
    }

    #[test]
    fn repaired_entry_keys_do_not_inherit_suggestion_markers() {
        let queue = [0, 1].map(track);
        let broken: Entries =
            serde_json::from_str(r#"{"next":2,"current":[0,0],"suggested":[1]}"#).unwrap();
        let mut repaired = broken.restored(&queue, None);
        repaired.migrate_suggestions(&["1".into()], &queue, None);
        assert_ne!(repaired.key_at(0), repaired.key_at(1));
        assert!(!repaired.has_suggestions());
    }

    #[test]
    fn dropping_suggestions_also_removes_a_hidden_copy_from_the_original_order() {
        let mut original = [0, 1, 1, 2].map(track).to_vec();
        original[2].title = "hidden".into();
        let mut entries = Entries::default().restored(&original, None);
        entries.mark_tail(2);
        let mut visible = shuffled_from(&original, &mut entries, 0, 0, |t| t.title == "hidden");
        assert_eq!(visible, [0, 1, 2].map(track));
        let mut saved = round_trip(visible.clone(), entries, Some(original.clone()));
        saved.filter(&mut visible, Some(&mut original), 1, |_, automatic| {
            automatic
        });
        assert_eq!(saved.restore_order(0), Some(0));
        assert_eq!(original, [0, 1].map(track));
        assert_eq!(visible, original);
    }

    #[tokio::test]
    async fn spacing_artists_keeps_the_similar_songs_after_the_chosen_ones() {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        let by = |id, name: &str| Track {
            artist: name.into(),
            artist_id: None,
            ..track(id)
        };
        app.space_artists = true;
        let _ = app.play_tracks((0..4).map(|id| by(id, "A")).collect(), 0);
        app.append_tracks((4..8).map(|id| by(id, "B")).collect(), true);
        app.toggle_shuffle();
        assert_eq!(app.chosen_upcoming(), 3);
        assert!(app.queue[1..4].iter().all(|song| song.artist == "A"));
        // A new round mixes everything, so the boundary is counted again.
        app.repeat = Repeat::All;
        app.queue_index = app.queue.len() - 1;
        let _ = app.advance();
        let last = app
            .upcoming()
            .iter()
            .rposition(|song| song.artist == "A")
            .map_or(0, |at| at + 1);
        assert_eq!(app.chosen_upcoming(), last);
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn the_second_copy_stays_current_through_a_shuffle_and_restore() {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        app.queue = [1, 2, 1, 3].map(track).to_vec();
        app.queue_index = 2;
        app.toggle_shuffle();
        app.enqueue_first(track(4));
        let raw = serde_json::to_vec(&app.session_state()).unwrap();
        let saved: crate::session::SessionState = serde_json::from_slice(&raw).unwrap();
        app.queue_entries = saved
            .queue_entries
            .restored(&saved.queue, saved.unshuffled.as_deref());
        app.queue = saved.queue;
        app.unshuffled = saved.unshuffled;
        app.toggle_shuffle();
        assert_eq!(app.queue_index, 2);
        assert_eq!(app.queue, [1, 2, 1, 4, 3].map(track));

        app.queue_index = 0;
        app.toggle_shuffle();
        assert!(app.remove_upcoming("1"));
        app.toggle_shuffle();
        assert_eq!(
            (app.queue_index, &app.queue[..]),
            (0, &[1, 2, 4, 3].map(track)[..])
        );
        app.enqueue_first(track(1));
        app.toggle_shuffle();
        assert!(app.clear_upcoming());
        app.toggle_shuffle();
        assert_eq!(app.queue, [track(1)]);
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn the_system_says_which_shuffle_and_repeat_it_wants() {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        app.queue = (0..6).map(track).collect();
        for on in [true, true, false, false] {
            drop(app.update(Message::SetShuffle(on)));
            assert_eq!(app.shuffle, on);
        }
        assert_eq!(app.queue, (0..6).map(track).collect::<Vec<_>>());
        for repeat in [Repeat::One, Repeat::One, Repeat::Off, Repeat::All] {
            drop(app.update(Message::SetRepeat(repeat)));
            assert_eq!(app.repeat, repeat);
        }
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn clearing_keeps_the_current_song_and_what_was_played() {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        app.queue = (0..6).map(track).collect();
        app.queue_index = 2;
        app.toggle_shuffle();
        app.queue_source = Some("Playlist".into());
        assert!(app.clear_upcoming());
        let titles = |app: &App| -> Vec<String> {
            app.queue.iter().map(|track| track.title.clone()).collect()
        };
        assert_eq!(titles(&app), ["0", "1", "2"]);
        assert!(app.station.is_none() && app.queue_source.is_none());
        assert!(!app.clear_upcoming());
        // The removed songs do not come back with the original order.
        app.toggle_shuffle();
        assert_eq!((titles(&app).len(), app.queue_index), (3, 2));
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn unavailable_songs_never_enter_the_queue() {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        let soon = |index| {
            let mut track = track(index);
            track.info.unavailable = true;
            track
        };
        let ids = |app: &App| -> Vec<String> {
            app.queue.iter().map(|track| track.title.clone()).collect()
        };
        let album = vec![soon(0), track(1), soon(2), track(3)];
        let _ = app.play_tracks(album.clone(), 0);
        assert!(app.queue.is_empty(), "choosing it does nothing");
        let _ = app.play_tracks(album, 3);
        assert_eq!(
            (ids(&app), app.queue_index),
            (vec!["1".into(), "3".into()], 1)
        );
        app.enqueue(vec![soon(4), track(5)]);
        app.enqueue_first(soon(6));
        app.enqueue_random(soon(7));
        assert_eq!(ids(&app), ["1", "3", "5"]);
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn repeat_all_reshuffles_at_the_boundary_and_keeps_the_prepared_song() {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        let original: Vec<_> = (0..12).map(track).collect();
        app.queue = original.clone();
        app.shuffle = true;
        app.unshuffled = Some(original.clone());
        app.repeat = Repeat::All;
        for _ in 0..32 {
            app.queue_index = 10;
            let last = app.queue[11].clone();
            assert_eq!(app.advance(), Some(last.clone()));
            let old_start = app.queue[0].clone();
            let prepared = app.queue[app.following_index().unwrap()].clone();
            assert_eq!(app.advance(), Some(prepared.clone()));
            assert_eq!(app.queue_index, 0);
            assert_eq!(app.queue[0], prepared);
            assert_ne!(prepared.id, last.id);
            assert_ne!(prepared.id, old_start.id);
            let mut cycle = app.queue.clone();
            cycle.sort_by_key(|t| t.title.parse::<usize>().unwrap());
            assert_eq!(cycle, original);
        }
        let current = app.queue[0].clone();
        app.toggle_shuffle();
        assert_eq!(app.queue, original);
        assert_eq!(app.queue[app.queue_index], current);
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn repeating_small_queues_and_duplicate_songs() {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        app.shuffle = true;
        app.repeat = Repeat::All;
        for n in 0..=2 {
            app.queue = (0..n).map(track).collect();
            app.queue_index = n.saturating_sub(1);
            let expected = app.queue.first().cloned();
            assert_eq!(app.advance(), expected);
        }
        app.queue = vec![track(1), track(1), track(2), track(1)];
        app.queue_index = 3;
        assert_eq!(app.advance(), Some(track(2)));
        assert_eq!(app.queue.iter().filter(|t| t.id.0 == "1").count(), 3);
        app.repeat = Repeat::Off;
        app.queue_index = 3;
        assert_eq!(app.advance(), None);
        app.repeat = Repeat::One;
        assert_eq!(app.advance(), None);
        app.shuffle = false;
        app.repeat = Repeat::All;
        let plain = app.queue.clone();
        assert_eq!(app.advance(), Some(plain[0].clone()));
        assert_eq!(app.queue, plain);
        app.services.engine.shutdown();
    }

    #[test]
    fn only_repeat_all_wraps_around() {
        assert_eq!(following(0, 3, Repeat::Off), Some(1));
        assert_eq!(following(2, 3, Repeat::Off), None);
        assert_eq!(following(2, 3, Repeat::All), Some(0));
        assert_eq!(following(0, 0, Repeat::All), None);
    }
}
