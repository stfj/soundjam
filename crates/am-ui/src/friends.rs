//! Friends is a private listening inbox. Only the group identity and read
//! markers live on disk. Each writer owns their posts in the same AT space.
mod art;
mod avatars;
mod bridge;
mod follows;
mod hearts;
pub use follows::FollowPage;
mod playback;
mod share;
use crate::{App, Message, Screen, Task};
use am_core::Track;
use bridge::{Bridge, Response};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::json;
pub(crate) use share::album_link;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

pub const MAX_SONGS: usize = 300;
const MAX_BYTES: usize = 90000;
// A did:web hostname, slash and hexadecimal post key.
const MAX_ENTRY_ID: usize = "did:web:".len() + 253 + 1 + 32;
pub const MAX_NOTE: usize = 2000;

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct Author {
    pub did: String,
    pub handle: Option<String>,
}
impl Author {
    pub fn label(&self) -> String {
        self.handle
            .as_ref()
            .map(|s| format!("@{s}"))
            .unwrap_or_else(|| self.did.clone())
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Kind {
    Song,
    Album,
    Playlist,
}
impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Song => "Song",
            Self::Album => "Album",
            Self::Playlist => "Playlist",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Song {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub catalog: Option<String>,
}
fn numeric(id: &str) -> bool {
    !id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit())
}
fn text(s: &str, max: usize) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max)
        .collect()
}
impl Song {
    pub fn matches(&self, track: &Track) -> bool {
        playback::same(track, self)
    }
}
impl From<&Track> for Song {
    fn from(t: &Track) -> Self {
        Self {
            title: text(&t.title, 220),
            artist: text(&t.artist, 220),
            album: text(&t.album, 220),
            catalog: numeric(t.id.as_str()).then(|| t.id.0.clone()),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Music {
    pub kind: Kind,
    pub title: String,
    pub by: String,
    pub catalog: Option<String>,
    pub songs: Vec<Song>,
}
impl Music {
    pub fn song(track: &Track) -> Self {
        Self::from_song(Song::from(track))
    }
    fn from_song(s: Song) -> Self {
        Self {
            kind: Kind::Song,
            title: s.title.clone(),
            by: s.artist.clone(),
            catalog: s.catalog.clone(),
            songs: vec![s],
        }
    }
    pub fn collection(
        kind: Kind,
        title: &str,
        by: &str,
        catalog: Option<String>,
        tracks: &[Track],
    ) -> Self {
        // A public album/playlist is a reference. Private playlists and local
        // albums need their ordered track list to work on another computer.
        let songs = if catalog.is_some() {
            vec![]
        } else {
            tracks.iter().take(MAX_SONGS + 1).map(Song::from).collect()
        };
        Self {
            kind,
            title: text(title, 240),
            by: text(by, 220),
            catalog,
            songs,
        }
    }
    fn valid(&self) -> bool {
        !self.title.trim().is_empty()
            && self.title.len() <= 1024
            && self.by.len() <= 1024
            && self.catalog.as_deref().is_none_or(|id| match self.kind {
                Kind::Playlist => id.len() < 160 && am_applemusic::link::is_catalog_playlist(id),
                _ => numeric(id),
            })
            && (self.catalog.is_some() || !self.songs.is_empty())
            && (self.kind != Kind::Song || self.songs.len() == 1)
            && self.songs.len() <= MAX_SONGS
            && self.songs.iter().all(|s| {
                s.catalog.as_deref().is_none_or(numeric)
                    && !s.title.trim().is_empty()
                    && s.title.len() <= 1024
                    && s.artist.len() <= 1024
                    && s.album.len() <= 1024
            })
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Writer {
    did: String,
    revision: String,
    problem: Option<String>,
    rows: Option<Vec<Row>>,
}
#[derive(Clone, Debug, Deserialize)]
struct Row {
    key: String,
    payload: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Post {
    pub time: i64,
    pub note: String,
    pub music: Option<Music>,
    pub thread: Option<String>,
    pub parent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heart: Option<bool>,
}
#[derive(Clone, Debug)]
pub struct Entry {
    pub id: String,
    pub did: String,
    pub post: Post,
}
impl Entry {
    fn read(did: &str, row: Row) -> Option<Self> {
        if row.key.len() != 32
            || !row.key.bytes().all(|b| b.is_ascii_hexdigit())
            || row.payload.len() > MAX_BYTES
        {
            return None;
        }
        let post: Post = serde_json::from_str(&row.payload).ok()?;
        let valid = match (&post.music, &post.thread, post.heart) {
            (None, Some(root), Some(_)) => {
                post.note.is_empty()
                    && post.parent.is_none()
                    && !root.is_empty()
                    && root.len() <= MAX_ENTRY_ID
                    && row.key == hearts::key(root)
            }
            (Some(m), None, None) => m.valid() && post.parent.is_none(),
            (None, Some(root), None) => {
                !post.note.trim().is_empty()
                    && root.len() <= MAX_ENTRY_ID
                    && post
                        .parent
                        .as_ref()
                        .is_none_or(|id| id.len() <= MAX_ENTRY_ID)
            }
            _ => false,
        };
        if !valid
            || post.note.chars().count() > MAX_NOTE
            || post.time <= 0
            || post.time > Utc::now().timestamp_millis() + 300000
        {
            return None;
        }
        Some(Self {
            id: format!("{did}/{}", row.key),
            did: did.into(),
            post,
        })
    }
}
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Prefs {
    account: Option<Author>,
    owner: Option<String>,
    seen: BTreeSet<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Filter {
    #[default]
    All,
    New,
    Sent,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub enum Page {
    #[default]
    Inbox,
    Settings,
    Compose,
    Thread(String),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Login,
    Logout,
    Create,
    Join,
    Add,
    Remove,
    Sync,
    Post,
    Heart,
}
impl Op {
    pub fn label(self) -> &'static str {
        match self {
            Self::Login => "Finish signing in through your browser…",
            Self::Logout => "Signing out…",
            Self::Create => "Creating private space…",
            Self::Join => "Checking membership…",
            Self::Add => "Adding friend…",
            Self::Remove => "Removing friend…",
            Self::Sync => "Checking for new music…",
            Self::Post => "Sending…",
            Self::Heart => "Updating heart…",
        }
    }
}
#[derive(Default)]
pub struct Friends {
    path: PathBuf,
    prefs: Prefs,
    bridge: Bridge,
    cancel: Option<oneshot::Sender<()>>,
    next: Option<Instant>,
    pub busy: Option<Op>,
    pub page: Page,
    pub filter: Filter,
    /// Explicit inbox selections scroll to the top. Background sync does not.
    pub inbox_scroll_request: u64,
    pub members: Vec<Author>,
    pub sync_problems: BTreeMap<String, &'static str>,
    pub handle: String,
    follows: follows::Following,
    /// Kept separate from background sync messages while the form is open.
    pub add_result: Option<Result<String, String>>,
    pub status: String,
    pub error: String,
    pub draft: Option<Music>,
    share_id: u64,
    pub preparing: bool,
    pub note: String,
    pub reply: String,
    pub parent: Option<String>,
    pub remove: Option<String>,
    pending: Option<Entry>,
    pending_heart: Option<Entry>,
    hearts: BTreeMap<String, Vec<String>>,
    revisions: BTreeMap<String, String>,
    pub entries: BTreeMap<String, Entry>,
    pub threads: Vec<String>,
    pub comments: BTreeMap<String, Vec<String>>,
    pub unread: BTreeSet<String>,
    pub tracks: Vec<Track>,
    /// The covers asked for, by thread: `None` until one is found.
    covers: BTreeMap<String, Option<am_core::Artwork>>,
    pub matched_songs: BTreeMap<String, Track>,
    avatars: BTreeMap<String, avatars::Avatar>,
    /// Feed order before opening a thread marks it read and moves it in All.
    following_songs: Vec<String>,
    playback: playback::Playback,
    pub matching: bool,
    match_id: u64,
    cancel_match: Option<oneshot::Sender<()>>,
    pub limit: usize,
}

#[derive(Clone, Debug)]
pub enum Action {
    Share(Music),
    Smart(u64),
    Prepare(share::Source),
    Prepared(u64, Result<Music, String>),
    Page(Page),
    Filter(Filter),
    Handle(String),
    FollowPage(String, Result<FollowPage, ()>),
    Note(String),
    Reply(String),
    Heart(String),
    Parent(Option<String>),
    Request(Op),
    Confirm(Option<String>),
    CancelLogin,
    Done(Op, Result<Response, String>),
    More,
    Read,
    Discard,
    Listen(bool),
    Matched(u64, bool, Vec<Track>),
    NextSong(u64, String, Option<Box<Track>>),
    Avatar(String),
    Profile(String, Result<Option<am_core::Artwork>, ()>),
    Save,
    Search(String),
    Open(Kind, String),
    /// A share has come into view: find its cover.
    Cover(String),
    Covered(String, Option<am_core::Artwork>),
    SongDetails(String, Box<Track>),
}
fn msg(action: Action) -> Message {
    Message::Friends(Box::new(action))
}

impl Friends {
    pub fn load(dir: &Path) -> Self {
        let path = dir.join("soundjam-friends.json");
        let prefs = std::fs::read(&path)
            .ok()
            .and_then(|s| serde_json::from_slice(&s).ok())
            .unwrap_or_default();
        Self {
            path,
            prefs,
            limit: 30,
            ..Default::default()
        }
    }
    fn save(&mut self) {
        let save = || -> std::io::Result<()> {
            let dir = self
                .path
                .parent()
                .ok_or_else(|| std::io::Error::other("path"))?;
            std::fs::create_dir_all(dir)?;
            let mut temp = tempfile::NamedTempFile::new_in(dir)?;
            serde_json::to_writer(temp.as_file_mut(), &self.prefs)?;
            temp.persist(&self.path)?;
            Ok(())
        };
        if save().is_err() {
            self.error = "Couldn’t save the group and read markers on this Mac.".into();
        }
    }
    pub fn account(&self) -> Option<&Author> {
        self.prefs.account.as_ref()
    }
    pub fn owner(&self) -> Option<&str> {
        self.prefs.owner.as_deref()
    }
    pub fn me(&self) -> &str {
        self.account().map_or("", |u| u.did.as_str())
    }
    pub fn name(&self, id: &str) -> String {
        self.members
            .iter()
            .chain(self.account())
            .find(|m| m.did == id)
            .map_or_else(|| id.to_string(), Author::label)
    }
    pub fn connected(&self) -> bool {
        self.owner().is_some() && self.account().is_some() && !self.members.is_empty()
    }
    /// All starts with exactly the rows in New, even when another client
    /// delivered an older post. Keep activity order within each group.
    pub fn inbox_threads(&self) -> impl Iterator<Item = &String> {
        self.filtered_threads(self.filter)
    }
    fn filtered_threads(&self, filter: Filter) -> impl Iterator<Item = &String> {
        let unread = self.threads.iter().filter(|id| self.unread.contains(*id));
        let count = if filter == Filter::Sent {
            0
        } else {
            self.unread.len()
        };
        let rest = self.threads.iter().filter(move |id| match filter {
            Filter::All => !self.unread.contains(*id),
            Filter::New => false,
            Filter::Sent => self.entries[*id].did == self.me(),
        });
        unread.take(count).chain(rest)
    }
    fn select_filter(&mut self, filter: Filter) {
        self.filter = filter;
        self.limit = 30;
        self.inbox_scroll_request = self.inbox_scroll_request.wrapping_add(1);
    }
    /// Opening the badge should reveal the unread posts, even if the last
    /// visit ended in Sent or inside a thread. Leave work in progress alone.
    pub(crate) fn open_unread(&mut self) {
        if !self.unread.is_empty()
            && self.busy != Some(Op::Post)
            && self.reply.is_empty()
            && !self.preparing
            && self.pending.is_none()
        {
            self.page(Page::Inbox);
            self.select_filter(Filter::All);
        }
    }
    fn unseen(&self, item: &Entry) -> bool {
        item.did != self.me() && !self.prefs.seen.contains(&item.id)
    }
    fn reindex(&mut self) {
        self.matched_songs.retain(|id, t| {
            self.entries
                .get(id)
                .and_then(|e| e.post.music.as_ref())
                .and_then(|m| m.songs.first())
                .is_some_and(|song| playback::same(t, song))
        });
        self.covers.retain(|id, _| self.entries.contains_key(id));
        self.comments.clear();
        self.hearts.clear();
        self.threads.clear();
        self.unread.clear();
        let mut last = BTreeMap::new();
        for e in self.entries.values() {
            let root = e.post.thread.as_ref().unwrap_or(&e.id);
            if !self
                .entries
                .get(root)
                .is_some_and(|r| r.post.music.is_some())
            {
                continue;
            }
            if let Some(active) = e.post.heart {
                if !active {
                    continue;
                }
                self.hearts
                    .entry(root.clone())
                    .or_default()
                    .push(e.id.clone());
                // Don't move the share out from under the pointer on a local toggle.
                if e.did == self.me() {
                    continue;
                }
            } else if e.post.thread.is_some() {
                self.comments
                    .entry(root.clone())
                    .or_default()
                    .push(e.id.clone());
            } else {
                self.threads.push(root.clone());
            }
            if self.unseen(e) {
                self.unread.insert(root.clone());
            }
            let t = last.entry(root).or_insert(0);
            *t = (*t).max(e.post.time);
        }
        let entries = &self.entries;
        for ids in self.comments.values_mut() {
            ids.sort_by_key(|id| entries[id].post.time);
        }
        self.threads.sort_by_key(|id| std::cmp::Reverse(last[id]));
    }
    fn mark(&mut self, id: &str) {
        self.prefs.seen.insert(id.to_string());
        for ids in [self.comments.get(id), self.hearts.get(id)]
            .into_iter()
            .flatten()
        {
            self.prefs.seen.extend(ids.iter().cloned());
        }
        self.unread.remove(id);
        self.save();
    }
    pub(crate) fn stop_matching(&mut self) {
        if self.matching {
            self.match_id += 1;
            self.cancel_match = None;
            self.matching = false;
        }
    }
    fn page(&mut self, page: Page) {
        if self.page != page {
            self.following_songs = match &page {
                Page::Thread(id) => self.songs_after(id),
                _ => Vec::new(),
            };
            self.preparing = false;
            self.stop_matching();
            self.tracks.clear();
            self.parent = None;
            self.reply.clear();
            self.error.clear();
            self.add_result = None;
            self.remove = None;
            self.limit = 30;
        }
        if let Page::Thread(id) = &page {
            self.mark(id);
        }
        self.page = page;
    }
    pub fn poll(&mut self) -> Option<Task<Message>> {
        if self.busy.is_some()
            || self.account().is_none()
            || self.owner().is_none()
            || self.next.is_some_and(|t| Instant::now() < t)
        {
            return None;
        }
        Some(self.request(Op::Sync))
    }
}

impl Friends {
    fn make_post(&self) -> Result<Post, &'static str> {
        let time = Utc::now().timestamp_millis();
        match &self.page {
            Page::Compose => {
                let music = self.draft.clone().ok_or("Pick something to share first.")?;
                if !music.valid() {
                    return Err("This selection needs a title and up to 300 tracks, or a public Apple Music link.");
                }
                Ok(Post {
                    time,
                    music: Some(music),
                    note: self.note.trim().into(),
                    thread: None,
                    parent: None,
                    heart: None,
                })
            }
            Page::Thread(id) if !self.reply.trim().is_empty() && self.entries.contains_key(id) => {
                Ok(Post {
                    time,
                    music: None,
                    note: self.reply.trim().into(),
                    thread: Some(id.clone()),
                    parent: self.parent.clone(),
                    heart: None,
                })
            }
            _ => Err("Enter a comment first."),
        }
    }
    fn request(&mut self, op: Op) -> Task<Message> {
        if self.busy.is_some() {
            return Task::none();
        }
        if op != Op::Sync {
            self.error.clear();
            self.add_result = None;
        }
        let mut req =
            json!({"account":self.me(),"owner":self.owner(),"subject":self.handle.trim()});
        let kind = match op {
            Op::Login => "login",
            Op::Logout => "logout",
            Op::Join => "join",
            Op::Create => "create",
            Op::Add => "add",
            Op::Remove => {
                req["subject"] = json!(self.remove);
                "remove"
            }
            Op::Sync => {
                req["revisions"] = json!(self.revisions);
                "sync"
            }
            Op::Heart => {
                let Some(entry) = &self.pending_heart else {
                    return Task::none();
                };
                req["key"] = json!(entry.id.split_once('/').map(|(_, k)| k));
                req["payload"] =
                    json!(serde_json::to_string(&entry.post).expect("serializable heart"));
                "post"
            }
            Op::Post => {
                if !self.connected() {
                    self.error = "Join a space before sharing.".into();
                    return Task::none();
                }
                let post = match self.make_post() {
                    Ok(p) => p,
                    Err(reason) => {
                        self.error = reason.into();
                        return Task::none();
                    }
                };
                let id = self
                    .pending
                    .as_ref()
                    .map(|e| e.id.clone())
                    .unwrap_or_else(|| format!("{}/{:032x}", self.me(), rand::random::<u128>()));
                let payload = serde_json::to_string(&post).unwrap_or_default();
                if payload.len() > MAX_BYTES || post.note.chars().count() > MAX_NOTE {
                    self.error = "Try a shorter note or a smaller playlist.".into();
                    return Task::none();
                }
                req["key"] = json!(id.split_once('/').map(|(_, k)| k));
                req["payload"] = json!(payload);
                self.pending = Some(Entry {
                    id,
                    did: self.me().into(),
                    post,
                });
                "post"
            }
        };
        req["op"] = json!(kind);
        self.busy = Some(op);
        let bridge = self.bridge.clone();
        let (tx, rx) = oneshot::channel();
        self.cancel = Some(tx);
        Task::perform(async move { bridge.call(req, rx).await }, move |reply| {
            msg(Action::Done(op, reply))
        })
    }
    fn forget_space(&mut self) {
        self.end_playback();
        self.avatars.clear();
        self.follows = Default::default();
        self.prefs.owner = None;
        self.prefs.seen.clear();
        self.entries.clear();
        self.members.clear();
        self.sync_problems.clear();
        self.revisions.clear();
        self.pending = None;
        self.pending_heart = None;
        self.page(Page::Inbox);
        self.reindex();
        self.status.clear();
        self.next = None;
    }
    fn merge(&mut self, writers: Vec<Writer>, visible: bool) {
        self.sync_problems.clear();
        let members: BTreeSet<_> = self.members.iter().map(|m| &m.did).collect();
        let mut keep = BTreeSet::new();
        for w in writers {
            if !members.contains(&w.did) {
                continue;
            }
            if let Some(code) = w.problem {
                self.sync_problems
                    .insert(w.did.clone(), bridge::writer_error(&code));
            } else if let Some(rows) = w.rows {
                self.entries.retain(|_, entry| entry.did != w.did);
                for row in rows {
                    if let Some(e) = Entry::read(&w.did, row) {
                        self.entries.insert(e.id.clone(), e);
                    }
                }
                self.revisions.insert(w.did.clone(), w.revision);
            }
            keep.insert(w.did);
        }
        self.revisions.retain(|id, _| keep.contains(id));
        // A writer notification can arrive after our own successful write.
        let me = self.me().to_owned();
        self.entries
            .retain(|_, e| keep.contains(&e.did) || e.did == me);
        self.reindex();
        if let Page::Thread(id) = &self.page {
            if self.entries.contains_key(id) {
                if visible && self.unread.contains(id) {
                    self.mark(&id.clone());
                }
            } else {
                self.page(Page::Inbox);
            }
        }
    }
    fn entered_handle(&self) -> String {
        let name = self.handle.trim();
        name.strip_prefix('@').unwrap_or(name).to_ascii_lowercase()
    }
    fn confirm_add(&mut self, result: Result<Response, String>) -> Result<Response, String> {
        let name = self.entered_handle();
        let result = result.and_then(|res| {
            let listed = res
                .members
                .iter()
                .flatten()
                .any(|m| m.handle.as_deref() == Some(&name));
            if !listed
                || res.account.as_ref().is_none_or(|a| a.did != self.me())
                || res.owner.as_deref() != self.owner()
            {
                return Err("unconfirmed".into());
            }
            Ok(res)
        });
        self.add_result = match &result {
            Ok(res) if res.already_member => Some(Ok(format!("@{name} is already in the group."))),
            Ok(_) => Some(Ok(format!("Added @{name} to the group."))),
            Err(code) if code == "login" => None,
            Err(code) => Some(Err(bridge::add_error(&name, code))),
        };
        result
    }
    fn done(&mut self, op: Op, result: Result<Response, String>, visible: bool) {
        if self.busy != Some(op) {
            return;
        }
        self.busy = None;
        self.cancel = None;
        let heart = self.pending_heart.take();
        let result = if op == Op::Add {
            self.confirm_add(result)
        } else {
            result
        };
        let res = match result {
            Ok(res) => res,
            Err(code) => {
                let delay = match code.as_str() {
                    "rate" => 300,
                    "unconfirmed" | "timeout" if op == Op::Add => 5,
                    _ => 90,
                };
                self.next = Some(Instant::now() + Duration::from_secs(delay));
                if code == "login"
                    || (matches!(op, Op::Sync | Op::Post | Op::Heart)
                        && matches!(code.as_str(), "access" | "privacy"))
                {
                    self.forget_space();
                    if code == "login" {
                        self.prefs.account = None;
                        self.handle.clear();
                    }
                    self.page(Page::Settings);
                    self.save();
                }
                if op != Op::Add || code == "login" {
                    self.error = bridge::explain(&code).into();
                }
                return;
            }
        };
        if op == Op::Logout {
            self.forget_space();
            self.prefs.account = None;
            self.handle.clear();
            self.note.clear();
            self.draft = None;
            self.save();
            return;
        }
        let Some(account) = res.account else { return };
        if op == Op::Login {
            if account.did != self.me() {
                self.forget_space();
            }
            self.prefs.account = Some(account);
            self.handle.clear();
            self.page(Page::Settings);
            self.save();
            return;
        }
        if account.did != self.me()
            || (op != Op::Join && op != Op::Create && res.owner.as_deref() != self.owner())
        {
            return;
        }
        if matches!(op, Op::Join | Op::Create) {
            self.forget_space();
            self.prefs.owner = res.owner;
            self.handle.clear();
            self.page(if self.draft.is_some() {
                Page::Compose
            } else if op == Op::Create {
                Page::Settings
            } else {
                Page::Inbox
            });
            self.save();
        }
        if let Some(members) = res.members {
            self.avatars
                .retain(|did, _| members.iter().any(|m| m.did == *did));
            // A write can succeed even if the reply was lost. A later
            // roster can settle the question without another write.
            if op == Op::Sync && self.add_result.as_ref().is_some_and(Result::is_err) {
                let name = self.entered_handle();
                if members.iter().any(|m| m.handle.as_deref() == Some(&name)) {
                    self.add_result = Some(Ok(format!("@{name} is in the group.")));
                    self.handle.clear();
                }
            }
            self.members = members;
        }
        match op {
            Op::Heart => {
                if let Some(entry) = heart {
                    self.revisions.remove(&entry.did);
                    self.entries.insert(entry.id.clone(), entry);
                    self.reindex();
                    self.next = Some(Instant::now() + Duration::from_secs(5));
                }
            }
            Op::Post => {
                if let Some(entry) = self.pending.take() {
                    let root = entry
                        .post
                        .thread
                        .clone()
                        .unwrap_or_else(|| entry.id.clone());
                    if entry.post.music.is_some() {
                        self.draft = None;
                        self.note.clear();
                    }
                    self.reply.clear();
                    self.parent = None;
                    self.revisions.remove(&entry.did);
                    self.entries.insert(entry.id.clone(), entry);
                    self.reindex();
                    self.page(Page::Thread(root));
                    self.status = "Sent to the group".into();
                    self.next = Some(Instant::now() + Duration::from_secs(5));
                }
            }
            Op::Sync => {
                if let Some(writers) = res.writers {
                    self.merge(writers, visible);
                }
                self.next = Some(Instant::now() + Duration::from_secs(60));
                self.error.clear();
                self.status = if self.sync_problems.is_empty() {
                    format!("Synced {}", chrono::Local::now().format("%H:%M"))
                } else {
                    "Partial sync".into()
                };
            }
            Op::Add | Op::Remove => {
                // Hide a removed writer immediately, even if the next sync fails.
                if op == Op::Remove {
                    let allowed: BTreeSet<_> = self.members.iter().map(|m| &m.did).collect();
                    self.entries.retain(|_, entry| allowed.contains(&entry.did));
                    self.revisions.retain(|did, _| allowed.contains(did));
                    self.sync_problems.retain(|did, _| allowed.contains(did));
                    self.reindex();
                }
                self.handle.clear();
                self.remove = None;
                self.next = None;
            }
            _ => {}
        }
    }
}

impl App {
    pub(crate) fn update_friends(&mut self, action: Action) -> Task<Message> {
        let f = &mut self.friends;
        if f.busy == Some(Op::Post)
            && !matches!(
                action,
                Action::Done(..)
                    | Action::Matched(..)
                    | Action::NextSong(..)
                    | Action::Avatar(..)
                    | Action::Profile(..)
                    | Action::FollowPage(..)
                    | Action::Covered(..)
                    | Action::SongDetails(..)
            )
        {
            return Task::none();
        }
        match action {
            Action::Share(music) => {
                f.begin_share(Some(music));
                return self.navigate(Screen::Friends);
            }
            Action::Smart(id) => return self.share_smart(id),
            Action::Prepare(source) => return self.prepare_share(source),
            Action::Prepared(id, result) => {
                if f.preparing && f.share_id == id {
                    f.preparing = false;
                    match result {
                        Ok(music) => f.draft = Some(music),
                        Err(error) => f.error = error,
                    }
                }
            }
            Action::Page(page) => {
                f.pending = None;
                f.page(page);
            }
            Action::Discard => {
                f.draft = None;
                f.note.clear();
                f.pending = None;
                f.page(Page::Inbox);
            }
            Action::Filter(filter) => f.select_filter(filter),
            Action::More => f.limit += 30,
            Action::Handle(h) => {
                if !matches!(f.busy, Some(Op::Login | Op::Add | Op::Join)) {
                    f.add_result = None;
                    f.handle = h.chars().take(254).collect();
                    return self.invite_follows();
                }
            }
            Action::FollowPage(did, page) => {
                if did == f.me() && f.follows.received(&did, page) {
                    return self.invite_follows();
                }
            }
            Action::Confirm(who) => f.remove = who,
            Action::Note(s) => {
                f.pending = None;
                f.note = s;
            }
            Action::Heart(id) => return f.toggle_heart(id),
            Action::Reply(s) => {
                f.pending = None;
                f.reply = s;
            }
            Action::Parent(target) => {
                f.pending = None;
                f.parent = target;
            }
            Action::Request(op) => return f.request(op),
            Action::CancelLogin if f.busy == Some(Op::Login) => f.cancel = None,
            Action::CancelLogin => {}
            Action::Done(op, res) => f.done(op, res, self.screen == Screen::Friends),
            Action::Read => {
                f.prefs.seen.extend(f.entries.keys().cloned());
                f.unread.clear();
                f.save();
            }
            Action::Search(query) => return self.update(Message::SearchMusic(query)),
            Action::Open(kind, id) => {
                return Task::done(match kind {
                    Kind::Album => Message::OpenAlbum(id),
                    Kind::Playlist => Message::OpenPlaylist(id),
                    Kind::Song => {
                        Message::OpenLink(format!("https://music.apple.com/us/song/{id}"))
                    }
                })
            }
            Action::Listen(play) => return self.listen_shared(play),
            Action::NextSong(key, thread, track) => {
                return self.next_friend_song(key, thread, track)
            }
            Action::Avatar(did) => return self.request_friend_avatar(did),
            Action::Profile(did, result) => f.received_avatar(&did, result),
            Action::Cover(thread) => return self.find_cover(thread),
            Action::SongDetails(thread, track) => {
                if f.shared_song(&thread)
                    .is_some_and(|s| playback::same(&track, s))
                {
                    if !f.matched_songs.contains_key(&thread) {
                        f.remember_song(thread, &track);
                    } else if let Some(art) = &track.artwork {
                        f.covers
                            .entry(thread)
                            .or_default()
                            .get_or_insert_with(|| art.clone());
                    }
                }
            }
            Action::Covered(thread, cover) => {
                // A late catalog miss must not erase artwork found by Play.
                if let (Some(slot), Some(art)) = (f.covers.get_mut(&thread), cover) {
                    *slot = Some(art);
                }
            }
            Action::Matched(epoch, play, tracks) => {
                if epoch != f.match_id {
                    return Task::none();
                }
                f.matching = false;
                f.cancel_match = None;
                f.matched_cover(&tracks);
                f.tracks = tracks;
                if f.tracks.is_empty() {
                    f.error = "No matching tracks. Try Search or connect Apple Music.".into();
                } else if play && self.screen == Screen::Friends {
                    return self.play_shared();
                }
            }
            Action::Save => {
                if f.tracks.is_empty() {
                    return Task::none();
                }
                if !self.new_playlist.songs.is_empty() || !self.new_playlist.name.trim().is_empty()
                {
                    f.error = "Finish your existing playlist draft first.".into();
                    return Task::none();
                }
                if let Page::Thread(id) = &f.page {
                    if let Some(music) = f.entries.get(id).and_then(|e| e.post.music.as_ref()) {
                        self.new_playlist.name = music.title.clone();
                    }
                }
                self.new_playlist.songs = f.tracks.clone();
                self.new_playlist.only_here = self
                    .new_playlist
                    .songs
                    .iter()
                    .any(|t| !self.can_travel(t.id.as_str()));
                self.playlist_assistant.reset();
                return self.navigate(Screen::NewPlaylist);
            }
        }
        Task::none()
    }
}

#[cfg(test)]
pub(crate) mod tests;
