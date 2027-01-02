//! Each writer owns one replaceable heart per share. A false value withdraws
//! the reaction through the same private putRecord as a post, without needing
//! delete permissions or modifying anyone else's data.
use super::*;
use sha2::{Digest, Sha256};

pub(super) fn key(thread: &str) -> String {
    let digest = Sha256::digest(format!("soundjam:heart:{thread}"));
    format!("{digest:x}")[..32].to_owned()
}

impl Friends {
    pub fn heart_writers(&self, thread: &str) -> impl Iterator<Item = &str> {
        self.hearts
            .get(thread)
            .into_iter()
            .flatten()
            .map(|id| self.entries[id].did.as_str())
    }

    pub fn hearted(&self, thread: &str) -> bool {
        self.heart_writers(thread).any(|did| did == self.me())
    }

    pub fn sending_heart(&self, thread: &str) -> bool {
        self.pending_heart
            .as_ref()
            .is_some_and(|entry| entry.post.thread.as_deref() == Some(thread))
    }

    pub(super) fn toggle_heart(&mut self, thread: String) -> Task<Message> {
        if self.busy.is_some()
            || !self.connected()
            || !self
                .entries
                .get(&thread)
                .is_some_and(|e| e.post.music.is_some())
        {
            return Task::none();
        }
        self.pending_heart = Some(Entry {
            id: format!("{}/{}", self.me(), key(&thread)),
            did: self.me().into(),
            post: Post {
                time: Utc::now().timestamp_millis(),
                heart: Some(!self.hearted(&thread)),
                thread: Some(thread),
                parent: None,
                music: None,
                note: String::new(),
            },
        });
        self.request(Op::Heart)
    }
}
