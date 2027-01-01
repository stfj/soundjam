//! Search and ordering of the tracks of a playlist.

use std::borrow::Cow;
use std::sync::{Arc, Weak};

use am_core::Track;

/// What a playlist is ordered by. `Added` is the order of the playlist itself,
/// where a new track goes to the end.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SortKey {
    #[default]
    Added,
    Title,
    Artist,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct PlaylistSort {
    pub key: SortKey,
    pub descending: bool,
}

impl PlaylistSort {
    /// Position of the key in the selector.
    pub fn index(self) -> usize {
        match self.key {
            SortKey::Added => 0,
            SortKey::Title => 1,
            SortKey::Artist => 2,
        }
    }

    pub fn key_at(index: usize) -> SortKey {
        match index {
            1 => SortKey::Title,
            2 => SortKey::Artist,
            _ => SortKey::Added,
        }
    }

    /// The form written to `config.toml`.
    pub fn encode(self) -> String {
        let key = match self.key {
            SortKey::Added => "added",
            SortKey::Title => "title",
            SortKey::Artist => "artist",
        };
        let direction = if self.descending { "desc" } else { "asc" };
        format!("{key}:{direction}")
    }

    /// Anything unknown reads as the default.
    pub fn decode(value: &str) -> Self {
        let (key, direction) = value.split_once(':').unwrap_or((value, "asc"));
        Self {
            key: match key {
                "title" => SortKey::Title,
                "artist" => SortKey::Artist,
                _ => SortKey::Added,
            },
            descending: direction == "desc",
        }
    }
}

impl crate::App {
    // The local row and its linked cloud playlist have the same default.
    fn playlist_preference_id<'a>(&'a self, id: &'a str) -> &'a str {
        crate::collections::local_playlist_row(id)
            .and_then(|row| self.local_playlists.iter().find(|p| p.id == row))
            .and_then(|p| p.apple_id.as_deref())
            .filter(|apple| !apple.is_empty())
            .unwrap_or(id)
    }

    pub(crate) fn shuffle_by_default(&self, id: &str) -> bool {
        let config = self.services.config.lock();
        let lists = &config.ui.shuffle_playlists;
        !lists.is_empty() && lists.contains(self.playlist_preference_id(id))
    }

    pub(crate) fn set_playlist_shuffle(&self, id: &str, on: bool) {
        let id = self.playlist_preference_id(id);
        let mut config = self.services.config.lock();
        if on {
            config.ui.shuffle_playlists.insert(id.to_owned());
        } else {
            config.ui.shuffle_playlists.remove(id);
        }
    }

    /// The order last chosen for this playlist.
    pub(crate) fn playlist_sort(&self, id: &str) -> PlaylistSort {
        let config = self.services.config.lock();
        let saved = config.ui.playlist_sort.get(id);
        saved.map_or_else(PlaylistSort::default, |value| PlaylistSort::decode(value))
    }

    /// Kept in `config.toml`, which the next tick writes.
    pub(crate) fn set_playlist_sort(&mut self, id: String, sort: PlaylistSort) {
        let mut config = self.services.config.lock();
        config.ui.playlist_sort.insert(id, sort.encode());
    }
}

/// What the open playlist page shows, rebuilt only when its inputs change.
#[derive(Default)]
pub(crate) struct PlaylistView {
    id: String,
    pub query: String,
    sort: Option<PlaylistSort>,
    /// A write through Arc::make_mut detaches this observer without
    /// cloning the songs. A replacement list also has its own identity.
    source: Weak<Vec<Track>>,
    /// Source row of each song in the sorted queue.
    order: Vec<usize>,
    filter: String,
    ordered: Arc<Vec<Track>>,
    shown: Arc<Vec<Track>>,
    /// While the rows are drawn: the whole playlist, which a click plays.
    pub queue: Option<Arc<Vec<Track>>>,
}

