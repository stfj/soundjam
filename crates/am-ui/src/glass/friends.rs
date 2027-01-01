//! Private group queue and conversation pages.
use super::{form, GlassApp};
use crate::{
    friends::{Action as A, Filter, Friends, Kind, Music, Op, Page, MAX_NOTE},
    widgets, App, Message,
};
use rust_glass::prelude::*;

fn muted(ui: &mut Ui, line: &str) {
    ui.styled_text(
        line,
        TextStyle::new(13.).wrap(ui.available_width()),
        ui.surface.secondary_color(),
    );
}
fn body(ui: &mut Ui, line: &str) {
    ui.styled_text(
        line,
        TextStyle::new(15.).wrap(ui.available_width()),
        ui.surface.text_color(),
    );
}
fn heading(ui: &mut Ui, line: &str) {
    ui.styled_text(
        line,
        TextStyle::new(19.)
            .weight(Weight::Bold)
            .wrap(ui.available_width()),
        ui.surface.text_color(),
    );
}
fn when(time: i64) -> String {
    chrono::DateTime::from_timestamp_millis(time)
        .map(|d| {
            d.with_timezone(&chrono::Local)
                .format("%b %-d · %-I:%M %p")
                .to_string()
        })
        .unwrap_or_default()
}
fn summary(m: &Music) -> String {
    let mut label = m.kind.label().to_string();
    if !m.by.is_empty() {
        label.push_str(&format!("  ·  {}", m.by));
    }
    if m.songs.len() > 1 {
        label.push_str(&format!("  ·  {} tracks", m.songs.len()));
    }
    label
}
fn primary(ui: &mut Ui, title: &str, enabled: bool) -> bool {
    ui.add_enabled(enabled, |ui| {
        ui.add(Button::new(title).prominent()).clicked()
    })
}
fn small(ui: &mut Ui, title: &str) -> bool {
    ui.add(Button::new(title).small()).clicked()
}

impl GlassApp {
    fn friends_action(&self, a: A) {
        self.send(Message::Friends(Box::new(a)));
    }

    /// Copy metadata or load tracks only after the menu item is chosen.
    pub(super) fn share_item(&self, ui: &mut Ui, menu: Id, action: impl FnOnce() -> A) {
        if cfg!(target_os = "macos")
            && ui
                .add(MenuItem::new("Share with Friends…").icon(Icon::Mail))
                .clicked()
        {
            ui.ctx.set_popup(menu, false);
            self.friends_action(action());
        }
    }

    pub(super) fn share_context(&self, ui: &mut Ui, target: &Response, action: impl Fn() -> A) {
        let menu = target.id.with("ctx");
        if cfg!(target_os = "macos") && (target.secondary_clicked || ui.ctx.popup_open(menu)) {
            context_menu(ui.ctx, target, 260., |ui| {
                self.share_item(ui, menu, &action)
            });
        }
    }

    pub(super) fn album_context(
        &self,
        ui: &mut Ui,
        target: &Response,
        id: &str,
        title: &str,
        artist: &str,
    ) {
        self.share_context(ui, target, || A::album(id, title, artist));
    }

    pub(super) fn playlist_context(&self, ui: &mut Ui, target: &Response, id: &str, title: &str) {
        self.share_context(ui, target, || A::playlist(id, title));
    }

    pub(super) fn draw_friends(&mut self, ui: &mut Ui, app: &App) {
        let f = &app.friends;
        let width = ui.available_width().min(super::settings::PAGE);
        ui.vertical(width, |ui| {
            let label = match f.page {
                Page::Settings => "Group settings",
                Page::Compose => "Share with Friends",
                Page::Thread(_) => "Conversation",
                Page::Inbox => "Friends",
            };
            if f.page != Page::Inbox
                && f.connected()
                && ui
                    .add(Button::new("Friends").icon(Icon::ChevronLeft).plain())
                    .clicked()
            {
                self.friends_action(A::Page(Page::Inbox));
            }
            widgets::page_title(ui, label, None, app.dark);
            if !cfg!(target_os = "macos") {
                body(ui, "Private sharing is available in the macOS build.");
                return;
            }
            if let Some(op) = f.busy {
                muted(ui, op.label());
                if op == Op::Login && small(ui, "Cancel") {
                    self.friends_action(A::CancelLogin);
                }
            }
            if !f.error.is_empty() {
                body(ui, &f.error);
                ui.space(6.);
            }
            if f.page == Page::Compose && f.draft.is_none() {
                if f.preparing {
                    muted(ui, "Preparing your share…");
                }
                if form::link(ui, "Cancel") {
                    self.friends_action(A::Discard);
                }
                return;
            }
            if !f.connected() {
                self.group_settings(ui, f);
                return;
            }
            match &f.page {
                Page::Inbox => self.friend_inbox(ui, f),
                Page::Compose => self.friend_compose(ui, f),
                Page::Thread(id) => self.friend_thread(ui, f, id),
                Page::Settings => self.group_settings(ui, f),
            }
        });
    }

