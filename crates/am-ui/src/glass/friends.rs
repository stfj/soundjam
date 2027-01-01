//! Private group queue and conversation pages.
use super::{form, social, GlassApp};
use crate::{
    friends::{Action as A, Entry, Filter, Friends, Kind, Music, Op, Page, MAX_NOTE},
    widgets, App, Message,
};
use rust_glass::prelude::*;

#[cfg(test)]
thread_local! {
    /// Set by the preview, so the pages can be drawn and looked at on any
    /// computer.
    static PREVIEW: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Sharing goes through a helper that only the macOS build has.
fn mac() -> bool {
    #[cfg(test)]
    if PREVIEW.get() {
        return true;
    }
    cfg!(target_os = "macos")
}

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

/// The music title is the headline only when the sender left no note.
fn share_title_style(
    p: social::Palette,
    with_note: bool,
    size: f32,
    headline: Weight,
) -> (TextStyle, Color) {
    let style = TextStyle::new(size);
    if with_note {
        (style.weight(Weight::Medium), p.ink.lerp(p.soft, 0.55))
    } else {
        (style.weight(headline), p.ink)
    }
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
        // The inbox and a conversation are laid out like the other Social
        // pages. Signing in, the group and a share to send stay forms.
        let reading = matches!(f.page, Page::Inbox | Page::Thread(_));
        if mac() && f.connected() && reading {
            let width = social::page_width(ui);
            ui.vertical(width, |ui| {
                ui.spacing = 0.0;
                match &f.page {
                    Page::Thread(id) => self.friend_thread(ui, app, id),
                    _ => self.friend_inbox(ui, app),
                }
            });
            return;
        }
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
            if !mac() {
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
                Page::Compose => self.friend_compose(ui, f),
                _ => self.group_settings(ui, f),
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
            self.handle_field(ui, f, "Your Bluesky handle (optional)");
            muted(ui, "For an independent server, enter your full handle. Leave it blank to use Bluesky’s sign-in page.");
            let sign_in = if f.handle.trim().is_empty() {
                "Sign in with Bluesky"
            } else {
                "Sign in with this handle"
            };
            if primary(ui, sign_in, idle) {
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
                if let Some(result) = &f.add_result {
                    let ink = ui.surface.text_color();
                    let (line, color) = match result {
                        Ok(line) => (line, ink),
                        Err(line) => (line, crate::theme::colors::DANGER.lerp(ink, 0.3)),
                    };
                    ui.styled_text(
                        line,
                        TextStyle::new(14.)
                            .weight(Weight::Medium)
                            .wrap(ui.available_width()),
                        color,
                    );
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
                    if let Some(reason) = f.sync_problems.get(&m.did) {
                        muted(ui, reason);
                    }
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
        let field = ui.add_enabled(
            !matches!(f.busy, Some(Op::Login | Op::Add | Op::Join)),
            |ui| form::field(ui, title, &mut s, "name.bsky.social or name.com"),
        );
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

    fn friend_inbox(&mut self, ui: &mut Ui, app: &App) {
        let f = &app.friends;
        let p = social::palette(ui);
        let width = ui.available_width();
        let widths = social::with_rail(width, social::RAIL);
        let owner = f.name(f.owner().unwrap_or_default());
        let mut dateline = vec![(format!("{}’s group", short(&owner)), false)];
        if widths.len() == 1 {
            dateline.push((format!("{} members", f.members.len()), false));
        }
        match f.unread.len() {
            0 => {}
            new => dateline.push((format!("{new} new"), true)),
        }
        let status = match f.busy {
            Some(op) => op.label().to_owned(),
            None => f.status.clone(),
        };
        if !status.is_empty() {
            dateline.push((status, false));
        }
        let mut tools = social::masthead(ui, "Friends", &dateline, 170.0);
        if tools
            .link(ui, "friends-group", "Group settings", p.soft)
            .clicked
        {
            self.friends_action(A::Page(Page::Settings));
        }
        let sync = ui.add_enabled(f.busy.is_none(), |ui| {
            tools.refresh(ui, "friends-sync", "Sync now")
        });
        if sync.clicked {
            self.friends_action(A::Request(Op::Sync));
        }
        let (pressed, mut trailing) = social::tabs(
            ui,
            "friends-tab",
            &[
                social::Tab::new("All", f.filter == Filter::All),
                social::Tab::new("New", f.filter == Filter::New).count(f.unread.len(), true),
                social::Tab::new("Sent", f.filter == Filter::Sent),
            ],
        );
        if let Some(index) = pressed {
            self.friends_action(A::Filter([Filter::All, Filter::New, Filter::Sent][index]));
        }
        if !f.unread.is_empty()
            && trailing
                .link(ui, "friends-read", "Mark all read", p.soft)
                .clicked
        {
            self.friends_action(A::Read);
        }
        if f.draft.is_some()
            && trailing
                .link(ui, "friends-draft", "Continue share", p.ink)
                .clicked
        {
            self.friends_action(A::Page(Page::Compose));
        }
        if !f.error.is_empty() {
            ui.space(12.0);
            body(ui, &f.error);
        }
        if let Some((did, reason)) = f.sync_problems.first_key_value() {
            ui.space(12.);
            let line = if f.sync_problems.len() == 1 {
                format!("Couldn’t update posts from {}. {reason}", f.name(did))
            } else {
                format!(
                    "Couldn’t update posts from {} members. See Group settings for details.",
                    f.sync_problems.len()
                )
            };
            body(ui, &line);
        }
        social::columns(ui, "friends-inbox", &widths, social::GUTTER, |ui, index| {
            if index == 0 {
                self.friend_feed(ui, app);
            } else {
                ui.space(30.0);
                self.friend_members(ui, f);
            }
        });
    }

    /// What the group shared, the last one talked about first.
    fn friend_feed(&mut self, ui: &mut Ui, app: &App) {
        let f = &app.friends;
        let p = social::palette(ui);
        let (mut shown, mut more) = (0, false);
        for id in &f.threads {
            let e = &f.entries[id];
            let new = f.unread.contains(id);
            if (f.filter == Filter::Sent && e.did != f.me())
                || (f.filter == Filter::New && !new)
                || e.post.music.is_none()
            {
                continue;
            }
            if shown >= f.limit {
                more = true;
                break;
            }
            if shown > 0 {
                social::rule(ui, false);
            }
            // The first one, when it has not been read, is told at length.
            self.friend_letter(ui, app, id, shown == 0 && new);
            shown += 1;
        }
        if more {
            social::rule(ui, false);
            ui.space(16.0);
            let style = social::link_style();
            if social::link(ui, "friends-more", "Show more", style, p.soft, false).clicked {
                self.friends_action(A::More);
            }
        }
        if shown == 0 {
            ui.space(30.0);
            heading(
                ui,
                if f.filter == Filter::New {
                    "You’re caught up"
                } else {
                    "Share something to get started"
                },
            );
            ui.space(6.0);
            body(
                ui,
                "Right-click a song, album or playlist and choose Share with Friends.",
            );
            if f.owner() == Some(f.me()) && f.members.len() == 1 {
                ui.space(10.0);
                let style = social::link_style();
                if social::link(ui, "friends-add", "Add friends", style, p.ink, true).clicked {
                    self.friends_action(A::Page(Page::Settings));
                }
            }
        }
    }

    /// The cover of a share, or a plain tile with what it is until one is
    /// found. Asks for the cover the first time it comes into view.
    fn friend_cover(
        &mut self,
        ui: &mut Ui,
        app: &App,
        id: &str,
        m: &Music,
        area: Rect,
        large: bool,
    ) {
        let f = &app.friends;
        let visible = area.intersects(&ui.clip);
        if visible && f.wants_cover(id) {
            self.friends_action(A::Cover(id.to_owned()));
        }
        let art = f.cover(id);
        let image = if large {
            self.request_card_artwork(visible, art);
            self.large_artwork(art)
        } else {
            self.request_visible_artwork(visible, art);
            self.listed_artwork(art)
        };
        let radius = if area.width() > 120.0 { 10.0 } else { 8.0 };
        if image.is_some() {
            widgets::cover(ui, area, image, radius, app.dark);
            return;
        }
        let p = social::palette(ui);
        ui.painter().fill(area, radius, p.wash);
        let icon = match m.kind {
            Kind::Song => Icon::Music,
            Kind::Album => Icon::Layers,
            Kind::Playlist => Icon::MusicLibrary,
        };
        ui.painter()
            .icon(area.center(), area.width() * 0.3, icon, p.soft);
    }

    /// Who shared, what they did and when: the line over every share.
    fn friend_byline(&self, ui: &mut Ui, f: &Friends, e: &Entry, at: Vec2, room: f32, new: bool) {
        let p = social::palette(ui);
        let Some(m) = &e.post.music else { return };
        let face = rect(at.x, at.y, 20.0, 20.0);
        let name = f.name(&e.did);
        social::avatar(ui, face, short(&name));
        let middle = face.center().y;
        let mut x = face.max.x + 8.0;
        let who = ui.layout_text(
            &who(f, &e.did),
            &TextStyle::new(13.0).weight(Weight::Semibold),
        );
        ui.painter()
            .text(vec2(x, middle - who.size.y * 0.5), &who, p.ink);
        x += who.size.x + 6.0;
        let tag = new.then(|| ui.layout_text("NEW", &social::kicker_style()));
        let taken = tag.as_ref().map_or(0.0, |tag| tag.size.x + 24.0);
        let what = format!(
            "shared {} {}  ·  {}",
            if m.kind == Kind::Album { "an" } else { "a" },
            m.kind.label().to_lowercase(),
            stamp(e.post.time)
        );
        let rest = (at.x + room - taken - x).max(1.0);
        let what = ui.layout_text(&what, &TextStyle::new(13.0).truncate(rest));
        ui.painter()
            .text(vec2(x, middle - what.size.y * 0.5), &what, p.soft);
        if let Some(tag) = tag {
            let right = at.x + room - tag.size.x;
            ui.painter()
                .text(vec2(right, middle - tag.size.y * 0.5), &tag, p.accent);
            social::dot(ui, vec2(right - 9.0, middle));
        }
    }

    /// One share in the inbox: what the friend wrote is the headline, and what
    /// they shared stands under it.
    fn friend_letter(&mut self, ui: &mut Ui, app: &App, id: &str, lead: bool) {
        let f = &app.friends;
        let p = social::palette(ui);
        let e = &f.entries[id];
        let Some(m) = &e.post.music else { return };
        let new = f.unread.contains(id);
        let width = ui.available_width();
        let (side, gap, pad) = if lead {
            ((width * 0.32).clamp(96.0, 184.0), 28.0, 30.0)
        } else {
            (84.0, 20.0, 22.0)
        };
        let room = (width - side - gap).max(1.0);
        let note = text_line(&e.post.note);
        let quote = (!note.is_empty()).then(|| {
            let style = TextStyle::new(if lead { 26.0 } else { 19.0 });
            let lines = if lead { 4 } else { 3 };
            social::clamped(ui, &format!("“{note}”"), style, room, lines)
        });
        let stacked = lead || quote.is_none();
        let size = if !stacked {
            14.0
        } else if quote.is_some() {
            17.0
        } else {
            20.0
        };
        let (style, title_color) = share_title_style(p, quote.is_some(), size, Weight::Semibold);
        let title = ui.layout_text(
            &m.title,
            &style.truncate(if stacked { room } else { room * 0.55 }),
        );
        let comments = f.comments.get(id);
        let total = comments.map_or(0, Vec::len);
        let last = comments
            .and_then(|all| all.last())
            .and_then(|last| f.entries.get(last));
        let words = 20.0
            + quote.as_ref().map_or(0.0, |quote| 9.0 + quote.size.y)
            + 9.0
            + title.size.y
            + if stacked { 20.0 } else { 0.0 }
            + if last.is_some() { 26.0 } else { 0.0 };
        let area = ui.allocate(vec2(width, pad * 2.0 + words.max(side)));
        if !area.expand(200.0).intersects(&ui.clip) && !ui.ctx.accessibility() {
            return;
        }
        let key = ui.make_id(("friend-item", id));
        let spoken = format!("{} from {}, {total} comments", m.title, f.name(&e.did));
        let response = social::hit(ui, key, area, &spoken, 10.0);
        self.share_context(ui, &response, || A::Share(m.clone()));
        let cover = rect(area.min.x, area.min.y + pad, side, side);
        self.friend_cover(ui, app, id, m, cover, lead);
        let x = cover.max.x + gap;
        let mut y = area.min.y + pad;
        self.friend_byline(ui, f, e, vec2(x, y), room, new);
        y += 20.0;
        if let Some(quote) = &quote {
            y += 9.0;
            ui.painter().text(vec2(x, y), quote, p.ink);
            y += quote.size.y;
        }
        y += 9.0;
        ui.painter().text(vec2(x, y), &title, title_color);
        let about = about(m);
        if stacked {
            y += title.size.y + 2.0;
            let style = TextStyle::new(14.0).truncate(room);
            social::put(ui, vec2(x, y), &about, style, p.soft);
            y += 18.0;
        } else {
            let after = x + title.size.x;
            let style = TextStyle::new(14.0).truncate((room - title.size.x).max(1.0));
            social::put(ui, vec2(after, y), &format!("  ·  {about}"), style, p.soft);
            y += title.size.y;
        }
        if let Some(last) = last {
            y += 8.0;
            let count = if total == 1 {
                "1 reply".to_owned()
            } else {
                format!("{total} replies")
            };
            let style = TextStyle::new(13.0).weight(Weight::Semibold);
            let wide = social::put(ui, vec2(x, y), &count, style, p.ink).x;
            let line = format!("  ·  {}: {}", who(f, &last.did), text_line(&last.post.note));
            let style = TextStyle::new(13.0).truncate((room - wide).max(1.0));
            social::put(ui, vec2(x + wide, y), &line, style, p.soft);
        }
        // What was shared starts from the cover of the one told at length.
        let mut started = false;
        if lead {
            let center = cover.max - vec2(29.0, 29.0);
            let play = ui.make_id(("friend-play", id));
            let label = format!("Play {}", m.title);
            if social::round_at(ui, play, center, 38.0, Icon::Play, &label, true).clicked {
                started = true;
                match (&m.catalog, m.songs.is_empty()) {
                    (Some(catalog), true) => self.friends_action(A::Open(m.kind, catalog.clone())),
                    _ => {
                        self.friends_action(A::Page(Page::Thread(id.to_owned())));
                        self.friends_action(A::Listen(true));
                    }
                }
            }
        }
        if response.clicked && !started {
            self.friends_action(A::Page(Page::Thread(id.to_owned())));
        }
    }

    /// Who is in the group, beside what they shared.
    fn friend_members(&mut self, ui: &mut Ui, f: &Friends) {
        let p = social::palette(ui);
        let width = ui.available_width();
        let head = ui.allocate(vec2(width, 26.0));
        let title = format!("Members · {}", f.members.len());
        social::kicker(ui, head.min, &title, p.ink);
        social::rule(ui, true);
        for member in &f.members {
            let area = ui.allocate(vec2(width, 46.0));
            let face = rect(area.min.x, area.center().y - 13.0, 26.0, 26.0);
            let name = member.label();
            social::avatar(ui, face, short(&name));
            let role = match (member.did == f.me(), Some(member.did.as_str()) == f.owner()) {
                (true, true) => "You · Host",
                (true, false) => "You",
                (false, true) => "Host",
                (false, false) => "",
            };
            let role = ui.layout_text(role, &TextStyle::new(12.0));
            let middle = area.center().y;
            let right = area.max.x - role.size.x;
            ui.painter()
                .text(vec2(right, middle - role.size.y * 0.5), &role, p.soft);
            let x = face.max.x + 10.0;
            let style = TextStyle::new(14.0)
                .weight(Weight::Medium)
                .truncate((right - 8.0 - x).max(1.0));
            let handle = ui.layout_text(name.trim_start_matches('@'), &style);
            ui.painter()
                .text(vec2(x, middle - handle.size.y * 0.5), &handle, p.ink);
            social::rule(ui, false);
        }
        if f.owner() == Some(f.me()) {
            let area = ui.allocate(vec2(width, 46.0));
            let middle = area.center().y;
            ui.painter()
                .icon(vec2(area.min.x + 7.0, middle), 14.0, Icon::Plus, p.soft);
            let add = ui.make_id("friends-add-member");
            let at = vec2(area.min.x + 22.0, middle - 8.0);
            let style = social::link_style();
            if social::link_at(ui, add, at, "Add a friend", style, p.soft, false).clicked {
                self.friends_action(A::Page(Page::Settings));
            }
        }
    }

    fn friend_thread(&mut self, ui: &mut Ui, app: &App, id: &str) {
        let f = &app.friends;
        let p = social::palette(ui);
        let Some(entry) = f.entries.get(id) else {
            return;
        };
        let Some(m) = &entry.post.music else { return };
        let width = ui.available_width();
        // Back to the inbox at the left; the shares before and after at the right.
        let bar = ui.allocate(vec2(width, 40.0));
        let middle = bar.center().y;
        ui.painter().icon(
            vec2(bar.min.x + 5.0, middle),
            13.0,
            Icon::ChevronLeft,
            p.soft,
        );
        let back = ui.make_id("friend-back");
        let at = vec2(bar.min.x + 16.0, middle - 8.0);
        if social::link_at(ui, back, at, "Friends", social::link_style(), p.soft, false).clicked {
            self.friends_action(A::Page(Page::Inbox));
        }
        if let Some(index) = f.threads.iter().position(|thread| thread == id) {
            let mut trailing = social::Trailing {
                x: bar.max.x,
                y: middle,
                gap: 10.0,
            };
            let older = f.threads.get(index + 1);
            let newer = index.checked_sub(1).and_then(|newer| f.threads.get(newer));
            let next = ui.add_enabled(older.is_some(), |ui| {
                trailing.icon(ui, "friend-older", Icon::ChevronRight, "Older share")
            });
            let previous = ui.add_enabled(newer.is_some(), |ui| {
                trailing.icon(ui, "friend-newer", Icon::ChevronLeft, "Newer share")
            });
            let place = format!("{} of {}", index + 1, f.threads.len());
            trailing.text(ui, &place, p.soft);
            if let Some(to) = older
                .filter(|_| next.clicked)
                .or(newer.filter(|_| previous.clicked))
            {
                self.friends_action(A::Page(Page::Thread(to.clone())));
            }
        }
        social::rule(ui, true);
        if let Some(op) = f.busy {
            ui.space(12.0);
            muted(ui, op.label());
        }
        if !f.error.is_empty() {
            ui.space(12.0);
            body(ui, &f.error);
        }
        ui.space(32.0);
        let listed = m.kind != Kind::Song && !m.songs.is_empty();
        let widths = if listed {
            social::with_rail(width, 264.0)
        } else {
            vec![width.min(super::settings::PAGE)]
        };
        let beside = widths.len() == 2;
        social::columns(ui, "friend-thread", &widths, social::GUTTER, |ui, index| {
            if index == 1 {
                self.friend_tracks(ui, f, m);
                return;
            }
            self.friend_story(ui, app, id, entry, m);
            if listed && !beside {
                ui.space(28.0);
                self.friend_tracks(ui, f, m);
            }
            ui.space(32.0);
            self.friend_replies(ui, f, id);
        });
    }

    /// The share a conversation is about: the cover, what the friend wrote,
    /// what it is, and what can be done with it.
    fn friend_story(&mut self, ui: &mut Ui, app: &App, id: &str, entry: &Entry, m: &Music) {
        let f = &app.friends;
        let p = social::palette(ui);
        let width = ui.available_width();
        let side = (width * 0.3).clamp(96.0, 200.0);
        let room = (width - side - 28.0).max(1.0);
        let note = entry.post.note.trim();
        let quote = (!note.is_empty()).then(|| {
            let style = TextStyle::new(26.0);
            social::clamped(ui, &format!("“{note}”"), style, room, 8)
        });
        let (style, title_color) = share_title_style(p, quote.is_some(), 20.0, Weight::Bold);
        let title = social::clamped(ui, &m.title, style, room, 2);
        let words = 22.0
            + quote.as_ref().map_or(0.0, |quote| 14.0 + quote.size.y)
            + 14.0
            + title.size.y
            + 20.0
            + 14.0
            + social::PILL;
        let area = ui.allocate(vec2(width, words.max(side)));
        let cover = rect(area.min.x, area.min.y, side, side);
        let hover = ui.interact(ui.make_id(("friend-music", id)), cover, Sense::Hover);
        self.share_context(ui, &hover, || A::Share(m.clone()));
        self.friend_cover(ui, app, id, m, cover, true);
        let x = cover.max.x + 28.0;
        let mut y = area.min.y;
        self.friend_byline(ui, f, entry, vec2(x, y + 1.0), room, false);
        y += 22.0;
        if let Some(quote) = &quote {
            y += 14.0;
            ui.painter().text(vec2(x, y), quote, p.ink);
            y += quote.size.y;
        }
        y += 14.0;
        ui.painter().text(vec2(x, y), &title, title_color);
        y += title.size.y + 2.0;
        let style = TextStyle::new(14.0).truncate(room);
        social::put(ui, vec2(x, y), &about(m), style, p.soft);
        y += 18.0 + 14.0;

        // One thing stands out: playing it when the songs came with it, else
        // opening it where it lives.
        let mut at = vec2(x, y);
        let middle = y + social::PILL * 0.5;
        let key = ui.make_id(("friend-act", id));
        if !m.songs.is_empty() {
            let play = ui.add_enabled(!f.matching, |ui| {
                social::pill_at(ui, key.with("play"), at, "Play", Some(Icon::Play))
            });
            if play.clicked {
                self.friends_action(A::Listen(true));
            }
            at.x = play.rect.max.x + 18.0;
        } else if let Some(catalog) = &m.catalog {
            let label = format!("Open {}", m.kind.label().to_lowercase());
            let open = social::pill_at(ui, key.with("open"), at, &label, None);
            if open.clicked {
                self.friends_action(A::Open(m.kind, catalog.clone()));
            }
            at.x = open.rect.max.x + 18.0;
        }
        let style = social::link_style();
        let mut link = |ui: &mut Ui, name: &str, label: &str, strong: bool| {
            let color = if strong { p.ink } else { p.soft };
            let place = vec2(at.x, middle - 8.0);
            let response = social::link_at(ui, key.with(name), place, label, style, color, strong);
            at.x = response.rect.max.x + 14.0;
            response.clicked
        };
        if let Some(catalog) = m.catalog.as_ref().filter(|_| !m.songs.is_empty()) {
            let label = format!("Open {}", m.kind.label().to_lowercase());
            if link(ui, "open", &label, true) {
                self.friends_action(A::Open(m.kind, catalog.clone()));
            }
        } else if m.catalog.is_none()
            && m.kind != Kind::Song
            && f.tracks.is_empty()
            && !f.matching
            && link(ui, "match", "Match tracks", true)
        {
            self.friends_action(A::Listen(false));
        }
        if !f.tracks.is_empty() && link(ui, "save", "Save as playlist", false) {
            self.friends_action(A::Save);
        }
        if (m.kind != Kind::Playlist || m.catalog.is_some()) && link(ui, "search", "Search", false)
        {
            self.friends_action(A::Search(format!("{} {}", m.title, m.by)));
        }
        if f.matching {
            ui.space(12.0);
            muted(ui, "Matching songs in your library and Apple Music…");
        }
    }

    /// The songs of an album or a playlist that came with its share.
    fn friend_tracks(&mut self, ui: &mut Ui, f: &Friends, m: &Music) {
        let p = social::palette(ui);
        let width = ui.available_width();
        let head = ui.allocate(vec2(width, 26.0));
        social::kicker(ui, head.min, "Tracks", p.ink);
        if !f.tracks.is_empty() {
            let found = format!("{} of {} matched", f.tracks.len(), m.songs.len());
            let found = ui.layout_text(&found, &TextStyle::new(12.0));
            let at = vec2(head.max.x - found.size.x, head.min.y - 1.0);
            ui.painter().text(at, &found, p.soft);
        }
        social::rule(ui, true);
        let all = ui.make_id("friend-tracks-all");
        let whole: bool = ui.ctx.get(all);
        let shown = if whole { m.songs.len() } else { 12 };
        for (index, song) in m.songs.iter().take(shown).enumerate() {
            if index > 0 {
                social::rule(ui, false);
            }
            let area = ui.allocate(vec2(width, 38.0));
            if !area.expand(80.0).intersects(&ui.clip) && !ui.ctx.accessibility() {
                continue;
            }
            let key = ui.make_id(("friend-track", index));
            let spoken = format!("{}. {} — {}", index + 1, song.title, song.artist);
            let response = social::hit(ui, key, area, &spoken, 6.0);
            if response.hovered {
                ui.painter().fill(area, 6.0, p.wash);
            }
            let middle = area.center().y;
            let number = ui.layout_text(&(index + 1).to_string(), &TextStyle::new(13.0));
            let at = vec2(
                area.min.x + 18.0 - number.size.x,
                middle - number.size.y * 0.5,
            );
            ui.painter().text(at, &number, p.soft);
            let x = area.min.x + 30.0;
            let room = (area.max.x - x).max(1.0);
            let name = ui.layout_text(&song.title, &TextStyle::new(14.0).truncate(room));
            ui.painter()
                .text(vec2(x, middle - name.size.y * 0.5), &name, p.ink);
            // Whoever sings it, when that is not who the whole is by.
            let rest = room - name.size.x - 10.0;
            if rest > 40.0 && !song.artist.is_empty() && song.artist != m.by {
                let by = ui.layout_text(&song.artist, &TextStyle::new(13.0).truncate(rest));
                let at = vec2(x + name.size.x + 10.0, middle - by.size.y * 0.5);
                ui.painter().text(at, &by, p.soft);
            }
            if response.clicked {
                self.friends_action(A::Search(format!("{} {}", song.title, song.artist)));
            }
        }
        if m.songs.len() > shown {
            ui.space(10.0);
            let label = format!("Show all {}", m.songs.len());
            let style = social::link_style();
            if social::link(ui, "friend-tracks-more", &label, style, p.soft, false).clicked {
                ui.ctx.set(all, true);
            }
        }
        ui.space(12.0);
        muted(
            ui,
            "Matching sends track titles and artists to Apple Music if connected.",
        );
    }

    /// What the group answered, and the field that answers.
    fn friend_replies(&mut self, ui: &mut Ui, f: &Friends, id: &str) {
        let p = social::palette(ui);
        let comments = f.comments.get(id).map_or(&[][..], Vec::as_slice);
        if !comments.is_empty() {
            let title = if comments.len() == 1 {
                "1 reply".to_owned()
            } else {
                format!("{} replies", comments.len())
            };
            social::section(ui, &title);
        }
        for key in comments {
            let e = &f.entries[key];
            let parent = e
                .post
                .parent
                .as_ref()
                .and_then(|parent| f.entries.get(parent))
                .filter(|parent| parent.post.thread.as_deref() == Some(id));
            social::rule(ui, false);
            // An answer to an answer stands in from the edge.
            let indent = if parent.is_some() { 40.0 } else { 0.0 };
            let width = ui.available_width();
            let room = (width - indent - 40.0).max(1.0);
            let said = ui.layout_text(&e.post.note, &TextStyle::new(15.0).wrap(room));
            let area = ui.allocate(vec2(width, 14.0 + 18.0 + 4.0 + said.size.y + 26.0 + 10.0));
            if !area.expand(80.0).intersects(&ui.clip) && !ui.ctx.accessibility() {
                continue;
            }
            let face = rect(area.min.x + indent, area.min.y + 14.0, 28.0, 28.0);
            let name = f.name(&e.did);
            social::avatar(ui, face, short(&name));
            let x = face.max.x + 12.0;
            let mut y = area.min.y + 14.0;
            let style = TextStyle::new(13.0).weight(Weight::Semibold);
            let wide = social::put(ui, vec2(x, y), &who(f, &e.did), style, p.ink).x;
            let mut line = format!("  ·  {}", stamp(e.post.time));
            if let Some(parent) = parent {
                line.push_str(&format!("  ·  replying to {}", who(f, &parent.did)));
            }
            let style = TextStyle::new(13.0).truncate((room - wide).max(1.0));
            social::put(ui, vec2(x + wide, y), &line, style, p.soft);
            y += 22.0;
            ui.painter().text(vec2(x, y), &said, p.ink);
            y += said.size.y + 8.0;
            let reply = ui.make_id(("friend-reply", key));
            let style = social::link_style();
            if social::link_at(ui, reply, vec2(x, y), "Reply", style, p.soft, false).clicked {
                self.friends_action(A::Parent(Some(key.clone())));
            }
        }
        if !comments.is_empty() {
            social::rule(ui, false);
        }
        ui.space(20.0);
        if let Some(parent) = f.parent.as_ref().and_then(|key| f.entries.get(key)) {
            let area = ui.allocate(vec2(ui.available_width(), 24.0));
            let words = format!("Replying to {}", who(f, &parent.did));
            let wide = social::put(ui, area.min, &words, TextStyle::new(13.0), p.soft).x;
            let cancel = ui.make_id("friend-reply-cancel");
            let at = area.min + vec2(wide + 10.0, 0.0);
            let style = social::link_style();
            if social::link_at(ui, cancel, at, "Cancel", style, p.ink, false).clicked {
                self.friends_action(A::Parent(None));
            }
        }
        self.friend_answer(ui, f);
    }

    /// The field a reply is written in, with the button that sends it at its
    /// side.
    fn friend_answer(&mut self, ui: &mut Ui, f: &Friends) {
        let mut text = f.reply.clone();
        let hint = if f.parent.is_some() {
            "Write a reply…"
        } else {
            "Add a comment…"
        };
        let fill = ui.surface.text_color().alpha(0.08);
        let width = (ui.available_width() - 46.0).max(1.0);
        let field = ui.add(
            TextEdit::new(&mut text)
                .hint(hint)
                .rows(2)
                .width(width)
                .flat(Corner::Radius(12.), fill),
        );
        self.text_editing |= field.focused;
        if field.changed() {
            self.friends_action(A::Reply(text.clone()));
        }
        let letters = text.chars().count();
        let ready = letters <= MAX_NOTE && !text.trim().is_empty() && f.busy.is_none();
        let center = vec2(field.rect.max.x + 12.0 + 17.0, field.rect.max.y - 17.0);
        let send = ui.make_id("friend-send");
        let label = if f.parent.is_some() {
            "Send Reply"
        } else {
            "Comment"
        };
        let sent = ui.add_enabled(ready, |ui| {
            social::round_at(ui, send, center, 34.0, Icon::ArrowUp, label, true)
        });
        if sent.clicked {
            self.friends_action(A::Request(Op::Post));
        }
        if letters > MAX_NOTE {
            ui.space(6.0);
            muted(
                ui,
                &format!("Shorten your note by {} characters.", letters - MAX_NOTE),
            );
        }
    }
}
fn text_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A handle as friends say it: without the sign, nor the ending most of them
/// share.
fn short(name: &str) -> &str {
    let name = name.trim_start_matches('@');
    name.strip_suffix(".bsky.social").unwrap_or(name)
}

/// Who wrote something, as the reader would say it.
fn who(f: &Friends, did: &str) -> String {
    if did == f.me() {
        "You".into()
    } else {
        short(&f.name(did)).to_owned()
    }
}

/// What a share is and who it is by, for the line under its title.
fn about(m: &Music) -> String {
    let mut about = m.kind.label().to_owned();
    if !m.by.is_empty() {
        about.push_str(&format!("  ·  {}", m.by));
    }
    if m.songs.len() > 1 {
        about.push_str(&format!("  ·  {} tracks", m.songs.len()));
    }
    about
}

/// When something was written: the hour of today and yesterday, the day of
/// anything older.
fn stamp(time: i64) -> String {
    let Some(time) = chrono::DateTime::from_timestamp_millis(time) else {
        return String::new();
    };
    let time = time.with_timezone(&chrono::Local);
    let day = social::day(time.date_naive());
    if matches!(day.as_str(), "Today" | "Yesterday") {
        format!("{day}, {}", time.format("%-I:%M %p"))
    } else {
        day
    }
}

#[cfg(test)]
#[tokio::test]
#[ignore = "GPU preview using synthetic posts"]
async fn friends_preview() {
    use crate::glass::preview_tests::{preview_app, save_preview, services};
    use rust_glass::{headless::Headless, prelude::*};
    let services = services().await;
    PREVIEW.set(true);
    for (w, h) in [(1180, 900), (390, 844)] {
        let mut app = preview_app(services.clone());
        let mut host = Headless::new(w, h, 1.).unwrap();
        host.ctx.set_accessibility(true);
        app.setup(&mut host.ctx);
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "start",
            "server",
            "partial",
            "inbox",
            "thread",
            "settings",
            "added",
            "add-error",
            "compose",
        ] {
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