impl PlaylistView {
    /// The whole playlist in order, and the rows matching the search.
    pub fn arrange(
        &mut self,
        id: &str,
        tracks: &Arc<Vec<Track>>,
        sort: PlaylistSort,
    ) -> (Arc<Vec<Track>>, Arc<Vec<Track>>) {
        if self.id != id {
            id.clone_into(&mut self.id);
            self.query.clear();
            self.sort = None;
        }

        // An ordinary frame can reuse the view without visiting any rows.
        // A refresh can replace the list with identical data. Compare all
        // metadata in that case before deciding whether to sort again.
        let source = Arc::downgrade(tracks);
        let same = self.source.ptr_eq(&source);
        self.source = source;
        let changed = self.sort != Some(sort) || (!same && !self.matches_source(tracks));
        if changed {
            self.order = order(tracks, sort);
            self.ordered = Arc::new(self.order.iter().map(|&i| tracks[i].clone()).collect());
            self.sort = Some(sort);
        }

        let filter = self.query.trim();
        if changed || filter != self.filter {
            self.shown = if filter.is_empty() {
                self.ordered.clone()
            } else {
                // Appending to a word or adding another word can only narrow
                // the results. Deletions and other edits need the full list.
                let source = if !changed && filter.starts_with(&self.filter) {
                    &self.shown
                } else {
                    &self.ordered
                };
                match filter_tracks(source, filter) {
                    Cow::Borrowed(_) => source.clone(),
                    Cow::Owned(rows) => Arc::new(rows),
                }
            };
            filter.clone_into(&mut self.filter);
        }
        (self.ordered.clone(), self.shown.clone())
    }

    fn matches_source(&self, tracks: &[Track]) -> bool {
        self.order.len() == tracks.len()
            && self
                .order
                .iter()
                .zip(self.ordered.iter())
                .all(|(&i, t)| tracks[i] == *t)
    }

    /// Keep the search text for Back, but let go of sorted and filtered
    /// copies once their source is no longer open.
    pub fn release_closed(&mut self) {
        if self.sort.is_some() && self.source.strong_count() == 0 {
            *self = Self {
                id: std::mem::take(&mut self.id),
                query: std::mem::take(&mut self.query),
                ..Self::default()
            };
        }
    }

    /// Find the selected row in the complete queue.
    pub fn queue_from(&self, track: &Track, index: usize) -> Option<(Vec<Track>, usize)> {
        let queue = self.queue.as_ref()?;
        let start = if self.filter.is_empty() {
            index
        } else {
            // The same recording may appear more than once. Match the
            // occurrence the listener selected, only when they click it.
            let occurrence = self
                .shown
                .get(..index)?
                .iter()
                .filter(|t| *t == track)
                .count();
            queue
                .iter()
                .enumerate()
                .filter(|(_, t)| *t == track)
                .nth(occurrence)?
                .0
        };
        Some((queue.to_vec(), start))
    }
}

/// Lower case without the accents of Latin letters, so that "E" finds "È".
pub(crate) fn fold(value: &str) -> String {
    if value.is_ascii() {
        return value.to_ascii_lowercase();
    }
    value
        .chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            other => other,
        })
        .collect()
}

/// Source indices in the chosen order.
fn order(tracks: &[Track], sort: PlaylistSort) -> Vec<usize> {
    let mut out: Vec<_> = (0..tracks.len()).collect();
    match sort.key {
        SortKey::Added => {}
        SortKey::Title => {
            out.sort_by_cached_key(|&i| (fold(&tracks[i].title), fold(&tracks[i].artist)))
        }
        // Within an artist the albums stay together, in their own track order.
        SortKey::Artist => out.sort_by_cached_key(|&i| {
            let t = &tracks[i];
            (
                fold(&t.artist),
                fold(&t.album),
                t.disc_number,
                t.track_number,
                fold(&t.title),
            )
        }),
    }
    if sort.descending {
        out.reverse();
    }
    out
}

pub(crate) fn sorted(tracks: &[Track], sort: PlaylistSort) -> Vec<Track> {
    if sort.key == SortKey::Added {
        return if sort.descending {
            tracks.iter().rev().cloned().collect()
        } else {
            tracks.to_vec()
        };
    }
    order(tracks, sort)
        .into_iter()
        .map(|i| tracks[i].clone())
        .collect()
}

/// Tracks whose title, artist or album contain every word of `query`.
pub fn matching(tracks: &[Track], query: &str) -> Vec<Track> {
    filter_tracks(tracks, query).into_owned()
}