    fn friend_compose(&mut self, ui: &mut Ui, f: &Friends) {
        let Some(m) = &f.draft else { return };
        heading(ui, &m.title);
        muted(ui, &summary(m));
        if m.songs.is_empty() && m.catalog.is_none() {
            body(ui, "There are no songs to share in this collection.");
        } else if m.songs.len() > crate::friends::MAX_SONGS {
            body(ui, "This collection is too large. Choose up to 300 songs or share a public Apple Music playlist.");
        } else {
            let group = f.name(f.owner().unwrap_or_default());
            let what = if m.songs.is_empty() {
                "the Apple Music reference"
            } else {
                "track details"
            };
            let disclosure = format!(
                "Everyone in {group}’s group will see {what}, your note and your Bluesky handle."
            );
            muted(ui, &disclosure);
            self.friend_editor(ui, f, true);
        }
        if form::link(ui, "Discard share") {
            self.friends_action(A::Discard);
        }
    }

    fn group_settings(&mut self, ui: &mut Ui, f: &Friends) {
        let idle = f.busy.is_none();
        if let Some(d) = f.draft.as_ref().filter(|_| !f.connected()) {
            muted(ui, &format!("Ready to share “{}” once connected.", d.title));
        }
        let Some(me) = f.account() else {
            heading(ui, "A listening queue for your group");
            body(
                ui,
                "Send songs, albums and playlists with a note. New music and replies appear here.",
            );
            ui.space(10.);
            if primary(ui, "Sign in with Bluesky", idle) {
                self.friends_action(A::Request(Op::Login));
            }
            muted(
                ui,
                "Sign in through your browser. Soundjam stores the session in macOS Keychain.",
            );
            ui.space(16.);
            heading(ui, "How to share");
            body(ui, "One friend creates a group and adds the others by Bluesky handle. Everyone else joins with the host’s handle.");
            muted(ui, "Friends uses a members-only Bluesky Space. Members can see each other’s handles and all posts. The data is not end-to-end encrypted.");
            return;
        };
        body(ui, &format!("Signed in as {}", me.label()));
        let owner = f.owner() == Some(f.me());
        if f.owner().is_none() {
            ui.space(12.);
            heading(ui, "Join a friend’s group");
            muted(ui, "Ask the host to add your handle first.");
            self.handle_field(ui, f, "Host’s Bluesky handle");
            if primary(ui, "Join Group", idle && !f.handle.trim().is_empty()) {
                self.friends_action(A::Request(Op::Join));
            }
            ui.space(16.);
            widgets::divider(ui);
            heading(ui, "Host your own group");
            muted(
                ui,
                "Create a private space or reopen the one you already host.",
            );
            if ui.add_enabled(idle, |ui| small(ui, "Create or Open My Group")) {
                self.friends_action(A::Request(Op::Create));
            }
        } else if !f.connected() {
            if ui.add_enabled(idle, |ui| small(ui, "Retry Sync")) {
                self.friends_action(A::Request(Op::Sync));
            }
        } else {
            if owner {
                muted(
                    ui,
                    &format!(
                        "After adding a friend, tell them to join with your handle, {}.",
                        me.label()
                    ),
                );
                self.handle_field(ui, f, "Friend’s Bluesky handle");
                if primary(ui, "Add Friend", idle && !f.handle.trim().is_empty()) {
                    self.friends_action(A::Request(Op::Add));
                }
            }
            ui.space(10.);
            heading(ui, &format!("Members  ·  {}", f.members.len()));
            for m in &f.members {
                let host = Some(m.did.as_str()) == f.owner();
                let member = ui.make_id(("member", &m.did));
                ui.scope_id(member, |ui| {
                    let role = if host { "  ·  Host" } else { "" };
                    body(ui, &format!("{}{role}", m.label()));
                    if !owner || host {
                        return;
                    }
                    if f.remove.as_ref() == Some(&m.did) {
                        let warning =
                            "Remove this friend’s access? Copies already received may remain.";
                        muted(ui, warning);
                        ui.horizontal(|ui| {
                            if ui.add_enabled(idle, |ui| small(ui, "Remove Friend")) {
                                self.friends_action(A::Request(Op::Remove));
                            }
                            if small(ui, "Cancel") {
                                self.friends_action(A::Confirm(None));
                            }
                        });
                    } else if form::link(ui, "Remove…") {
                        self.friends_action(A::Confirm(Some(m.did.clone())));
                    }
                });
            }
        }
        ui.space(14.);
        muted(
            ui,
            "Signing out disconnects this Mac. Your posts and membership stay in the group.",
        );
        if ui.add_enabled(idle, |ui| form::link(ui, "Sign Out of Bluesky")) {
            self.friends_action(A::Request(Op::Logout));
        }
    }

