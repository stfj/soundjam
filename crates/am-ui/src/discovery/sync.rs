//! Optional file sync. Each installation is the sole writer of its own file.
//! Transfer only subscription and listening state, never account data, local
//! paths, article content, artwork URLs or arbitrary links from another device.
use super::{feeds, Action, Discovery, Library, Record, Source};
use crate::{Message, Task};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Default, Serialize, Deserialize)]
pub struct Preferences {
    pub folder: Option<PathBuf>,
    device: u64,
    pub removed: BTreeMap<String, i64>,
    pub cleared: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct AlbumState {
    artist: String,
    title: String,
    id: Option<String>,
    starred: bool,
    changed: i64,
    played: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    feeds: Vec<(String, String, i64)>,
    removed: BTreeMap<String, i64>,
    albums: Vec<AlbumState>,
    cleared: i64,
}

impl Library {
    fn snapshot(&self) -> Snapshot {
        Snapshot {
            feeds: self
                .sources
                .iter()
                .map(|s| (s.url.clone(), s.name.clone(), s.changed))
                .collect(),
            removed: self.sync.removed.clone(),
            albums: self
                .records
                .iter()
                .filter(|r| r.played != 0 || r.starred || r.star_changed != 0)
                .map(|r| AlbumState {
                    artist: r.artist.clone(),
                    title: r.title.clone(),
                    id: r.apple_id.clone(),
                    starred: r.starred,
                    changed: r.star_changed,
                    played: r.played,
                })
                .collect(),
            cleared: self.sync.cleared,
        }
    }

    fn import(&mut self, other: Snapshot) -> bool {
        let mut dirty = false;
        let latest = Utc::now().timestamp_millis() + 300_000;
        for (url, when) in other.removed {
            if when <= 0
                || when > latest
                || feeds::url(&url).is_err()
                || self.sync.removed.get(&url).is_some_and(|&t| t >= when)
            {
                continue;
            }
            if self
                .sources
                .iter()
                .any(|s| s.url == url && s.changed <= when)
            {
                self.remove(&url);
            }
            self.sync.removed.insert(url, when);
            dirty = true;
        }
        for (url, name, when) in other.feeds {
            if when < 0
                || when > latest
                || name.len() > 320
                || self.sync.removed.get(&url).is_some_and(|&t| t >= when)
            {
                continue;
            }
            let Ok(addr) = feeds::url(&url) else { continue };
            if addr.as_str() != url {
                continue;
            }
            if let Some(s) = self.sources.iter_mut().find(|s| s.url == url) {
                if when > s.changed {
                    s.changed = when;
                    s.name = name;
                    dirty = true;
                }
            } else {
                self.sources.push(Source {
                    name,
                    url,
                    last: 0,
                    changed: when,
                });
                dirty = true;
            }
        }
        if other.cleared > self.sync.cleared && other.cleared <= latest / 1000 {
            self.sync.cleared = other.cleared;
            for r in &mut self.records {
                if r.played <= other.cleared {
                    r.played = 0;
                }
            }
            dirty = true;
        }
        for a in other.albums {
            if a.artist.len() > 1024
                || a.title.len() > 1024
                || a.title.is_empty()
                || a.changed < 0
                || a.changed > latest
                || a.played > latest / 1000
                || a.id.as_ref().is_some_and(|id| {
                    id.is_empty() || id.len() > 18 || !id.bytes().all(|b| b.is_ascii_digit())
                })
            {
                continue;
            }
            let record = Record {
                artist: a.artist,
                title: a.title,
                apple_id: a.id,
                starred: a.starred,
                star_changed: a.changed,
                played: if a.played > self.sync.cleared {
                    a.played
                } else {
                    0
                },
                ..Default::default()
            };
            if let Some(r) = self.records.iter_mut().find(|r| r.same(&record)) {
                if record.star_changed > r.star_changed {
                    r.starred = record.starred;
                    r.star_changed = record.star_changed;
                    dirty = true;
                }
                if record.played > r.played {
                    r.played = record.played;
                    dirty = true;
                }
            } else if record.starred || record.played > 0 {
                self.merge(record);
                dirty = true;
            }
        }
        dirty
    }
}

const PREFIX: &str = "soundjam-library-v1-";
fn exchange(dir: &Path, device: u64, snapshot: Snapshot) -> io::Result<Vec<Snapshot>> {
    let own = dir.join(format!("{PREFIX}{device:016x}.json"));
    let mut others = Vec::new();
    let mut changed = true;
    let mut bytes = 0;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name
            .to_str()
            .and_then(|s| s.strip_prefix(PREFIX))
            .and_then(|s| s.strip_suffix(".json"))
        else {
            continue;
        };
        if id.len() != 16
            || !id.bytes().all(|b| b.is_ascii_hexdigit())
            || !entry.file_type()?.is_file()
        {
            continue;
        }
        bytes += entry.metadata()?.len();
        if bytes > 32 * 1024 * 1024 || others.len() >= 32 {
            return Err(io::Error::other("Sync folder exceeds the import limit."));
        }
        let data: Snapshot = serde_json::from_slice(&fs::read(entry.path())?)?;
        if entry.path() == own {
            changed = snapshot != data;
        } else {
            others.push(data);
        }
    }
    if changed {
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(file.as_file_mut(), &snapshot)?;
        file.persist(own)?;
    }
    Ok(others)
}

