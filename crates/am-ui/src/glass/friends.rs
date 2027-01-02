//! Private group queue and conversation pages.
mod group;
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
impl GlassApp {
    fn friends_action(&self, a: A) {
        self.send(Message::Friends(Box::new(a)));
    }

    fn friend_avatar(&self, ui: &mut Ui, face: Rect, f: &Friends, did: &str) {
        if !face.intersects(&ui.clip) {
            return;
        }
        if f.wants_avatar(did) {
            self.friends_action(A::Avatar(did.to_owned()));
        }
        if let Some(image) = self.artwork(f.avatar(did)) {
            ui.painter().image(
                face,
                Corner::Capsule,
                image,
                rect(0., 0., 1., 1.),
                Color::WHITE,
            );
        } else {
            social::avatar(ui, face, short(&f.name(did)));
        }
    }

    /// Keep the whole cover clickable, including the sender's picture.
    pub(super) fn player_friend(&self, ui: &mut Ui, app: &App, art: Rect) {
        let Some(did) = app.playing_friend() else {
            return;
        };
        let size = (art.width() * 0.4).round().clamp(16., 36.);
        let inset = if art.width() > 100. { 10. } else { 1. };
        let face =
            Rect::from_center_size(art.max - Vec2::splat(size * 0.5 + inset), Vec2::splat(size));
        ui.painter()
            .fill(face.expand(1.5), Corner::Capsule, Color::WHITE);
        self.friend_avatar(ui, face, &app.friends, did);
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
        if !mac() {
            widgets::page_title(ui, "Friends", None, app.dark);
            body(ui, "Private sharing is available in the macOS build.");
            return;
        }
        // A pending share can lead here before the listener joins a group.
        if f.page != Page::Compose || (!f.connected() && f.draft.is_some()) {
            let width = social::page_width(ui);
            ui.vertical(width, |ui| {
                ui.spacing = 0.0;
                match &f.page {
                    Page::Inbox if f.connected() => self.friend_inbox(ui, app),
                    Page::Thread(id) if f.connected() => self.friend_thread(ui, app, id),
                    _ => self.group_settings(ui, f),
                }
            });
            return;
        }
        let width = ui.available_width().min(super::settings::PAGE);
        ui.vertical(width, |ui| {
            if f.connected()
                && ui
                    .add(Button::new("Friends").icon(Icon::ChevronLeft).plain())
                    .clicked()
            {
                self.friends_action(A::Page(Page::Inbox));
            }
            widgets::page_title(ui, "Share with Friends", None, app.dark);
            if let Some(op) = f.busy {
                muted(ui, op.label());
            }
            if !f.error.is_empty() {
                body(ui, &f.error);
                ui.space(6.);
            }
            if f.draft.is_none() {
                if f.preparing {
                    muted(ui, "Preparing your share…");
                }
                if form::link(ui, "Cancel") {
                    self.friends_action(A::Discard);
                }
                return;
            }
            self.friend_compose(ui, f);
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

    /// Apply the page limit after ordering and filtering the conversations.
    fn friend_feed(&mut self, ui: &mut Ui, app: &App) {
        let f = &app.friends;
        let p = social::palette(ui);
        let (mut shown, mut more) = (0, false);
        for id in f.inbox_threads() {
            let new = f.unread.contains(id);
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
        self.friend_avatar(ui, face, f, &e.did);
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

    /// Use local or matched credits first. A post may carry just names. Only
    /// follow a link at the listener's request, never on behalf of a sender.
    fn friend_credits(&self, ui: &mut Ui, f: &Friends, id: &str, m: &Music, area: Rect) -> bool {
        let p = social::palette(ui);
        let key = ui.make_id(("friend-credits", id));
        if let (Kind::Song, [song]) = (m.kind, m.songs.as_slice()) {
            let track = f.matched_songs.get(id);
            let artist = if song.artist.is_empty() {
                &m.by
            } else {
                &song.artist
            };
            let artist = track
                .map(|t| &t.artist)
                .filter(|x| !x.is_empty())
                .unwrap_or(artist);
            let album = track
                .map(|t| &t.album)
                .filter(|x| !x.is_empty())
                .unwrap_or(&song.album);
            if let Some(credit) = widgets::credits(ui, key, area, artist, album, 14., p.soft) {
                if let Some(t) = track {
                    self.open_credit(t, credit);
                } else {
                    self.shared_credit(
                        credit,
                        artist,
                        album,
                        song.catalog.as_ref().or(m.catalog.as_ref()),
                    );
                }
                return true;
            }
        } else if m.kind == Kind::Album && !m.by.is_empty() {
            if widgets::credits(ui, key, area, &m.by, "", 14., p.soft).is_some() {
                self.send(Message::FindCredit {
                    artist: m.by.clone(),
                    album: None,
                });
                return true;
            }
        } else {
            social::put(
                ui,
                area.min,
                &summary(m),
                TextStyle::new(14.).truncate(area.width()),
                p.soft,
            );
        }
        false
    }

    fn shared_credit(
        &self,
        credit: widgets::Credit,
        artist: &str,
        album: &str,
        song: Option<&String>,
    ) {
        self.send(match (credit, song) {
            (widgets::Credit::Artist, Some(id)) => Message::OpenTrackArtist {
                id: id.clone(),
                name: artist.into(),
            },
            (widgets::Credit::Album, Some(id)) => Message::OpenTrackAlbum(id.clone()),
            (_, None) => Message::FindCredit {
                artist: artist.into(),
                album: (credit == widgets::Credit::Album).then(|| album.into()),
            },
        });
    }

    /// A group reaction is independent of the heart in the music player.
    fn friend_heart(&self, ui: &mut Ui, f: &Friends, id: &str, at: Vec2, width: f32) -> bool {
        let p = social::palette(ui);
        let active = f.hearted(id);
        let pending = f.sending_heart(id);
        let people = f
            .heart_writers(id)
            .map(|did| who(f, did))
            .collect::<Vec<_>>();
        let key = ui.make_id(("friend-heart", id));
        let label = if active {
            "Remove heart"
        } else {
            "Heart this share"
        };
        let empty = !pending && people.is_empty();
        let area = rect(at.x - 5., at.y, if empty { 62. } else { 30. }, 30.);
        let hit = ui.add_enabled(f.busy.is_none(), |ui| {
            social::hit(ui, key, area, label, Corner::Capsule)
        });
        let icon = vec2(at.x + 10., area.center().y);
        let color = if active != pending {
            crate::theme::colors::FAVOURITE
        } else if hit.hovered {
            p.ink
        } else {
            p.soft
        };
        if hit.hovered {
            ui.painter().fill(area, Corner::Capsule, p.wash);
            tooltip(ui.ctx, key, area, label);
        }
        ui.painter().icon(icon, 16., Icon::Heart, color);
        let status = if pending {
            if active {
                "Removing heart…"
            } else {
                "Sending heart…"
            }
            .to_string()
        } else if people.is_empty() {
            "Like".to_owned()
        } else {
            format!("{}  ·  {}", people.len(), people.join(", "))
        };
        if !status.is_empty() && width > 50. {
            let text = ui.layout_text(&status, &TextStyle::new(13.).truncate(width - 30.));
            let pos = vec2(at.x + 28., icon.y - text.size.y * 0.5);
            ui.painter().text(pos, &text, p.soft);
            if !empty {
                let list = ui.interact(
                    key.with("people"),
                    Rect::from_min_size(pos, text.size),
                    Sense::Hover,
                );
                if list.hovered {
                    tooltip(ui.ctx, list.id, list.rect, &status);
                }
            }
        }
        if hit.clicked {
            self.friends_action(A::Heart(id.to_owned()));
        }
        hit.clicked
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
        let stacked = lead || quote.is_none() || m.kind == Kind::Song;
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
            + if last.is_some() { 26.0 } else { 0.0 }
            + 34.;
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
        let credits = if stacked {
            y += title.size.y + 2.;
            let credits = rect(x, y, room, 18.);
            y += 18.;
            credits
        } else {
            let offset = title.size.x + 10.;
            let credits = rect(x + offset, y, (room - offset).max(1.), 18.);
            y += title.size.y;
            credits
        };
        let followed = self.friend_credits(ui, f, id, m, credits);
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
            y += 18.;
        }
        let reacted = self.friend_heart(ui, f, id, vec2(x, y + 4.), room);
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
        if response.clicked && !started && !reacted && !followed {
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
            self.friend_avatar(ui, face, f, &member.did);
            let role = member_role(f, &member.did);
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

    fn friend_bar(&self, ui: &mut Ui) -> social::Trailing {
        let p = social::palette(ui);
        let width = ui.available_width();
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
        social::Trailing {
            x: bar.max.x,
            y: middle,
            gap: 10.0,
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
        let mut trailing = self.friend_bar(ui);
        if let Some(index) = f.threads.iter().position(|thread| thread == id) {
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
        if let Some(op) = f.busy.filter(|op| *op != Op::Heart) {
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
        let narrow = room < 390.;
        let actions_x = if narrow {
            ui.next_pos().x
        } else {
            ui.next_pos().x + side + 28.
        };
        let words = 22.0
            + quote.as_ref().map_or(0.0, |quote| 14.0 + quote.size.y)
            + 14.0
            + title.size.y
            + 20.0
            + 14.0;
        let buttons = social::PILL + 38.;
        let height = if narrow {
            words.max(side + 14.) + buttons
        } else {
            (words + buttons).max(side)
        };
        let area = ui.allocate(vec2(width, height));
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
        self.friend_credits(ui, f, id, m, rect(x, y, room, 18.));
        y += 18.0 + 14.0;

        // One thing stands out: playing it when the songs came with it, else
        // opening it where it lives.
        if narrow {
            y = y.max(cover.max.y + 14.);
        }
        let mut at = vec2(actions_x, y);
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
        self.friend_heart(
            ui,
            f,
            id,
            vec2(actions_x, y + social::PILL + 8.),
            area.max.x - actions_x,
        );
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
                let area = rect(x + name.size.x + 10., middle - 8., rest, 18.);
                let matched = f.tracks.iter().find(|t| song.matches(t));
                let album = matched.map_or(song.album.as_str(), |t| &t.album);
                if let Some(credit) =
                    widgets::credits(ui, key, area, &song.artist, album, 13., p.soft)
                {
                    if let Some(t) = matched {
                        self.open_credit(t, credit);
                    } else {
                        self.shared_credit(credit, &song.artist, album, song.catalog.as_ref());
                    }
                    continue;
                }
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
            self.friend_avatar(ui, face, f, &e.did);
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
        // A multiline TextEdit inserts Return before reporting its focus.
        // Withhold only plain Return for this field, leaving IME composition,
        // Shift–Return and all other controls alone.
        use rust_glass::input::Key;
        let input = &mut ui.ctx.input;
        let enter = input.preedit.is_none()
            && !ui.ctx.remote
            && input
                .keys
                .iter()
                .any(|(key, mods)| *key == Key::Enter && *mods == Default::default());
        let fresh = enter && input.key_once(Key::Enter);
        let original = enter.then(|| {
            let keys = input.keys.clone();
            input
                .keys
                .retain(|(key, mods)| *key != Key::Enter || *mods != Default::default());
            keys
        });
        let field = ui.add(
            TextEdit::new(&mut text)
                .hint(hint)
                .rows(2)
                .width(width)
                .flat(Corner::Radius(12.), fill),
        );
        if let Some(keys) = original.filter(|_| !field.focused) {
            ui.ctx.input.keys = keys;
        }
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
        if ready && (sent.clicked || (fresh && field.focused)) {
            self.friends_action(A::Request(Op::Post));
        }
        if field.focused && letters <= MAX_NOTE {
            ui.space(6.);
            muted(ui, "Return to send · Shift–Return for a new line");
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
fn member_role(f: &Friends, did: &str) -> &'static str {
    match (did == f.me(), Some(did) == f.owner()) {
        (true, true) => "You · Host",
        (true, false) => "You",
        (false, true) => "Host",
        (false, false) => "",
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
    use crate::glass::preview_tests::{cover_pixels, preview_app, save_preview, services};
    use rust_glass::{headless::Headless, input::Event, prelude::*};
    let services = services().await;
    PREVIEW.set(true);
    for (w, h) in [(1180, 900), (390, 844)] {
        let mut app = preview_app(services.clone());
        let mut host = Headless::new(w, h, 1.).unwrap();
        host.ctx.set_accessibility(true);
        app.setup(&mut host.ctx);
        let image = host.ctx.add_image(256, 256, cover_pixels());
        app.covers
            .insert("preview://cover/800/800".into(), image, None);
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "start",
            "server",
            "partial",
            "inbox",
            "one-new",
            "thread",
            "settings",
            "suggestions",
            "join",
            "member",
            "long",
            "remove",
            "added",
            "add-error",
            "compose",
        ] {
            {
                let mut state = app.app.lock();
                state.screen = crate::Screen::Friends;
                state.dark = w > 400;
                state.friends = crate::friends::tests::sample(dir.path(), name);
                for thread in state.friends.threads.clone() {
                    drop(state.update_friends(A::Cover(thread)));
                }
            }
            host.settle(&mut app, 0.45);
            save_preview(&host, w, h, &format!("friends-{w}-{name}"));
            if w == 390 && name == "one-new" {
                app.app.lock().screen = crate::Screen::Library;
                host.settle(&mut app, 0.45);
                host.step(&mut app, 1. / 60., &[Event::PointerMoved(vec2(160., 300.))]);
                host.step(&mut app, 1. / 60., &[Event::Scroll(vec2(0., -420.))]);
                host.settle(&mut app, 1.);
                save_preview(&host, w, h, "friends-390-library");
            }
            if name == "one-new" {
                let row = host
                    .ctx
                    .access_nodes()
                    .iter()
                    .find(|node| node.label == "Friends, 1 new")
                    .expect("Friends badge")
                    .rect;
                let at = vec2(row.max.x - if w == 390 { 36. } else { 18. }, row.center().y);
                let (tx, mut messages) = tokio::sync::mpsc::unbounded_channel();
                app.input = tx;
                for event in [
                    Event::PointerMoved(at),
                    Event::PointerDown,
                    Event::PointerUp,
                ] {
                    host.step(&mut app, 1. / 60., &[event]);
                }
                assert!(std::iter::from_fn(|| messages.try_recv().ok())
                    .any(|m| matches!(m, Message::Navigate(crate::Screen::Friends))));
            }
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
#[tokio::test]
#[ignore = "Preview with the public @bsky.app avatar and a synthetic post"]
async fn bluesky_player_preview() {
    use crate::glass::preview_tests::{cover_pixels, preview_app, save_preview, services, track};
    use rust_glass::{headless::Headless, App as _};
    let services = services().await;
    let dir = tempfile::tempdir().unwrap();
    let mut app = preview_app(services.clone());
    let did = "did:plc:z72i7hdynmk6r22z27h6tvur";
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    {
        let mut state = app.app.lock();
        state.screen = crate::Screen::Friends;
        let mut f = crate::friends::tests::sample(dir.path(), "thread");
        f.members[1].did = did.into();
        for entry in f.entries.values_mut().filter(|e| e.did == "bea") {
            entry.did = did.into();
        }
        let Page::Thread(id) = &f.page else {
            unreachable!()
        };
        f.entries.get_mut(id).unwrap().post.note = "Friends playback preview".into();
        state.friends = f;
        drop(state.update_friends(A::Matched(0, true, vec![track(1)])));
        assert_eq!(state.playing_friend(), Some(did));
        state.transport = am_audio::Transport::Playing;
        state.error = None;
        state.update_friends(A::Avatar(did.into())).spawn(tx);
    }
    let result = rx.recv().await.unwrap();
    let url = {
        let mut state = app.app.lock();
        drop(state.dispatch(result));
        state.friends.avatar(did).unwrap().sized(64)
    };
    let bytes = services
        .artwork_http
        .get(&url)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let face = image::load_from_memory(&bytes).unwrap().into_rgba8();
    for (w, h) in [(1180, 900), (390, 844)] {
        let mut host = Headless::new(w, h, 1.).unwrap();
        app.setup(&mut host.ctx);
        app.app.lock().dark = w > 400;
        let cover = host.ctx.add_image(256, 256, cover_pixels());
        let image = host
            .ctx
            .add_image(face.width(), face.height(), face.clone().into_raw());
        app.covers
            .insert("preview://cover/800/800".into(), cover, None);
        app.covers.insert(url.clone(), image, None);
        host.settle(&mut app, 0.7);
        save_preview(&host, w, h, &format!("friends-{w}-player"));
    }
    services.engine.shutdown();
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

#[cfg(all(test, target_os = "macos"))]
#[tokio::test]
async fn friend_controls_navigate_react_and_send_only_on_plain_return() {
    use crate::glass::preview_tests::{preview_app, services};
    use rust_glass::{
        headless::Headless,
        input::{Event, Key, Modifiers},
        App as _,
    };

    let services = services().await;
    let dir = tempfile::tempdir().unwrap();
    let mut app = preview_app(services.clone());
    let mut host = Headless::new(1180, 1100, 1.).unwrap();
    host.ctx.set_accessibility(true);
    app.setup(&mut host.ctx);
    {
        let mut state = app.app.lock();
        state.screen = crate::Screen::Friends;
        state.friends = crate::friends::tests::sample(dir.path(), "thread");
    }
    host.settle(&mut app, 0.5);
    let (tx, mut messages) = tokio::sync::mpsc::unbounded_channel();
    app.input = tx;
    let tap = |app: &mut GlassApp, host: &mut Headless, label: &str| {
        let point = host
            .ctx
            .access_nodes()
            .iter()
            .find(|node| node.label == label)
            .unwrap_or_else(|| panic!("Missing {label}"))
            .rect
            .center();
        for event in [
            Event::PointerMoved(point),
            Event::PointerDown,
            Event::PointerUp,
        ] {
            host.step(app, 1. / 60., &[event]);
        }
    };
    tap(&mut app, &mut host, "Studio Aurora");
    tap(&mut app, &mut host, "Chromatic Studies");
    tap(&mut app, &mut host, "Heart this share");
    tap(&mut app, &mut host, "Add a comment…");
    host.step(&mut app, 1. / 60., &[Event::Key(Key::Enter)]);
    let sent = std::iter::from_fn(|| messages.try_recv().ok()).collect::<Vec<_>>();
    assert!(sent.iter().any(
        |m| matches!(m, Message::FindCredit { artist, album:None } if artist=="Studio Aurora")
    ));
    assert!(sent.iter().any(
        |m| matches!(m, Message::FindCredit { album:Some(title),.. } if title=="Chromatic Studies")
    ));
    assert!(sent
        .iter()
        .any(|m| matches!(m, Message::Friends(a) if matches!(**a, A::Heart(_)))));
    assert!(!sent.iter().any(|m| matches!(m, Message::Friends(a) if matches!(**a,A::Request(_) | A::Listen(_) | A::Reply(_)))));
    app.app.lock().friends.reply = "Nice".into();
    host.step(
        &mut app,
        1. / 60.,
        &[
            Event::Modifiers(Modifiers {
                shift: true,
                ..Default::default()
            }),
            Event::Key(Key::Enter),
        ],
    );
    let shifted = std::iter::from_fn(|| messages.try_recv().ok()).collect::<Vec<_>>();
    assert!(shifted.iter().any(
        |m| matches!(m,Message::Friends(a) if matches!(&**a,A::Reply(t) if t.contains('\n')))
    ));
    assert!(!shifted
        .iter()
        .any(|m| matches!(m,Message::Friends(a) if matches!(**a,A::Request(_)))));
    host.step(
        &mut app,
        1. / 60.,
        &[
            Event::Modifiers(Modifiers::default()),
            Event::Key(Key::Enter),
        ],
    );
    host.step(&mut app, 1. / 60., &[Event::KeyRepeat(Key::Enter)]);
    let sent = std::iter::from_fn(|| messages.try_recv().ok()).collect::<Vec<_>>();
    assert_eq!(
        sent.iter()
            .filter(|m| matches!(m,Message::Friends(a) if matches!(**a,A::Request(Op::Post))))
            .count(),
        1
    );
    assert!(!sent
        .iter()
        .any(|m| matches!(m,Message::Friends(a) if matches!(**a,A::Reply(_)))));
    app.app.lock().friends = crate::friends::tests::sample(dir.path(), "suggestions");
    host.settle(&mut app, 0.45);
    tap(&mut app, &mut host, "Use @otter.example.org");
    let sent = std::iter::from_fn(|| messages.try_recv().ok()).collect::<Vec<_>>();
    assert!(sent.iter().any(|m| matches!(m,Message::Friends(a) if matches!(&**a,A::Handle(h) if h=="@otter.example.org"))));
    assert!(!sent
        .iter()
        .any(|m| matches!(m,Message::Friends(a) if matches!(**a,A::Request(Op::Add)))));
    services.engine.shutdown();
}