    fn handle_field(&mut self, ui: &mut Ui, f: &Friends, title: &str) {
        let mut s = f.handle.clone();
        let field = form::field(ui, title, &mut s, "name.bsky.social");
        self.text_editing |= field.focused;
        if field.changed() {
            self.friends_action(A::Handle(s));
        }
    }

    fn friend_editor(&mut self, ui: &mut Ui, f: &Friends, share: bool) {
        let mut s = if share {
            f.note.clone()
        } else {
            f.reply.clone()
        };
        let hint = if share {
            "Add a note about the music…"
        } else if f.parent.is_some() {
            "Write a reply…"
        } else {
            "Add a comment…"
        };
        ui.space(6.);
        let bg = ui.surface.text_color().alpha(0.08);
        let width = ui.available_width();
        let field = ui.add(
            TextEdit::new(&mut s)
                .hint(hint)
                .rows(if share { 4 } else { 2 })
                .width(width)
                .flat(Corner::Radius(12.), bg),
        );
        self.text_editing |= field.focused;
        let n = s.chars().count();
        let ready = n <= MAX_NOTE && (share || !s.trim().is_empty()) && f.busy.is_none();
        if field.changed() {
            self.friends_action(if share { A::Note(s) } else { A::Reply(s) });
        }
        if n > MAX_NOTE {
            muted(
                ui,
                &format!("Shorten your note by {} characters.", n - MAX_NOTE),
            );
        }
        let send = if share {
            "Share with Group"
        } else if f.parent.is_some() {
            "Send Reply"
        } else {
            "Comment"
        };
        if primary(ui, send, ready) {
            self.friends_action(A::Request(Op::Post));
        }
    }