impl Discovery {
    pub fn start_sync(&mut self, force: bool) -> Option<Task<Message>> {
        let folder = self.library.sync.folder.clone()?;
        let now = Utc::now().timestamp();
        if self.disabled || self.syncing || !force && now < self.next_sync {
            return None;
        }
        if self.library.sync.device == 0 {
            self.library.sync.device = rand::random();
            self.save();
        }
        self.syncing = true;
        self.next_sync = now + 90;
        let id = self.library.sync.device;
        let data = self.library.snapshot();
        let work = folder.clone();
        Some(Task::perform(
            async move {
                tokio::task::spawn_blocking(move || exchange(&work, id, data))
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| e.to_string())
            },
            move |result| super::msg(Action::Synced(folder, result)),
        ))
    }

    pub(super) fn finish_sync(&mut self, path: PathBuf, result: Result<Vec<Snapshot>, String>) {
        self.syncing = false;
        if self.library.sync.folder.as_ref() != Some(&path) {
            return;
        }
        match result {
            Err(e) => self.sync_status = format!("Can’t sync this folder. {e}"),
            Ok(snapshots) => {
                let mut dirty = false;
                for other in snapshots {
                    dirty |= self.library.import(other);
                }
                if dirty {
                    if self
                        .source
                        .as_ref()
                        .is_some_and(|url| !self.library.sources.iter().any(|s| s.url == *url))
                    {
                        self.source = None;
                    }
                    if matches!(self.page,super::Page::Detail(key) if self.get(key).is_none()) {
                        self.page = super::Page::Feed;
                    }
                    if self.library.auto {
                        for r in &self.library.records {
                            if r.album.is_none()
                                && r.checked == 0
                                && r.mentions.is_empty()
                                && (r.starred || r.played > 0)
                                && self.matched != Some(r.key)
                                && !self.queue.contains(&r.key)
                            {
                                self.queue.push_back(r.key);
                            }
                        }
                    }
                    self.last_tick = 0;
                    self.save();
                }
                self.sync_status =
                    format!("Last checked at {}", chrono::Local::now().format("%H:%M"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn two_macs_converge_even_with_stale_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut first = Library::default();
        let mut second = Library::default();
        let url = "https://example.org/feed";
        first.sources.push(Source {
            url: url.into(),
            name: "News".into(),
            last: 2,
            changed: 1,
        });
        first.merge(Record {
            apple_id: Some("123".into()),
            artist: "Test".into(),
            title: "Album".into(),
            played: 11,
            starred: true,
            star_changed: 3,
            ..Default::default()
        });
        let old = first.snapshot();
        assert!(exchange(dir.path(), 1, old.clone()).unwrap().is_empty());
        let data = exchange(dir.path(), 2, second.snapshot())
            .unwrap()
            .pop()
            .unwrap();
        assert!(second.import(data));
        assert!(second.records[0].starred);
        assert_eq!(second.records[0].played, 11);
        assert_eq!(second.sources[0].last, 0);
        second.sync.cleared = 14;
        second.records[0].played = 0;
        second.records[0].starred = false;
        second.records[0].star_changed = 5;
        second.remove(url);
        second.sync.removed.insert(url.into(), 8);
        exchange(dir.path(), 2, second.snapshot()).unwrap();
        let data = exchange(dir.path(), 1, first.snapshot())
            .unwrap()
            .pop()
            .unwrap();
        assert!(first.import(data));
        assert!(!first.import(old));
        assert!(first.sources.is_empty());
        assert!(first.records.iter().all(|r| !r.starred && r.played == 0));
    }
}
