//! Fetch the host's public follows only when they type an invitation.
//! Filtering happens here. No keystrokes or private group data leave the app.
use super::*;

#[derive(Clone, Debug, Deserialize)]
pub struct Follow {
    pub did: String,
    pub handle: String,
    #[serde(rename = "displayName")]
    pub name: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct FollowPage {
    subject: Author,
    follows: Vec<Follow>,
    cursor: Option<String>,
}

#[derive(Default)]
pub(super) struct Following {
    people: BTreeMap<String, Follow>,
    names: BTreeMap<String, String>,
    cursor: Option<String>,
    pages: usize,
    pub(super) loading: bool,
    failed: bool,
    refresh: Option<Instant>,
}

impl Following {
    pub(super) fn received(&mut self, did: &str, page: Result<FollowPage, ()>) -> bool {
        if !self.loading {
            return false;
        }
        self.loading = false;
        let Some(page) = page.ok().filter(|p| p.subject.did == did) else {
            self.failed = true;
            self.refresh = Some(Instant::now() + Duration::from_secs(60));
            return false;
        };
        for person in page.follows {
            if person.did != did
                && person.handle != "handle.invalid"
                && person.handle.len() <= 253
                && person.handle.contains('.')
                && person
                    .handle
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
            {
                if let Some(name) = &person.name {
                    self.names.insert(person.did.clone(), name.to_lowercase());
                }
                self.people.insert(person.did.clone(), person);
            }
        }
        self.pages += 1;
        self.cursor = page
            .cursor
            .filter(|c| !c.is_empty() && self.cursor.as_ref() != Some(c));
        self.refresh = Some(Instant::now() + Duration::from_secs(900));
        self.cursor.is_some() && self.pages < 100
    }
}

impl Friends {
    pub fn follow_status(&self) -> Option<&'static str> {
        if self.follows.failed {
            Some("Couldn’t load all follows. You can still enter a full handle.")
        } else if self.follows.loading {
            Some("Looking through your Bluesky follows…")
        } else {
            None
        }
    }

    pub fn suggestions(&self) -> Vec<&Follow> {
        let needle = self.entered_handle().to_lowercase();
        let mut found = Vec::new();
        if needle.is_empty() {
            return Vec::new();
        }
        for person in self.follows.people.values() {
            let handle = &person.handle;
            if *handle == needle {
                return Vec::new();
            }
            let rank = if handle.starts_with(&needle) {
                0
            } else if self
                .follows
                .names
                .get(&person.did)
                .is_some_and(|name| name.split_whitespace().any(|s| s.starts_with(&needle)))
            {
                1
            } else if handle.contains(&needle) {
                2
            } else {
                continue;
            };
            if !self.members.iter().any(|member| member.did == person.did) {
                found.push((rank, person));
            }
        }
        found.sort_unstable_by_key(|(rank, person)| (*rank, &person.handle));
        found
            .into_iter()
            .take(5)
            .map(|(_, person)| person)
            .collect()
    }
}

impl App {
    pub(super) fn invite_follows(&mut self) -> Task<Message> {
        let f = &mut self.friends;
        if f.page != Page::Settings
            || !f.connected()
            || f.owner() != Some(f.me())
            || f.entered_handle().is_empty()
            || f.follows.loading
        {
            return Task::none();
        }
        let did = f.me().to_owned();
        let state = &mut f.follows;
        if state.refresh.is_some_and(|at| at <= Instant::now()) {
            *state = Following::default();
        }
        if state.failed || state.pages >= 100 || (state.pages > 0 && state.cursor.is_none()) {
            return Task::none();
        }
        state.loading = true;
        let mut request = self
            .services
            .artwork_http
            .get("https://public.api.bsky.app/xrpc/app.bsky.graph.getFollows")
            .query(&[("actor", did.as_str()), ("limit", "100")])
            .timeout(Duration::from_secs(8));
        if let Some(cursor) = &state.cursor {
            request = request.query(&[("cursor", cursor)]);
        }
        Task::perform(
            async move {
                let response = request.send().await?.error_for_status()?;
                response.json::<FollowPage>().await
            },
            move |result| msg(Action::FollowPage(did, result.map_err(|_| ()))),
        )
    }
}