    fn friend_inbox(&self, ui: &mut Ui, f: &Friends) {
        let owner = f.name(f.owner().unwrap_or_default());
        muted(
            ui,
            &format!(
                "{owner}’s group  ·  {} members  ·  {}",
                f.members.len(),
                f.status
            ),
        );
        ui.horizontal(|ui| {
            for (kind, title) in [
                (Filter::All, "All"),
                (Filter::New, "New"),
                (Filter::Sent, "Sent"),
            ] {
                let button = Button::new(title).small();
                if ui
                    .add(if kind == f.filter {
                        button.prominent()
                    } else {
                        button
                    })
                    .clicked()
                {
                    self.friends_action(A::Filter(kind));
                }
            }
            if ui.add(Button::icon_only(Icon::Gear).plain()).clicked() {
                self.friends_action(A::Page(Page::Settings));
            }
        });
        ui.horizontal(|ui| {
            if ui.add_enabled(f.busy.is_none(), |ui| small(ui, "Sync Now")) {
                self.friends_action(A::Request(Op::Sync));
            }
            if !f.unread.is_empty() && form::link(ui, "Mark all read") {
                self.friends_action(A::Read);
            }
        });
        if f.draft.is_some() && small(ui, "Continue Share") {
            self.friends_action(A::Page(Page::Compose));
        }
        ui.space(8.);
        let mut count = 0;
        for id in &f.threads {
            let e = &f.entries[id];
            let new = f.unread.contains(id);
            if (f.filter == Filter::Sent && e.did != f.me()) || (f.filter == Filter::New && !new) {
                continue;
            }
            if count >= f.limit {
                if small(ui, "Show More") {
                    self.friends_action(A::More);
                }
                break;
            }
            count += 1;
            let Some(m) = &e.post.music else { continue };
            let comments = f.comments.get(id);
            let total = comments.map_or(0, Vec::len);
            let last = comments
                .and_then(|c| c.last())
                .and_then(|id| f.entries.get(id));
            let stamp = when(last.unwrap_or(e).post.time);
            let width = ui.available_width();
            let area = ui.allocate(vec2(width, if last.is_some() { 136. } else { 110. }));
            if !area.intersects(&ui.clip) {
                continue;
            }
            let key = ui.make_id(("friend-item", id));
            let response = ui.interact(key, area, Sense::Click);
            self.share_context(ui, &response, || A::Share(m.clone()));
            ui.ctx.focusable(key);
            ui.ctx.access_label(
                key,
                format!("{} from {}, {total} comments", m.title, f.name(&e.did)),
            );
            let ink = ui.surface.text_color();
            let accent = ui.ctx.theme.accent;
            let soft = ui.surface.secondary_color();
            let color = if new { accent } else { ink };
            ui.painter().fill(
                area,
                15.,
                color.alpha(if response.hovered { 0.13 } else { 0.06 }),
            );
            let at = area.min;
            let room = width - 64.;
            let name = format!(
                "{}{}  ·  {stamp}",
                if new { "NEW  ·  " } else { "" },
                f.name(&e.did)
            );
            widgets::text(
                ui,
                at + vec2(16., 12.),
                &widgets::fitted(&name, room, 13.),
                13.,
                Weight::Medium,
                if new { accent } else { soft },
            );
            let icon = match m.kind {
                Kind::Song => Icon::Music,
                Kind::Album => Icon::Layers,
                Kind::Playlist => Icon::MusicLibrary,
            };
            ui.painter().icon(at + vec2(25., 44.), 18., icon, ink);
            widgets::text(
                ui,
                at + vec2(42., 32.),
                &widgets::fitted(&m.title, room - 18., 18.),
                18.,
                Weight::Bold,
                ink,
            );
            widgets::text(
                ui,
                at + vec2(16., 57.),
                &widgets::fitted(&summary(m), room, 13.),
                13.,
                Weight::Regular,
                soft,
            );
            let line = if e.post.note.is_empty() {
                "Open conversation".into()
            } else {
                text_line(&e.post.note)
            };
            widgets::text(
                ui,
                at + vec2(16., 79.),
                &widgets::fitted(&line, room, 15.),
                15.,
                Weight::Regular,
                ink,
            );
            if let Some(last) = last {
                let line = format!(
                    "{}  ·  {}   {}",
                    total,
                    f.name(&last.did),
                    text_line(&last.post.note)
                );
                widgets::text(
                    ui,
                    at + vec2(16., 106.),
                    &widgets::fitted(&line, room, 13.),
                    13.,
                    Weight::Medium,
                    soft,
                );
            }
            ui.painter().icon(
                vec2(area.max.x - 22., area.center().y),
                15.,
                Icon::ChevronRight,
                soft,
            );
            ui.focus_ring(key, area, Corner::Radius(15.));
            if response.clicked() {
                self.friends_action(A::Page(Page::Thread(id.clone())));
            }
        }
        if count == 0 {
            heading(
                ui,
                if f.filter == Filter::New {
                    "You’re caught up"
                } else {
                    "Share something to get started"
                },
            );
            body(
                ui,
                "Right-click a song, album or playlist and choose Share with Friends.",
            );
            if f.owner() == Some(f.me()) && f.members.len() == 1 && small(ui, "Add Friends") {
                self.friends_action(A::Page(Page::Settings));
            }
        }
    }