// A first character often matches the entire list. A longer query can
// still match every previous result. Don't copy any rows until one drops out.
fn filter_tracks<'a>(tracks: &'a [Track], query: &str) -> Cow<'a, [Track]> {
    let words: Vec<String> = query.split_whitespace().map(fold).collect();
    let matches = |t: &Track| {
        let text = fold(&format!("{}\n{}\n{}", t.title, t.artist, t.album));
        words.iter().all(|word| text.contains(word))
    };
    let Some(miss) = tracks.iter().position(|t| !matches(t)) else {
        return Cow::Borrowed(tracks);
    };
    let mut rows = tracks[..miss].to_vec();
    rows.extend(tracks[miss + 1..].iter().filter(|t| matches(t)).cloned());
    Cow::Owned(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(title: &str, artist: &str) -> Track {
        Track {
            id: am_core::Id::new(title),
            title: title.into(),
            artist: artist.into(),
            album: "Disc".into(),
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

    fn titles(tracks: &[Track]) -> Vec<&str> {
        tracks.iter().map(|t| t.title.as_str()).collect()
    }

    fn list() -> Vec<Track> {
        vec![
            track("Zebra", "anna"),
            track("Èra", "Carlo"),
            track("alba", "Bruno"),
        ]
    }

    #[tokio::test]
    async fn shuffle_defaults_stay_with_the_playlist_and_leave_the_queue_alone() {
        use crate::{App, Message};
        let services = crate::glass::preview_tests::services().await;
        let (mut app, _) = App::new(services.clone());
        app.queue = vec![track("First", "Artist"), track("Second", "Artist")];
        let original = app.queue.clone();
        app.local_playlists.push(am_db::Playlist {
            id: 4,
            name: "Mix".into(),
            description: None,
            apple_id: Some("p.one".into()),
            library_year: None,
            items: Vec::new(),
        });
        let local = crate::collections::local_playlist_id(4);
        assert!(!app.shuffle_by_default("p.one"));
        drop(app.update(Message::SetPlaylistShuffle(local.clone(), true)));
        assert!(app.shuffle_by_default("p.one"));
        assert!(app.shuffle_by_default(&local));
        assert!(!app.shuffle_by_default("p.two"));
        assert!(!app.shuffle);
        assert_eq!(app.queue, original);
        drop(app.update(Message::SetPlaylistShuffle("p.one".into(), false)));
        assert!(!app.shuffle_by_default(&local));
        assert!(app.services.config.lock().ui.shuffle_playlists.is_empty());
        services.engine.shutdown();
    }

    #[test]
    fn orders_by_each_key_in_both_directions() {
        let by = |key, descending| sorted(&list(), PlaylistSort { key, descending });
        assert_eq!(titles(&by(SortKey::Added, false)), ["Zebra", "Èra", "alba"]);
        assert_eq!(titles(&by(SortKey::Added, true)), ["alba", "Èra", "Zebra"]);
        assert_eq!(titles(&by(SortKey::Title, false)), ["alba", "Èra", "Zebra"]);
        assert_eq!(titles(&by(SortKey::Title, true)), ["Zebra", "Èra", "alba"]);
        assert_eq!(
            titles(&by(SortKey::Artist, false)),
            ["Zebra", "alba", "Èra"]
        );
    }

    #[test]
    fn unchanged_refresh_reuses_the_order_and_an_edit_keeps_the_source_buffer() {
        let mut view = PlaylistView::default();
        let tracks = Arc::new(list());
        let sort = PlaylistSort {
            key: SortKey::Added,
            descending: true,
        };
        let (queue, _) = view.arrange("p.1", &tracks, sort);
        let mut refreshed = Arc::new(list());
        let (same, _) = view.arrange("p.1", &refreshed, sort);
        assert!(Arc::ptr_eq(&queue, &same));
        assert_eq!(Arc::strong_count(&refreshed), 1);
        let buffer = refreshed.as_ptr();
        Arc::make_mut(&mut refreshed).swap(0, 1);
        assert_eq!(refreshed.as_ptr(), buffer);
        let (changed, _) = view.arrange("p.1", &refreshed, sort);
        assert_eq!(titles(&changed), ["alba", "Zebra", "Èra"]);
    }

    #[test]
    fn closed_playlist_releases_rows_and_keeps_the_search_for_back() {
        let mut view = PlaylistView::default();
        let tracks = Arc::new(list());
        let sort = PlaylistSort::default();
        view.arrange("p.1", &tracks, sort);
        view.query = "zeb".to_string();
        let (queue, shown) = view.arrange("p.1", &tracks, sort);
        let held = (Arc::downgrade(&queue), Arc::downgrade(&shown));
        drop((queue, shown));
        view.release_closed();
        assert!(held.0.upgrade().is_some());
        drop(tracks);
        view.release_closed();
        assert!(held.0.upgrade().is_none());
        assert!(held.1.upgrade().is_none());
        let (_, restored) = view.arrange("p.1", &Arc::new(list()), sort);
        assert_eq!(titles(&restored), ["Zebra"]);
    }

    #[test]
    fn an_edited_song_is_shown_again() {
        let mut view = PlaylistView::default();
        let mut tracks = Arc::new(list());
        let sort = PlaylistSort::default();
        view.arrange("p.1", &tracks, sort);
        Arc::make_mut(&mut tracks)[0].title = "New".into();
        let (_, shown) = view.arrange("p.1", &tracks, sort);
        assert_eq!(shown[0].title, "New");
    }

    #[test]
    fn search_ignores_case_and_accents() {
        assert_eq!(titles(&matching(&list(), "ERA")), ["Èra"]);
        assert_eq!(titles(&matching(&list(), "disc bru")), ["alba"]);
        assert!(matching(&list(), "nothing").is_empty());
        assert_eq!(matching(&list(), "  ").len(), 3);
    }

    #[test]
    fn typing_reuses_the_order_and_metadata_changes_invalidate_it() {
        let mut view = PlaylistView::default();
        let mut tracks = Arc::new(list());
        let sort = PlaylistSort {
            key: SortKey::Artist,
            descending: true,
        };
        let (queue, _) = view.arrange("p.1", &tracks, sort);
        view.query = "disc".into();
        let (_, all) = view.arrange("p.1", &tracks, sort);
        assert!(Arc::ptr_eq(&all, &queue));
        view.query = "br".into();
        let (_, both) = view.arrange("p.1", &tracks, sort);
        assert_eq!(titles(&both), ["alba", "Zebra"]);
        for query in ["BRU", "bru disc"] {
            view.query = query.into();
            let (same, shown) = view.arrange("p.1", &tracks, sort);
            assert!(Arc::ptr_eq(&same, &queue));
            assert_eq!(titles(&shown), ["alba"]);
        }
        view.query = "br".into();
        let (_, widened) = view.arrange("p.1", &tracks, sort);
        assert_eq!(titles(&widened), ["alba", "Zebra"]);
        view.query = "bru".into();
        Arc::make_mut(&mut tracks)[2].info.audio = Some(am_core::AudioBadge::Lossless);
        let (updated, shown) = view.arrange("p.1", &tracks, sort);
        assert!(!Arc::ptr_eq(&updated, &queue));
        assert_eq!(shown[0].info.audio, Some(am_core::AudioBadge::Lossless));
        Arc::make_mut(&mut tracks)[2].artist = "Different".into();
        assert!(view.arrange("p.1", &tracks, sort).1.is_empty());
        let (new, shown) = view.arrange("p.2", &tracks, sort);
        assert!(Arc::ptr_eq(&new, &shown));
    }

    #[test]
    fn extending_a_filter_keeps_the_same_rows_until_a_song_drops_out() {
        let mut view = PlaylistView::default();
        let tracks = Arc::new(list());
        let sort = PlaylistSort::default();
        view.arrange("p.1", &tracks, sort);
        view.query = "br".into();
        let (_, both) = view.arrange("p.1", &tracks, sort);
        assert_eq!(titles(&both), ["Zebra", "alba"]);
        view.query.push_str(" disc");
        let (_, still_both) = view.arrange("p.1", &tracks, sort);
        assert!(Arc::ptr_eq(&both, &still_both));
        view.query.push_str(" anna");
        let (_, one) = view.arrange("p.1", &tracks, sort);
        assert_eq!(titles(&one), ["Zebra"]);
        view.query = "disc".into();
        let (queue, all) = view.arrange("p.1", &tracks, sort);
        assert!(Arc::ptr_eq(&queue, &all));
    }

    #[test]
    fn filtered_duplicates_start_at_the_selected_occurrence() {
        let mut view = PlaylistView::default();
        let mut tracks = Arc::new(list());
        let copy = tracks[0].clone();
        Arc::make_mut(&mut tracks).push(copy);
        let sort = PlaylistSort {
            key: SortKey::Added,
            descending: true,
        };
        view.arrange("p.1", &tracks, sort);
        view.query = "Zebra".into();
        let (queue, shown) = view.arrange("p.1", &tracks, sort);
        view.queue = Some(queue);
        let (full, start) = view.queue_from(&shown[1], 1).unwrap();
        assert_eq!(titles(&full), ["Zebra", "alba", "Èra", "Zebra"]);
        assert_eq!(start, 3);
        view.query.clear();
        let (_, shown) = view.arrange("p.1", &tracks, sort);
        assert_eq!(view.queue_from(&shown[1], 1).unwrap().1, 1);
    }

    #[test]
    fn the_saved_form_reads_back() {
        for key in [SortKey::Added, SortKey::Title, SortKey::Artist] {
            for descending in [false, true] {
                let sort = PlaylistSort { key, descending };
                assert_eq!(PlaylistSort::decode(&sort.encode()), sort);
            }
        }
        assert_eq!(PlaylistSort::decode("unknown"), PlaylistSort::default());
    }
}
