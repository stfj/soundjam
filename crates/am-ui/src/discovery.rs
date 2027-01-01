//! Music Blogs: a local index of releases mentioned by music publications.
pub(crate) mod catalog;
pub(crate) mod feeds;
mod front;
mod sync;
pub use front::Front;

use crate::{App, Message, Task};
use catalog::{Album, Credit, Notes, Song};
use chrono::{Local, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Source {
    pub name: String,
    pub url: String,
    pub last: i64,
    #[serde(default)]
    pub changed: i64,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Mention {
    pub source: String,
    pub link: String,
    pub headline: String,
    pub published: i64,
    pub excerpt: String,
    #[serde(default)]
    pub links: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Record {
    pub key: u64,
    pub artist: String,
    pub title: String,
    pub apple_id: Option<String>,
    pub album: Option<Album>,
    pub date: String,
    pub mentions: Vec<Mention>,
    pub starred: bool,
    #[serde(default)]
    pub star_changed: i64,
    pub played: i64,
    #[serde(default)]
    pub checked: i64,
}
fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

impl Record {
    fn new(artist: String, title: String, apple_id: Option<String>, mention: Mention) -> Self {
        Self {
            artist,
            title,
            apple_id,
            mentions: vec![mention],
            ..Default::default()
        }
    }
    fn same(&self, other: &Self) -> bool {
        if let (Some(id), Some(second)) = (&self.apple_id, &other.apple_id) {
            return id == second;
        }
        !self.artist.is_empty()
            && norm(&self.artist) == norm(&other.artist)
            && catalog::short_title(&self.title) == catalog::short_title(&other.title)
    }
    fn absorb(&mut self, other: Self) {
        if other.star_changed > self.star_changed {
            self.star_changed = other.star_changed;
            self.starred = other.starred;
        } else if other.star_changed == self.star_changed {
            self.starred |= other.starred;
        }
        self.played = self.played.max(other.played);
        if self.apple_id.is_none() {
            self.apple_id = other.apple_id;
        }
        if self.album.is_none() {
            if let Some(album) = other.album {
                self.apply(album);
            }
        }
        for m in other.mentions {
            if let Some(old) = self
                .mentions
                .iter_mut()
                .find(|o| o.link == m.link && o.source == m.source)
            {
                *old = m;
            } else {
                self.mentions.push(m);
            }
        }
        self.mentions
            .sort_by_key(|m| std::cmp::Reverse(m.published));
        self.mentions.truncate(48);
    }
    fn apply(&mut self, a: Album) {
        self.title.clone_from(&a.title);
        self.artist.clone_from(&a.artist);
        self.date.clone_from(&a.date);
        self.apple_id = Some(a.id.clone());
        self.album = Some(a);
    }
    pub fn label(&self) -> String {
        format!("{} {}", self.artist, self.title).trim().to_string()
    }
    pub fn published(&self) -> i64 {
        self.mentions.first().map_or(0, |m| m.published)
    }
    fn era(&self, today: NaiveDate, years: u32) -> Filter {
        let Ok(date) = NaiveDate::parse_from_str(&self.date, "%Y-%m-%d") else {
            return Filter::New;
        };
        if date > today {
            Filter::Upcoming
        } else if date
            <= today
                .checked_sub_months(chrono::Months::new(12 * years.clamp(1, 20)))
                .unwrap_or(today)
        {
            Filter::Historic
        } else {
            Filter::New
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    New,
    Upcoming,
    Historic,
    Starred,
    History,
}
impl Filter {
    pub const ALL: [Self; 6] = [
        Self::All,
        Self::New,
        Self::Upcoming,
        Self::Historic,
        Self::Starred,
        Self::History,
    ];
    pub fn title(self) -> &'static str {
        match self {
            Self::All => "All releases",
            Self::New => "New",
            Self::Upcoming => "Upcoming",
            Self::Historic => "Historic",
            Self::Starred => "Starred",
            Self::History => "History",
        }
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Page {
    #[default]
    Feed,
    Sources,
    Settings,
    Detail(u64),
    Person(String),
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    pub sources: Vec<Source>,
    pub records: Vec<Record>,
    pub years: u32,
    pub service: String,
    pub auto: bool,
    pub crate_view: bool,
    sequence: u64,
    pub sync: sync::Preferences,
}
impl Default for Library {
    fn default() -> Self {
        Self {
            sources: vec![],
            records: vec![],
            years: 2,
            service: "Soundjam".into(),
            auto: true,
            crate_view: false,
            sequence: 0,
            sync: Default::default(),
        }
    }
}
impl Library {
    fn merge(&mut self, mut record: Record) -> u64 {
        if let Some(old) = self.records.iter_mut().find(|r| r.same(&record)) {
            old.absorb(record);
            return old.key;
        }
        self.sequence += 1;
        record.key = self.sequence;
        self.records.push(record);
        self.sequence
    }
    fn remove(&mut self, source: &str) {
        self.sources.retain(|s| s.url != source);
        for r in &mut self.records {
            r.mentions.retain(|m| m.source != source);
        }
        self.records.retain(|r| {
            !r.mentions.is_empty() || r.starred || r.played != 0 || r.star_changed != 0
        });
    }
}

#[derive(Default)]
pub struct Discovery {
    pub library: Library,
    pub page: Page,
    pub filter: Filter,
    pub query: String,
    pub address: String,
    pub name: String,
    pub source: Option<String>,
    pub status: String,
    pub errors: BTreeMap<String, String>,
    pub loading: BTreeSet<String>,
    pub editing: Option<String>,
    pub pending_remove: Option<String>,
    pub tracks: Option<Result<Vec<Song>, String>>,
    pub notes: Option<Result<Notes, String>>,
    pub person: Option<Result<Vec<Record>, String>>,
    pub from: Option<u64>,
    pub busy: bool,
    pub matched: Option<u64>,
    pub queue: VecDeque<u64>,
    pub limit: usize,
    pub syncing: bool,
    next_sync: i64,
    pub sync_status: String,
    last_played: Option<String>,
    path: PathBuf,
    disabled: bool,
    last_tick: i64,
    detail_seq: u64,
    play_seq: u64,
}
impl Discovery {
    pub fn load(dir: &Path) -> Self {
        let mut d = Self {
            path: dir.join("soundjam-discovery.json"),
            limit: 40,
            ..Default::default()
        };
        match std::fs::read(&d.path) {
            Ok(bytes) => match serde_json::from_slice::<Library>(&bytes) {
                Ok(mut library) => {
                    library.sequence = library
                        .sequence
                        .max(library.records.iter().map(|r| r.key).max().unwrap_or(0));
                    library.years = library.years.clamp(1, 20);
                    if !catalog::SERVICES.contains(&library.service.as_str()) {
                        library.service = "Soundjam".into();
                    }
                    if library.auto {
                        d.queue.extend(
                            library
                                .records
                                .iter()
                                .filter(|r| {
                                    r.album.is_none()
                                        && r.checked == 0
                                        && (!r.mentions.is_empty() || r.starred || r.played > 0)
                                })
                                .map(|r| r.key),
                        );
                    }
                    d.library = library;
                }
                Err(_) => d.disabled = true,
            },
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => d.disabled = true,
            _ => {}
        }
        if d.disabled {
            d.status =
                "Couldn’t read your Music Blogs library. The original file has been preserved."
                    .into();
        }
        d
    }
    fn save(&mut self) {
        if self.disabled {
            return;
        }
        self.next_sync = self.next_sync.min(Utc::now().timestamp() + 4);
        let write = || -> std::io::Result<()> {
            let dir = self.path.parent().unwrap_or(Path::new("."));
            std::fs::create_dir_all(dir)?;
            let mut file = tempfile::NamedTempFile::new_in(dir)?;
            serde_json::to_writer(file.as_file_mut(), &self.library)?;
            file.persist(&self.path)?;
            Ok(())
        };
        if let Err(e) = write() {
            self.status = format!("Could not save Music Blogs. {e}");
        }
    }
    pub fn get(&self, key: u64) -> Option<&Record> {
        self.library.records.iter().find(|r| r.key == key)
    }
    pub fn source_name<'a>(&'a self, url: &'a str) -> &'a str {
        self.library
            .sources
            .iter()
            .find(|s| s.url == url)
            .map_or(url, |s| &s.name)
    }
    pub fn list(&self) -> Vec<&Record> {
        self.listed(self.filter)
    }
    /// The releases of `filter`, within the source and the words searched for.
    fn listed(&self, filter: Filter) -> Vec<&Record> {
        let query = self.query.trim().to_lowercase();
        let today = Local::now().date_naive();
        let mut records: Vec<_> = self
            .library
            .records
            .iter()
            .filter(|r| {
                if r.mentions.is_empty() && !r.starred && r.played == 0 {
                    return false;
                }
                let included = match filter {
                    Filter::All => true,
                    Filter::Starred => r.starred,
                    Filter::History => r.played > 0,
                    f => r.era(today, self.library.years) == f,
                };
                included
                    && self
                        .source
                        .as_ref()
                        .is_none_or(|s| r.mentions.iter().any(|m| &m.source == s))
                    && (query.is_empty()
                        || r.label().to_lowercase().contains(&query)
                        || r.album
                            .as_ref()
                            .is_some_and(|a| a.genre.to_lowercase().contains(&query))
                        || r.mentions.iter().any(|m| {
                            m.headline.to_lowercase().contains(&query)
                                || self.source_name(&m.source).to_lowercase().contains(&query)
                        }))
            })
            .collect();
        records.sort_by(|a, b| match filter {
            Filter::History => b.played.cmp(&a.played),
            Filter::Upcoming => a.date.cmp(&b.date),
            _ => b.published().cmp(&a.published()),
        });
        records
    }
    pub fn playing(&mut self, track: &am_core::Track) {
        if self.library.records.is_empty() || self.last_played.as_deref() == Some(track.id.as_str())
        {
            return;
        }
        let Some(album) = &track.album_id else { return };
        self.last_played = Some(track.id.0.clone());
        let now = Utc::now().timestamp();
        if let Some(r) = self
            .library
            .records
            .iter_mut()
            .find(|r| r.apple_id.as_deref() == Some(album.as_str()))
        {
            if now - r.played > 30 {
                r.played = now;
                self.save();
            }
        }
    }
    pub fn due(&mut self) -> bool {
        if !self.library.auto || self.disabled || self.library.sources.is_empty() {
            return false;
        }
        let now = Utc::now().timestamp();
        if now - self.last_tick < 1800 {
            return false;
        }
        self.last_tick = now;
        self.library.sources.iter().any(|s| now - s.last > 3600)
    }
}

#[derive(Clone, Debug)]
pub enum Action {
    Page(Page),
    Filter(Filter),
    Source(Option<String>),
    Query(String),
    More,
    Crate,
    Auto,
    Years(u32),
    Service(String),
    Address(String),
    Name(String),
    Subscribe(String, String),
    Edit(String),
    SaveName,
    Remove(Option<String>),
    ConfirmRemove,
    Refresh(Option<String>),
    Fetched(String, bool, Result<(Source, Vec<Record>), String>),
    Matched(u64, Result<Album, String>),
    Star(u64),
    Open(u64),
    Shuffle,
    Search(String),
    AddRelated(usize),
    ShowPerson(Credit),
    Related(u64, Result<Vec<Record>, String>),
    Tracks(u64, Result<Vec<Song>, String>),
    Notes(u64, Result<Notes, String>),
    Track(u64, usize),
    Listen(u64, usize, bool),
    Playable(u64, Result<(Vec<am_core::Track>, usize), String>, bool),
    External(u64, String),
    Retry(u64),
    ClearHistory,
    ChooseFolder,
    Folder(Option<PathBuf>),
    StopSync,
    SyncNow,
    Synced(PathBuf, Result<Vec<sync::Snapshot>, String>),
}
fn msg(a: Action) -> Message {
    Message::Discovery(Box::new(a))
}
fn fetch(s: Source, adding: bool) -> Task<Message> {
    let key = s.url.clone();
    Task::perform(feeds::fetch(s), move |result| {
        msg(Action::Fetched(key, adding, result))
    })
}

impl App {
    pub(crate) fn match_next(&mut self) -> Task<Message> {
        let d = &mut self.discovery;
        if d.matched.is_some() {
            return Task::none();
        }
        while let Some(key) = d.queue.pop_front() {
            let Some(record) = d.get(key).filter(|r| r.album.is_none()).cloned() else {
                continue;
            };
            d.matched = Some(key);
            let country = self.services.storefront.lock().0.clone();
            return Task::perform(
                async move { catalog::resolve(&record, &country).await },
                move |res| msg(Action::Matched(key, res)),
            );
        }
        Task::none()
    }
    fn release_details(&mut self, key: u64) -> Task<Message> {
        let d = &mut self.discovery;
        let Some(r) = d.get(key).cloned() else {
            return Task::none();
        };
        d.page = Page::Detail(key);
        d.notes = None;
        d.tracks = None;
        d.detail_seq += 1;
        let seq = d.detail_seq;
        let mut tasks = vec![];
        if let Some(id) = r.apple_id.clone() {
            let store = self.services.storefront.lock().0.clone();
            tasks.push(Task::perform(
                async move { catalog::tracklist(&id, &store).await },
                move |v| msg(Action::Tracks(seq, v)),
            ));
        } else if d.matched != Some(key) {
            d.queue.retain(|k| *k != key);
            d.queue.push_front(key);
            tasks.push(self.match_next());
        }
        if !r.artist.is_empty() && r.apple_id.is_some() {
            tasks.push(Task::perform(
                async move { catalog::credits(&r).await },
                move |v| msg(Action::Notes(seq, v)),
            ));
        }
        Task::batch(tasks)
    }
    pub(crate) fn discovery_update(&mut self, action: Action) -> Task<Message> {
        use Action::*;
        let d = &mut self.discovery;
        let now = Utc::now().timestamp();
        match action {
            Page(page) => {
                d.page = page;
                d.pending_remove = None;
                d.editing = None;
                d.name.clear();
                if !d.disabled {
                    d.status.clear();
                }
            }
            Filter(f) => {
                d.filter = f;
                d.limit = 40;
                d.page = self::Page::Feed;
            }
            Source(s) => {
                d.source = s;
                d.filter = self::Filter::All;
                d.query.clear();
                d.limit = 40;
                d.page = self::Page::Feed;
            }
            Query(q) => {
                d.query = q;
                d.limit = 40;
            }
            More => d.limit += 40,
            Crate => {
                d.library.crate_view = !d.library.crate_view;
                d.save();
            }
            Auto => {
                d.library.auto = !d.library.auto;
                d.save();
            }
            Years(y) => {
                d.library.years = y.clamp(1, 20);
                d.save();
            }
            Service(s) => {
                if catalog::SERVICES.contains(&s.as_str()) {
                    d.library.service = s;
                    d.save();
                }
            }
            Address(a) => d.address = a,
            Name(n) => d.name = n.chars().take(80).collect(),
            Edit(url) => {
                d.name = d.source_name(&url).to_string();
                d.editing = Some(url);
            }
            SaveName => {
                if let Some(url) = d.editing.take() {
                    if let Some(s) = d.library.sources.iter_mut().find(|s| s.url == url) {
                        if !d.name.trim().is_empty() {
                            s.name = d.name.trim().to_owned();
                            s.changed = Utc::now().timestamp_millis();
                        }
                    }
                    d.name.clear();
                    d.save();
                }
            }
            Subscribe(raw, name) => {
                let url = match feeds::url(&raw) {
                    Ok(v) => v.to_string(),
                    Err(e) => {
                        d.status = e;
                        return Task::none();
                    }
                };
                if d.library.sources.iter().any(|s| s.url == url) {
                    d.status = "Already subscribed.".into();
                    return Task::none();
                }
                if !d.loading.insert(url.clone()) {
                    return Task::none();
                }
                if d.editing.is_some() {
                    d.editing = None;
                    d.name.clear();
                }
                d.status = "Looking for a feed…".into();
                return fetch(
                    self::Source {
                        url,
                        name: name.trim().chars().take(80).collect(),
                        last: 0,
                        changed: Utc::now().timestamp_millis(),
                    },
                    true,
                );
            }
            Remove(url) => d.pending_remove = url,
            ConfirmRemove => {
                if let Some(url) = d.pending_remove.take() {
                    if d.library.sync.folder.is_some() {
                        d.library
                            .sync
                            .removed
                            .insert(url.clone(), Utc::now().timestamp_millis());
                    }
                    d.library.remove(&url);
                    d.loading.remove(&url);
                    d.errors.remove(&url);
                    if d.editing.as_ref() == Some(&url) {
                        d.editing = None;
                        d.name.clear();
                    }
                    if d.source.as_ref() == Some(&url) {
                        d.source = None;
                    }
                    d.status = "Source removed. Starred and played releases are saved.".into();
                    d.save();
                }
            }
            Refresh(one) => {
                let mut tasks = vec![];
                for s in &d.library.sources {
                    if one.as_ref().is_none_or(|u| u == &s.url) && d.loading.insert(s.url.clone()) {
                        tasks.push(fetch(s.clone(), false));
                    }
                }
                d.last_tick = now;
                d.status.clear();
                return Task::batch(tasks);
            }
            Fetched(key, adding, result) => {
                if !d.loading.remove(&key) {
                    return Task::none();
                }
                let (mut s, mut records) = match result {
                    Ok(v) => v,
                    Err(e) => {
                        if !adding {
                            d.errors.insert(key, e.clone());
                        }
                        d.status = e;
                        return Task::none();
                    }
                };
                d.errors.remove(&key);
                if adding {
                    if d.library.sources.iter().any(|other| other.url == s.url) {
                        d.status = "You already follow that feed.".into();
                        return Task::none();
                    }
                    d.library.sources.push(s.clone());
                    d.address.clear();
                    d.name.clear();
                } else if let Some(existing) = d.library.sources.iter_mut().find(|o| o.url == key) {
                    existing.last = now;
                    s = existing.clone();
                } else {
                    return Task::none();
                }
                let n = records.len();
                for r in &mut records {
                    for m in &mut r.mentions {
                        m.source.clone_from(&s.url);
                    }
                }
                for r in records {
                    let id = d.library.merge(r);
                    if d.get(id)
                        .is_some_and(|r| r.album.is_none() && now - r.checked > 24 * 3600)
                        && d.matched != Some(id)
                        && !d.queue.contains(&id)
                    {
                        d.queue.push_back(id);
                    }
                }
                d.status = if n == 0 {
                    format!(
                        "{} refreshed. No clear release names in the latest posts.",
                        s.name
                    )
                } else {
                    format!("{} · {} release mentions", s.name, n)
                };
                d.save();
                return self.match_next();
            }
            Matched(key, res) => {
                d.matched = None;
                let open = d.page == self::Page::Detail(key);
                if let Some(at) = d.library.records.iter().position(|r| r.key == key) {
                    let mut id = key;
                    let r = &mut d.library.records[at];
                    r.checked = now;
                    match res {
                        Ok(a) => {
                            r.apply(a);
                            let updated = r.clone();
                            if let Some(other) = d
                                .library
                                .records
                                .iter_mut()
                                .find(|o| o.key != key && o.same(&updated))
                            {
                                other.absorb(updated);
                                id = other.key;
                                d.library.records.remove(at);
                            }
                            d.save();
                            if open {
                                return Task::batch([self.release_details(id), self.match_next()]);
                            }
                        }
                        Err(e) => {
                            if open && d.get(key).is_some_and(|r| r.apple_id.is_none()) {
                                d.tracks = Some(Err(e));
                            }
                            d.save();
                        }
                    }
                }
                return self.match_next();
            }
            Retry(key) => {
                return self.release_details(key);
            }
            Star(key) => {
                if let Some(r) = d.library.records.iter_mut().find(|r| r.key == key) {
                    r.starred = !r.starred;
                    r.star_changed = Utc::now().timestamp_millis();
                    d.save();
                }
            }
            Open(key) => {
                d.status.clear();
                return self.release_details(key);
            }
            Shuffle => {
                let keys: Vec<_> = d
                    .list()
                    .iter()
                    .filter(|r| {
                        r.era(Local::now().date_naive(), d.library.years) != self::Filter::Upcoming
                    })
                    .map(|r| r.key)
                    .collect();
                if !keys.is_empty() {
                    return self.discovery_update(Listen(
                        keys[rand::random::<u32>() as usize % keys.len()],
                        0,
                        false,
                    ));
                }
                d.status = "No released albums match this view yet.".into();
            }
            Search(term) => {
                self.search = term;
                return Task::batch([
                    self.navigate(crate::Screen::Search),
                    Task::done(Message::SearchSubmitted),
                ]);
            }
            ShowPerson(person) => {
                d.detail_seq += 1;
                let seq = d.detail_seq;
                if let self::Page::Detail(k) = d.page {
                    d.from = Some(k);
                }
                d.page = self::Page::Person(person.name.clone());
                d.person = None;
                let country = self.services.storefront.lock().0.clone();
                return Task::perform(
                    async move { catalog::other_releases(&person, &country).await },
                    move |v| msg(Related(seq, v)),
                );
            }
            Related(seq, v) => {
                if seq == d.detail_seq {
                    d.person = Some(v);
                }
            }
            AddRelated(index) => {
                if let Some(record) = d
                    .person
                    .as_ref()
                    .and_then(|r| r.as_ref().ok())
                    .and_then(|list| list.get(index))
                    .cloned()
                {
                    let key = d.library.merge(record);
                    d.save();
                    return self.release_details(key);
                }
            }
            Tracks(seq, v) => {
                if seq == d.detail_seq {
                    d.tracks = Some(v);
                }
            }
            Notes(seq, v) => {
                if seq == d.detail_seq {
                    d.notes = Some(v);
                }
            }
            Track(key, start) | Listen(key, start, false) | Listen(key, start, true) => {
                let queue = matches!(action, Listen(_, _, true));
                let Some(r) = d.get(key).cloned() else {
                    return Task::none();
                };
                if matches!(action, Listen(_, _, false)) && d.library.service != "Soundjam" {
                    let service = d.library.service.clone();
                    return self.discovery_update(External(key, service));
                }
                if self.services.apple.read().is_none() {
                    d.status =
                        "Connect Apple Music for playback or choose another service in Settings."
                            .into();
                    return Task::none();
                }
                let song = if matches!(action, Track(..)) {
                    d.tracks
                        .as_ref()
                        .and_then(|tracks| tracks.as_ref().ok())
                        .and_then(|list| list.get(start))
                        .cloned()
                } else {
                    None
                };
                d.play_seq += 1;
                let seq = d.play_seq;
                d.busy = true;
                d.status = "Opening release…".into();
                let catalog = self.services.catalog.clone_refs();
                let country = self.services.storefront.lock().0.clone();
                return Task::perform(
                    async move {
                        let id = match r.apple_id.clone() {
                            Some(id) => id,
                            None => catalog::resolve(&r, &country).await?.id,
                        };
                        let (_, mut tracks) = catalog.apple_album(&id).await.map_err(|_| {
                            "Couldn’t load the album in your storefront.".to_string()
                        })?;
                        // Nested song resources frequently omit their parent album.
                        for track in &mut tracks {
                            track
                                .album_id
                                .get_or_insert_with(|| am_core::Id::new(id.clone()));
                        }
                        if tracks.is_empty() {
                            return Err("No playable tracks are available yet.".into());
                        }
                        let at = if let Some(song) = song {
                            tracks
                                .iter()
                                .position(|t| t.id.as_str() == song.id)
                                .or_else(|| {
                                    tracks.iter().position(|t| {
                                        norm(&t.title) == norm(&song.name)
                                            && t.disc_number.unwrap_or(1) as u64 == song.disc
                                    })
                                })
                                .ok_or_else(|| {
                                    "That track is unavailable in this storefront.".to_string()
                                })?
                        } else {
                            start
                        };
                        Ok((tracks, at))
                    },
                    move |result| msg(Playable(seq, result, queue)),
                );
            }
            Playable(seq, result, queue) => {
                if seq != d.play_seq {
                    return Task::none();
                }
                d.busy = false;
                d.status.clear();
                match result {
                    Ok((tracks, _)) if queue => return self.update(Message::QueueAdd(tracks)),
                    Ok((tracks, start)) if start < tracks.len() => {
                        return self.update(Message::PlayTracks { tracks, start })
                    }
                    Ok(_) => d.status = "That track is unavailable in this storefront.".into(),
                    Err(e) => d.status = e,
                }
            }
            External(key, service) => {
                if let Some(r) = d.get(key) {
                    let notes = (d.page == self::Page::Detail(key))
                        .then(|| d.notes.as_ref().and_then(|r| r.as_ref().ok()))
                        .flatten();
                    let target = catalog::service_link(&service, r, notes);
                    if let Err(e) = am_platform::open_url(&target) {
                        d.status = e.to_string();
                    }
                }
            }
            ChooseFolder => {
                return Task::perform(
                    crate::local_editor::pick_folder(
                        "Choose a private sync folder for Music Blogs",
                    ),
                    |path| msg(Folder(path)),
                );
            }
            Folder(Some(path)) => {
                d.library.sync.folder = Some(path);
                d.next_sync = 0;
                d.sync_status.clear();
                d.save();
                return d.start_sync(true).unwrap_or_else(Task::none);
            }
            Folder(None) => {}
            StopSync => {
                d.library.sync.folder = None;
                d.sync_status.clear();
                d.save();
            }
            SyncNow => return d.start_sync(true).unwrap_or_else(Task::none),
            Synced(folder, result) => d.finish_sync(folder, result),
            ClearHistory => {
                d.library.sync.cleared = now;
                for r in &mut d.library.records {
                    r.played = 0;
                }
                d.save();
            }
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(source: &str, published: i64) -> Record {
        Record::new(
            "A & B".into(),
            "Orange".into(),
            None,
            Mention {
                source: source.into(),
                link: format!("{source}/post"),
                published,
                ..Default::default()
            },
        )
    }

    #[test]
    fn combines_mentions_and_preserves_state_when_unsubscribing() {
        let dir = tempfile::tempdir().unwrap();
        let mut d = Discovery::load(dir.path());
        let key = d.library.merge(entry("first", 7));
        d.library.merge(entry("second", 42));
        let mut copy = entry("second", 60);
        copy.apply(Album {
            title: "Orange - EP".into(),
            artist: "A & B".into(),
            id: "123".into(),
            ..Default::default()
        });
        assert_eq!(d.library.merge(copy), key);
        assert_eq!(d.library.records.len(), 1);
        assert_eq!(d.get(key).unwrap().mentions.len(), 2);
        assert_eq!(d.get(key).unwrap().published(), 60);
        d.library.records[0].starred = true;
        d.library.remove("second");
        assert_eq!(d.get(key).unwrap().published(), 7);
        d.library.remove("first");
        d.save();
        let d = Discovery::load(dir.path());
        let saved = d.get(key).unwrap();
        assert_eq!(saved.apple_id.as_deref(), Some("123"));
        assert!(saved.starred && saved.mentions.is_empty());
    }

    #[test]
    fn date_boundaries_and_history_are_independent() {
        let today = NaiveDate::from_ymd_opt(2026, 3, 1).unwrap();
        let mut d = Discovery::default();
        for (date, expected) in [
            ("2026-03-02", Filter::Upcoming),
            ("2026-03-01", Filter::New),
            ("2024-03-01", Filter::Historic),
            ("2024-03-02", Filter::New),
        ] {
            let mut r = entry(date, 1);
            r.date = date.into();
            r.title = date.into();
            assert_eq!(r.era(today, 2), expected);
            d.library.merge(r);
        }
        d.library.records[0].played = 15;
        d.library.records[2].played = 16;
        d.filter = Filter::History;
        assert_eq!(d.list()[0].played, 16);
        d.source = Some("2026-03-02".into());
        assert_eq!(d.list().len(), 1);
        d.query = "absent".into();
        assert!(d.list().is_empty());
    }

    #[test]
    fn corrupt_library_is_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("soundjam-discovery.json");
        std::fs::write(&path, "broken").unwrap();
        let mut d = Discovery::load(dir.path());
        assert!(d.disabled);
        d.save();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "broken");
    }
}