    fn friend_thread(&mut self, ui: &mut Ui, f: &Friends, id: &str) {
        let Some(entry) = f.entries.get(id) else {
            return;
        };
        let Some(m) = &entry.post.music else { return };
        muted(
            ui,
            &format!(
                "{} shared a {}  ·  {}",
                f.name(&entry.did),
                m.kind.label().to_lowercase(),
                when(entry.post.time)
            ),
        );
        let start = ui.next_pos();
        heading(ui, &m.title);
        muted(ui, &summary(m));
        let area = rect(
            start.x,
            start.y,
            ui.available_width(),
            ui.next_pos().y - start.y,
        );
        let hit = ui.interact(ui.make_id(("friend-music", id)), area, Sense::Hover);
        self.share_context(ui, &hit, || A::Share(m.clone()));
        if !entry.post.note.is_empty() {
            body(ui, &entry.post.note);
        }
        ui.horizontal(|ui| {
            if !m.songs.is_empty()
                && ui.add_enabled(!f.matching, |ui| {
                    ui.add(Button::new("Play").icon(Icon::Play).small().prominent())
                        .clicked()
                })
            {
                self.friends_action(A::Listen(true));
            }
            if let Some(key) = &m.catalog {
                if small(ui, &format!("Open {}", m.kind.label())) {
                    self.friends_action(A::Open(m.kind, key.clone()));
                }
            } else if m.kind != Kind::Song
                && f.tracks.is_empty()
                && !f.matching
                && small(ui, "Match Tracks")
            {
                self.friends_action(A::Listen(false));
            }
            if (m.kind != Kind::Playlist || m.catalog.is_some()) && small(ui, "Search") {
                self.friends_action(A::Search(format!("{} {}", m.title, m.by)));
            }
        });
        if f.matching {
            muted(ui, "Matching songs in your library and Apple Music…");
        }
        if !f.tracks.is_empty() {
            muted(
                ui,
                &format!("Matched {} of {} songs", f.tracks.len(), m.songs.len()),
            );
            if small(ui, "Save as Playlist…") {
                self.friends_action(A::Save);
            }
        }
        if !m.songs.is_empty() && m.kind != Kind::Song {
            let width = ui.available_width();
            MenuButton::new("Track list")
                .chevron()
                .menu_width(width.min(450.))
                .show(ui, |ui| {
                    ScrollArea::new()
                        .id("shared-tracks")
                        .max_height(260.)
                        .show(ui, |ui| {
                            for (i, s) in m.songs.iter().enumerate() {
                                let line = format!("{}. {} — {}", i + 1, s.title, s.artist);
                                let line = widgets::fitted(&line, ui.available_width() - 26., 14.);
                                if ui.add(MenuItem::new(&line)).clicked() {
                                    self.friends_action(A::Search(format!(
                                        "{} {}",
                                        s.title, s.artist
                                    )));
                                }
                            }
                        });
                });
            muted(
                ui,
                "Matching sends track titles and artists to Apple Music if connected.",
            );
        }
        ui.space(10.);
        widgets::divider(ui);
        let comments = f.comments.get(id).map_or(&[][..], Vec::as_slice);
        heading(ui, &format!("Comments  ·  {}", comments.len()));
        for key in comments {
            let e = &f.entries[key];
            ui.scope_id(ui.make_id(("comment", key)), |ui| {
                ui.space(4.);
                let user = f.name(&e.did);
                let date = when(e.post.time);
                let at = format!("{user}  ·  {date}");
                ui.styled_text(
                    &at,
                    TextStyle::new(14.)
                        .weight(Weight::Medium)
                        .wrap(ui.available_width()),
                    ui.ctx.theme.accent,
                );
                let parent = e
                    .post
                    .parent
                    .as_ref()
                    .and_then(|key| f.entries.get(key))
                    .filter(|p| p.post.thread.as_deref() == Some(id));
                if let Some(p) = parent {
                    muted(
                        ui,
                        &format!(
                            "↳ {}   “{}”",
                            f.name(&p.did),
                            widgets::fitted(
                                &text_line(&p.post.note),
                                ui.available_width() * 0.6,
                                13.
                            )
                        ),
                    );
                }
                body(ui, &e.post.note);
                if form::link(ui, "Reply") {
                    self.friends_action(A::Parent(Some(key.clone())));
                }
                widgets::divider(ui);
            });
        }
        if let Some(p) = f.parent.as_ref().and_then(|key| f.entries.get(key)) {
            muted(ui, &format!("Replying to {}", f.name(&p.did)));
            if form::link(ui, "Cancel reply") {
                self.friends_action(A::Parent(None));
            }
        }
        self.friend_editor(ui, f, false);
    }
}
fn text_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
#[tokio::test]
#[ignore = "GPU preview using synthetic posts"]
async fn friends_preview() {
    use crate::glass::preview_tests::{preview_app, save_preview, services};
    use rust_glass::{headless::Headless, prelude::*};
    let services = services().await;
    for (w, h) in [(1180, 900), (390, 844)] {
        let mut app = preview_app(services.clone());
        let mut host = Headless::new(w, h, 1.).unwrap();
        host.ctx.set_accessibility(true);
        app.setup(&mut host.ctx);
        let dir = tempfile::tempdir().unwrap();
        for name in ["start", "inbox", "thread", "settings", "compose"] {
            {
                let mut state = app.app.lock();
                state.screen = crate::Screen::Friends;
                state.dark = w > 400;
                state.friends = crate::friends::tests::sample(dir.path(), name);
            }
            host.settle(&mut app, 0.45);
            save_preview(&host, w, h, &format!("friends-{w}-{name}"));
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
#[tokio::test]
async fn right_click_shares_the_target_without_playing_or_posting() {
    use crate::glass::preview_tests::{filed_playlists, preview_app, services, track};
    use crate::Screen;
    use rust_glass::{headless::Headless, input::Event, App as _};

    let services = services().await;
    for (screen, label, sidebar, kind) in [
        (Screen::Songs, track(1).title, false, Kind::Song),
        (Screen::Albums, "Second album".into(), false, Kind::Album),
        (
            Screen::Playlists,
            "Test playlist".into(),
            false,
            Kind::Playlist,
        ),
        (Screen::Songs, "Test playlist".into(), true, Kind::Playlist),
        (
            Screen::Album("42".into()),
            "Cover".into(),
            false,
            Kind::Album,
        ),
    ] {
        let mut app = preview_app(services.clone());
        let (tx, mut messages) = tokio::sync::mpsc::unbounded_channel();
        app.input = tx;
        {
            let mut state = app.app.lock();
            state.trust_library();
            state.screen = screen;
            state.collapsed_sections.clear();
            state.playlists = filed_playlists().0;
            state.playlists[0].name = "Test playlist".into();
            state.playlists[0].id = am_core::Id::new("pl.example");
            state.playlists[0].library_year = Some(2026);
            state.library.albums[1].id = am_core::Id::new("42");
            state.library.albums[1].title = "Second album".into();
            state.detail_title = "Cover".into();
            state.detail_tracks = state.library.tracks.clone().into();
            state.detail_loading = false;
        }
        let mut host = Headless::new(1150, 1120, 1.).unwrap();
        host.ctx.set_accessibility(true);
        app.setup(&mut host.ctx);
        host.settle(&mut app, 0.45);
        let at = if label == "Cover" {
            vec2(700., 125.)
        } else {
            host.ctx
                .access_nodes()
                .iter()
                .find(|n| n.label == label && (n.rect.min.x < 240.) == sidebar)
                .unwrap_or_else(|| panic!("missing {label}, sidebar {sidebar}"))
                .rect
                .center()
        };
        host.step(&mut app, 1. / 60., &[Event::PointerMoved(at)]);
        host.step(&mut app, 1. / 60., &[Event::SecondaryDown]);
        host.settle(&mut app, 0.4);
        let item = host
            .ctx
            .access_nodes()
            .iter()
            .find(|n| n.label == "Share with Friends…")
            .unwrap_or_else(|| panic!("missing action for {label}, sidebar {sidebar}"))
            .rect
            .center();
        for event in [
            Event::PointerMoved(item),
            Event::PointerDown,
            Event::PointerUp,
        ] {
            host.step(&mut app, 1. / 60., &[event]);
        }
        let mut drafts = Vec::new();
        while let Ok(m) = messages.try_recv() {
            match m {
                Message::Friends(a) => match *a {
                    A::Share(music) => drafts.push(music),
                    _ => panic!("unexpected Friends action"),
                },
                Message::PlayTracks { .. }
                | Message::PlayTrack(_)
                | Message::OpenPlaylist(_)
                | Message::OpenAlbum(_) => panic!("right click leaked to main action"),
                _ => {}
            }
        }
        assert_eq!(drafts.len(), 1, "{label}, sidebar {sidebar}");
        assert_eq!(drafts[0].title, label);
        assert_eq!(drafts[0].kind, kind);
    }
    services.engine.shutdown();
}
