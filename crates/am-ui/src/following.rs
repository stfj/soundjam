//! Release alerts live on this device, independently of Apple favorites and
//! the Bluesky group. Only followed catalog artist IDs are polled.
use crate::{App, Message, Task};
use am_applemusic::{
    artist::ArtistRelease,
    search::{Item, Kind},
};
use chrono::{Local, NaiveDate};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const INTERVAL: Duration = Duration::from_secs(60 * 60);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Artist {
    pub name: String,
    pub since: NaiveDate,
    initialized: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Notice {
    pub release: ArtistRelease,
    pub unread: bool,
    artists: BTreeSet<String>,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Library {
    pub artists: BTreeMap<String, Artist>,
    pub notices: BTreeMap<String, Notice>,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 20 && id.bytes().all(|c| c.is_ascii_digit())
}

impl Library {
    fn remove(&mut self, id: &str) {
        self.artists.remove(id);
        self.notices.retain(|_, notice| {
            notice.artists.remove(id);
            !notice.artists.is_empty()
        });
    }

    /// Keep one existing release for context. Future dates (preorders) must
    /// stay eligible for an alert when their actual release day arrives.
    fn merge(&mut self, id: &str, releases: Vec<ArtistRelease>, today: NaiveDate) -> bool {
        let Some(artist) = self.artists.get_mut(id) else {
            return false;
        };
        let first = !artist.initialized;
        let mut changed = first;
        let previous = releases
            .iter()
            .filter(|r| r.date < artist.since)
            .max_by_key(|r| r.date)
            .map(|r| r.id.clone());
        for r in releases {
            if r.date > today || !valid_id(&r.id) {
                continue;
            }
            if r.date < artist.since && !(first && previous.as_ref() == Some(&r.id)) {
                continue;
            }
            // A first check after a day offline still catches releases since
            // following. Same-day records already out on first check are read.
            let unread = r.date > artist.since || (!first && r.date == artist.since);
            let item = self.notices.entry(r.id.clone()).or_insert_with(|| Notice {
                release: r.clone(),
                unread,
                artists: BTreeSet::new(),
            });
            changed |= item.artists.insert(id.to_string());
            if item.release != r {
                item.release = r;
                changed = true;
            }
        }
        artist.initialized = true;
        changed
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tab {
    #[default]
    Releases,
    New,
    Artists,
}

#[derive(Clone, Debug)]
pub enum Action {
    Follow(String, String),
    Unfollow(String),
    Tab(Tab),
    Query(String),
    Search,
    Found(u64, Option<Vec<Item>>),
    Refresh,
    Checked(u64, Option<Vec<ArtistRelease>>),
    Open(String),
    MarkAll,
}

#[derive(Default)]
pub struct Following {
    path: PathBuf,
    pub library: Library,
    pub unread: usize,
    pub order: Vec<String>,
    /// The most recent release known of each artist, by their ids.
    latest: BTreeMap<String, String>,
    pub tab: Tab,
    pub query: String,
    pub matches: Option<Vec<Item>>,
    pub searching: bool,
    search_id: u64,
    pub error: String,
    pub failed: BTreeSet<String>,
    pub last_check: String,
    damaged: bool,
    pending: VecDeque<String>,
    current: Option<String>,
    request_id: u64,
    next: Option<Instant>,
}

impl Following {
    pub fn load(dir: &Path) -> Self {
        let path = dir.join("soundjam-following.json");
        let mut f = Self {
            path,
            ..Default::default()
        };
        match std::fs::read(&f.path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(library) => f.library = library,
                Err(_) => f.damaged = true,
            },
            Err(e) => f.damaged = e.kind() != std::io::ErrorKind::NotFound,
        }
        if f.damaged {
            f.error = "Couldn’t read Following. Your saved file has been preserved.".into();
        }
        f.index();
        f.schedule();
        f
    }

    fn index(&mut self) {
        let items = &self.library.notices;
        self.unread = items.values().filter(|n| n.unread).count();
        self.order = items.keys().cloned().collect();
        self.order
            .sort_by_key(|id| std::cmp::Reverse(items[id].release.date));
        self.latest.clear();
        // From the oldest to the most recent, so the last one written stays.
        for id in self.order.iter().rev() {
            for artist in &items[id].artists {
                self.latest.insert(artist.clone(), id.clone());
            }
        }
    }

    /// The artists followed with the last release known of each: those with
    /// the most recent one first, then those without any, by name.
    pub fn roster(&self) -> Vec<(&str, &Artist, Option<&Notice>)> {
        let mut roster: Vec<_> = self
            .library
            .artists
            .iter()
            .map(|(id, artist)| {
                let last = self
                    .latest
                    .get(id)
                    .and_then(|release| self.library.notices.get(release));
                (id.as_str(), artist, last)
            })
            .collect();
        roster.sort_by(|a, b| {
            let date = |entry: &(&str, &Artist, Option<&Notice>)| entry.2.map(|n| n.release.date);
            date(b)
                .cmp(&date(a))
                .then_with(|| a.1.name.to_lowercase().cmp(&b.1.name.to_lowercase()))
        });
        roster
    }

    fn save(&mut self) {
        self.index();
        let write = || -> std::io::Result<()> {
            let dir = self
                .path
                .parent()
                .ok_or_else(|| std::io::Error::other("path"))?;
            std::fs::create_dir_all(dir)?;
            let mut temp = tempfile::NamedTempFile::new_in(dir)?;
            serde_json::to_writer(temp.as_file_mut(), &self.library)?;
            temp.persist(&self.path)?;
            Ok(())
        };
        if write().is_err() {
            self.error = "Couldn’t save Following on this device.".into();
        }
    }

    pub fn label(&self) -> String {
        if self.unread == 0 {
            "Following".into()
        } else {
            format!("Following   ·   {}", self.unread)
        }
    }

    pub fn follows(&self, id: &str) -> bool {
        self.library.artists.contains_key(id)
    }

    pub fn busy(&self) -> bool {
        self.current.is_some() || !self.pending.is_empty()
    }

    fn schedule(&mut self) {
        self.pending = self
            .library
            .artists
            .keys()
            .filter(|id| valid_id(id))
            .cloned()
            .collect();
        self.next = None;
    }

    pub fn poll(&mut self, services: &crate::Services) -> Option<Task<Message>> {
        if self.library.artists.is_empty()
            || self.current.is_some()
            || self.next.is_some_and(|at| Instant::now() < at)
        {
            return None;
        }
        let apple = services.apple.read().clone()?;
        if self.pending.is_empty() {
            self.schedule();
        }
        let id = self.pending.pop_front()?;
        self.current = Some(id.clone());
        self.request_id += 1;
        let key = self.request_id;
        Some(Task::perform(
            async move {
                tokio::time::timeout(Duration::from_secs(20), apple.artist_releases(&id))
                    .await
                    .ok()?
                    .ok()
            },
            move |result| Message::Following(Action::Checked(key, result)),
        ))
    }

    fn checked(&mut self, key: u64, result: Option<Vec<ArtistRelease>>) {
        if self.request_id != key {
            return;
        }
        let Some(id) = self.current.take() else {
            return;
        };
        if let Some(items) = result {
            self.failed.remove(&id);
            if self.library.merge(&id, items, Local::now().date_naive()) {
                self.save();
            }
        } else if self.follows(&id) {
            self.failed.insert(id);
        }
        // Space out catalog reads. Never fetch multiple artists at once.
        let delay = if self.pending.is_empty() {
            self.last_check = Local::now().format("%H:%M").to_string();
            INTERVAL
        } else {
            Duration::from_secs(1)
        };
        self.next = Some(Instant::now() + delay);
    }
}

impl App {
    pub(crate) fn update_following(&mut self, action: Action) -> Task<Message> {
        let f = &mut self.following;
        if f.damaged {
            self.error = Some(f.error.clone());
            return Task::none();
        }
        match action {
            Action::Follow(id, name) => {
                if !valid_id(&id) || name.trim().is_empty() || f.follows(&id) {
                    return Task::none();
                }
                if f.library.artists.is_empty() && self.screen == crate::Screen::Following {
                    f.tab = Tab::Artists;
                }
                f.library.artists.insert(
                    id.clone(),
                    Artist {
                        name,
                        since: Local::now().date_naive(),
                        initialized: false,
                    },
                );
                f.pending.push_front(id);
                f.next = None;
                f.save();
            }
            Action::Unfollow(id) => {
                f.library.remove(&id);
                f.failed.remove(&id);
                f.pending.retain(|pending| pending != &id);
                if f.current.as_ref() == Some(&id) {
                    f.current = None;
                    f.request_id += 1;
                }
                f.save();
            }
            Action::Query(value) => {
                f.query = value;
                f.matches = None;
                f.search_id += 1;
                f.searching = false;
                f.error.clear();
            }
            Action::Search => {
                let query = f.query.trim().to_string();
                if query.is_empty() || f.searching {
                    return Task::none();
                }
                let Some(apple) = self.services.apple.read().clone() else {
                    f.error = "Connect Apple Music to search for artists.".into();
                    return Task::none();
                };
                f.searching = true;
                f.search_id += 1;
                let key = f.search_id;
                f.error.clear();
                return Task::perform(
                    async move {
                        let sections = tokio::time::timeout(
                            Duration::from_secs(20),
                            apple.search_page(&query),
                        )
                        .await
                        .ok()?
                        .ok()?;
                        let mut seen = BTreeSet::new();
                        Some(
                            sections
                                .into_iter()
                                .flat_map(|s| s.items)
                                .filter(|i| {
                                    i.kind == Kind::Artist
                                        && valid_id(&i.id)
                                        && seen.insert(i.id.clone())
                                })
                                .collect(),
                        )
                    },
                    move |items| Message::Following(Action::Found(key, items)),
                );
            }
            Action::Found(key, items) if key == f.search_id => {
                f.searching = false;
                if items.is_none() {
                    f.error = "Couldn’t search Apple Music. Try again.".into();
                }
                f.matches = items;
            }
            Action::Found(..) => {}
            Action::Checked(key, items) => f.checked(key, items),
            Action::Tab(tab) => f.tab = tab,
            Action::Refresh if !f.busy() => f.schedule(),
            Action::Refresh => {}
            Action::Open(id) => {
                let Some(item) = f.library.notices.get_mut(&id) else {
                    return Task::none();
                };
                if item.unread {
                    item.unread = false;
                    f.save();
                }
                return Task::done(Message::OpenAlbum(id));
            }
            Action::MarkAll => {
                for n in f.library.notices.values_mut() {
                    n.unread = false;
                }
                f.save();
            }
        }
        Task::none()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn date(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 9, day).unwrap()
    }

    fn release(id: &str, title: &str, day: u32) -> ArtistRelease {
        ArtistRelease {
            id: id.into(),
            title: title.into(),
            artist: "Studio Aurora".into(),
            date: date(day),
            artwork: None,
        }
    }

    fn artist() -> Artist {
        Artist {
            name: "Studio Aurora".into(),
            since: date(10),
            initialized: false,
        }
    }

    pub(crate) fn sample(dir: &Path) -> Following {
        let mut f = Following::load(dir);
        f.library.artists.insert("12".into(), artist());
        f.library
            .merge("12", vec![release("31", "Quiet Hours", 7)], date(10));
        f.library.merge(
            "12",
            vec![release("32", "Northern Lines – EP", 12)],
            date(12),
        );
        f.index();
        f
    }

    #[test]
    fn baseline_suppresses_back_catalog_and_defers_preorders() {
        let mut l = Library::default();
        l.artists.insert("12".into(), artist());
        let records = vec![
            release("1", "Old", 5),
            release("2", "Most recent", 7),
            release("3", "Out today", 10),
            release("4", "Soon", 11),
        ];
        assert!(l.merge("12", records.clone(), date(10)));
        assert_eq!(l.notices.len(), 2);
        assert!(!l.notices["2"].unread && !l.notices["3"].unread);
        assert!(!l.merge("12", records.clone(), date(10)));
        assert!(l.merge("12", vec![release("5", "Later today", 10)], date(10)));
        assert!(l.notices["5"].unread);
        assert!(l.merge("12", records.clone(), date(11)));
        assert!(l.notices["4"].unread);
        assert!(!l.merge("12", records, date(11)));
    }

    #[test]
    fn the_roster_starts_with_the_artists_who_released_last() {
        let dir = tempfile::tempdir().unwrap();
        let mut f = sample(dir.path());
        for (id, name) in [("13", "Zebra"), ("14", "alder"), ("15", "Birch")] {
            let artist = Artist {
                name: name.into(),
                ..artist()
            };
            f.library.artists.insert(id.into(), artist);
        }
        // Zebra released after Studio Aurora; the two others have nothing yet.
        f.library
            .merge("13", vec![release("40", "Stripes", 14)], date(14));
        f.index();
        let roster = f.roster();
        let names: Vec<_> = roster.iter().map(|entry| entry.1.name.as_str()).collect();
        assert_eq!(names, ["Zebra", "Studio Aurora", "alder", "Birch"]);
        let last: Vec<_> = roster
            .iter()
            .map(|entry| entry.2.map(|n| n.release.title.as_str()))
            .collect();
        assert_eq!(
            last,
            [Some("Stripes"), Some("Northern Lines – EP"), None, None]
        );
    }

    #[test]
    fn collaborations_survive_until_the_last_artist_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let mut f = sample(dir.path());
        let l = &mut f.library;
        l.artists.insert("13".into(), artist());
        let song = release("32", "Northern Lines – EP", 12);
        assert!(l.merge("13", vec![song.clone()], date(14)));
        assert_eq!(l.notices.len(), 2);
        l.remove("12");
        assert_eq!(l.notices.len(), 1);
        assert!(l.notices["32"].unread);
        l.remove("13");
        assert!(!l.merge("13", vec![song], date(15)));
        assert!(l.notices.is_empty());
    }

    #[test]
    fn errors_and_stale_responses_preserve_the_inbox() {
        let dir = tempfile::tempdir().unwrap();
        let mut f = sample(dir.path());
        f.current = Some("12".into());
        f.request_id = 4;
        f.checked(3, Some(vec![]));
        assert!(f.busy());
        f.checked(4, None);
        assert!(!f.busy());
        assert!(f.failed.contains("12"));
        assert_eq!(f.unread, 1);
        assert!(f.next.unwrap() > Instant::now() + Duration::from_secs(3500));
        f.current = Some("12".into());
        f.checked(4, Some(vec![]));
        assert!(f.failed.is_empty());
        assert_eq!(f.unread, 1);
    }

    #[tokio::test]
    async fn follows_and_read_state_persist_and_bad_files_are_preserved() {
        let services = crate::glass::preview_tests::services().await;
        let (mut app, _) = App::new(services.clone());
        let dir = tempfile::tempdir().unwrap();
        app.following = sample(dir.path());
        let _ = app.update_following(Action::Follow("14".into(), "Studio Aurora".into()));
        let _ = app.update_following(Action::Follow("../bad".into(), "Bad".into()));
        let restored = Following::load(dir.path());
        assert_eq!(restored.library.artists.len(), 2);
        assert_eq!(restored.order, ["32", "31"]);
        assert_eq!(restored.unread, 1);
        assert_eq!(restored.label(), "Following   ·   1");
        app.following.tab = Tab::Artists;
        let _ = app.update(Message::Navigate(crate::Screen::Following));
        assert_eq!(app.following.tab, Tab::New);
        let _ = app.update_following(Action::Open("32".into()));
        let mut restored = Following::load(dir.path());
        assert_eq!(restored.unread, 0);
        restored
            .library
            .merge("12", vec![release("32", "Revised title", 12)], date(13));
        assert!(!restored.library.notices["32"].unread);
        std::fs::write(&restored.path, b"invalid").unwrap();
        app.following = Following::load(dir.path());
        assert!(app.following.damaged);
        let _ = app.update_following(Action::Follow("15".into(), "Another".into()));
        assert_eq!(std::fs::read(&restored.path).unwrap(), b"invalid");
        services.engine.shutdown();
    }
}
