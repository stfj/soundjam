//! Releases by the artists followed. What has not been seen yet opens the
//! page; the rest is a calendar, month by month.
use super::{form, social, GlassApp};
use crate::{
    following::{Action, Following, Notice, Tab},
    widgets, App, Message,
};
use chrono::Datelike;
use rust_glass::{input::Key, prelude::*};

/// How many new releases open the page: one large, the others beside it.
const ABOVE: usize = 4;
/// Between two artists in the grid.
const BETWEEN: f32 = 24.0;

/// Whether the search for an artist to follow is open. The plus of either tab
/// opens it, so it is kept with the window and not with the page.
fn adding() -> Id {
    Id::new("following-adding")
}

fn caption(ui: &mut Ui, text: &str) {
    ui.styled_text(
        text,
        TextStyle::new(13.).wrap(ui.available_width()),
        ui.surface.secondary_color(),
    );
}

/// The title of a release without what Apple adds to it, and what that says
/// the release is.
fn kind(title: &str) -> (&str, &'static str) {
    for (ending, what) in [
        (" - EP", "EP"),
        (" – EP", "EP"),
        (" - Single", "Single"),
        (" – Single", "Single"),
    ] {
        if let Some(title) = title.strip_suffix(ending) {
            return (title, what);
        }
    }
    (title, "Album")
}

/// What a screen reader says of a release.
fn spoken(notice: &Notice) -> String {
    let r = &notice.release;
    let news = if notice.unread { "New, " } else { "" };
    format!("{news}{}, {} by {}", social::day(r.date), r.title, r.artist)
}

impl GlassApp {
    fn follow(&self, action: Action) {
        self.send(Message::Following(action));
    }

    pub(super) fn draw_following(&mut self, ui: &mut Ui, app: &App) {
        let f = &app.following;
        let apple = app.services.apple.read().is_some();
        let width = social::page_width(ui);
        ui.vertical(width, |ui| {
            ui.spacing = 0.0;
            self.following_head(ui, f, apple);
            if !apple {
                ui.space(12.0);
                caption(
                    ui,
                    "Connect Apple Music to find artists and check for releases.",
                );
            }
            if !f.error.is_empty() {
                ui.space(12.0);
                caption(ui, &f.error);
            }
            if f.library.artists.is_empty() || f.tab == Tab::Artists {
                self.following_artists(ui, app, apple);
            } else {
                self.following_releases(ui, app);
            }
        });
    }

    /// The title, what there is to know at a glance, and the tabs.
    fn following_head(&mut self, ui: &mut Ui, f: &Following, apple: bool) {
        let p = social::palette(ui);
        let count = f.library.artists.len();
        let checking = apple && f.busy();
        let mut dateline = Vec::new();
        if count > 0 {
            let artists = if count == 1 {
                "1 artist".to_owned()
            } else {
                format!("{count} artists")
            };
            dateline.push((artists, false));
            match f.unread {
                0 => {}
                1 => dateline.push(("1 new release".to_owned(), true)),
                new => dateline.push((format!("{new} new releases"), true)),
            }
            if checking {
                dateline.push(("Checking…".to_owned(), false));
            } else if !f.failed.is_empty() {
                dateline.push(("Some artists couldn’t be checked".to_owned(), false));
            } else if !f.last_check.is_empty() {
                dateline.push((format!("Checked at {}", f.last_check), false));
            }
        }
        let tools_wide = if count > 0 { 28.0 } else { 0.0 };
        let mut tools = social::masthead(ui, "Following", &dateline, tools_wide);
        if count == 0 {
            return;
        }
        let check = ui.add_enabled(apple && !checking, |ui| {
            tools.refresh(ui, "following-check", "Check now")
        });
        if check.clicked {
            self.follow(Action::Refresh);
        }
        let (pressed, mut trailing) = social::tabs(
            ui,
            "following-tab",
            &[
                social::Tab::new("Releases", f.tab == Tab::Releases),
                social::Tab::new("New", f.tab == Tab::New).count(f.unread, true),
                social::Tab::new("Artists", f.tab == Tab::Artists).count(count, false),
            ],
        );
        if let Some(index) = pressed {
            self.follow(Action::Tab([Tab::Releases, Tab::New, Tab::Artists][index]));
        }
        if f.unread > 0
            && f.tab != Tab::Artists
            && trailing
                .link(ui, "following-read", "Mark all read", p.soft)
                .clicked
        {
            self.follow(Action::MarkAll);
        }
    }

    fn following_releases(&mut self, ui: &mut Ui, app: &App) {
        let f = &app.following;
        let all: Vec<&Notice> = f.order.iter().map(|id| &f.library.notices[id]).collect();
        let fresh: Vec<&Notice> = all.iter().copied().filter(|n| n.unread).collect();
        if f.tab == Tab::New && fresh.is_empty() {
            ui.space(24.0);
            caption(ui, "You’re caught up.");
            return;
        }
        if all.is_empty() && !f.busy() {
            ui.space(24.0);
            caption(ui, "No releases yet.");
        }
        let above = &fresh[..fresh.len().min(ABOVE)];
        let width = ui.available_width();
        if let Some((lead, beside)) = above.split_first() {
            ui.space(32.0);
            if width >= 760.0 && !beside.is_empty() {
                let widths = [width - 300.0 - social::GUTTER, 300.0];
                social::columns(ui, "following-new", &widths, social::GUTTER, |ui, index| {
                    if index == 0 {
                        self.following_lead(ui, lead, app.dark);
                    } else {
                        self.following_beside(ui, beside, app.dark);
                    }
                });
            } else {
                self.following_lead(ui, lead, app.dark);
                if !beside.is_empty() {
                    ui.space(28.0);
                    self.following_beside(ui, beside, app.dark);
                }
            }
            ui.space(36.0);
            social::rule(ui, true);
        }
        let later: Vec<&Notice> = all
            .iter()
            .copied()
            .filter(|n| f.tab == Tab::Releases || n.unread)
            .filter(|n| !above.iter().any(|shown| shown.release.id == n.release.id))
            .collect();
        let widths = social::with_rail(width, social::RAIL);
        social::columns(
            ui,
            "following-rest",
            &widths,
            social::GUTTER,
            |ui, index| {
                if index == 0 {
                    self.following_calendar(ui, &later, app.dark);
                } else {
                    self.following_rail(ui, app);
                }
            },
        );
    }

    /// The most recent release not seen yet, with its cover as large as the
    /// page allows.
    fn following_lead(&mut self, ui: &mut Ui, notice: &Notice, dark: bool) {
        let p = social::palette(ui);
        let r = &notice.release;
        let width = ui.available_width();
        let side = (width * 0.5).clamp(120.0, 280.0);
        let area = ui.allocate(vec2(width, side));
        let id = ui.make_id(("following-lead", &r.id));
        let response = social::hit(ui, id, area, &spoken(notice), 10.0);
        self.request_card_artwork(area.intersects(&ui.clip), r.artwork.as_ref());
        let cover = rect(area.min.x, area.min.y, side, side);
        let image = self.large_artwork(r.artwork.as_ref());
        widgets::cover(ui, cover, image, 10.0, dark);
        let (title, what) = kind(&r.title);
        let x = cover.max.x + 32.0;
        let room = (area.max.x - x).max(1.0);
        let size = if room < 300.0 { 28.0 } else { 38.0 };
        let heading = social::clamped(
            ui,
            title,
            TextStyle::new(size).weight(Weight::Heavy),
            room,
            3,
        );
        let artist = ui.layout_text(&r.artist, &TextStyle::new(19.0).truncate(room));
        let tall = 26.0 + heading.size.y + 8.0 + artist.size.y + 20.0 + social::PILL;
        let mut y = (area.center().y - tall * 0.5).max(area.min.y);
        social::dot(ui, vec2(x + 3.5, y + 7.0));
        let new = social::kicker(ui, vec2(x + 13.0, y), "New", p.accent).x;
        let rest = format!("·  {}  ·  {what}", social::day(r.date));
        social::kicker(ui, vec2(x + 21.0 + new, y), &rest, p.soft);
        y += 26.0;
        ui.painter().text(vec2(x, y), &heading, p.ink);
        y += heading.size.y + 8.0;
        ui.painter().text(vec2(x, y), &artist, p.soft);
        y += artist.size.y + 20.0;
        let label = match what {
            "EP" => "Open EP",
            "Single" => "Open single",
            _ => "Open album",
        };
        let open = social::pill_at(ui, id.with("open"), vec2(x, y), label, None);
        self.album_context(ui, &response, &r.id, &r.title, &r.artist);
        if response.clicked || open.clicked {
            self.follow(Action::Open(r.id.clone()));
        }
    }

    /// The other releases not seen yet, in a column beside the first.
    fn following_beside(&mut self, ui: &mut Ui, notices: &[&Notice], dark: bool) {
        let p = social::palette(ui);
        let width = ui.available_width();
        let head = ui.allocate(vec2(width, 26.0));
        social::kicker(ui, head.min, "Also new", p.ink);
        social::rule(ui, true);
        for (index, notice) in notices.iter().enumerate() {
            if index > 0 {
                social::rule(ui, false);
            }
            let r = &notice.release;
            let area = ui.allocate(vec2(width, 104.0));
            let id = ui.make_id(("following-beside", &r.id));
            let response = social::hit(ui, id, area, &spoken(notice), 8.0);
            let visible = area.intersects(&ui.clip);
            self.request_visible_artwork(visible, r.artwork.as_ref());
            let cover = rect(area.min.x, area.min.y + 14.0, 76.0, 76.0);
            let image = self.listed_artwork(r.artwork.as_ref());
            widgets::cover(ui, cover, image, 8.0, dark);
            let (title, what) = kind(&r.title);
            let x = cover.max.x + 14.0;
            let room = (area.max.x - x).max(1.0);
            let mut y = area.min.y + 24.0;
            social::dot(ui, vec2(x + 3.5, y + 7.0));
            let when = format!("{}  ·  {what}", social::day(r.date));
            social::kicker(ui, vec2(x + 13.0, y), &when, p.soft);
            y += 19.0;
            let name = TextStyle::new(15.0).weight(Weight::Semibold).truncate(room);
            y += social::put(ui, vec2(x, y), title, name, p.ink).y + 2.0;
            let by = TextStyle::new(13.0).truncate(room);
            social::put(ui, vec2(x, y), &r.artist, by, p.soft);
            self.album_context(ui, &response, &r.id, &r.title, &r.artist);
            if response.clicked {
                self.follow(Action::Open(r.id.clone()));
            }
        }
    }

    /// Every other release, under the month it came out in.
    fn following_calendar(&mut self, ui: &mut Ui, notices: &[&Notice], dark: bool) {
        let p = social::palette(ui);
        let width = ui.available_width();
        let mut month = None;
        for notice in notices {
            let date = notice.release.date;
            let this = (date.year(), date.month());
            if month != Some(this) {
                if month.is_some() {
                    social::rule(ui, true);
                }
                let head = ui.allocate(vec2(width, 34.0));
                let name = date.format("%B %Y").to_string();
                social::kicker(ui, head.min + vec2(0.0, 13.0), &name, p.ink);
                month = Some(this);
            } else {
                social::rule(ui, false);
            }
            self.following_release(ui, notice, dark);
        }
    }

    /// A release on its day: the date, the cover, what it is called and what
    /// it is.
    fn following_release(&mut self, ui: &mut Ui, notice: &Notice, dark: bool) {
        let p = social::palette(ui);
        let r = &notice.release;
        let area = ui.allocate(vec2(ui.available_width(), 72.0));
        let id = ui.make_id(("following-release", &r.id));
        let response = social::hit(ui, id, area, &spoken(notice), 8.0);
        let visible = area.intersects(&ui.clip);
        self.request_visible_artwork(visible, r.artwork.as_ref());
        if visible {
            if response.hovered {
                ui.painter().fill(area, 8.0, p.wash);
            }
            let day = rect(area.min.x, area.min.y, 40.0, area.height());
            let weekday = date_word(r.date);
            social::date_block(ui, day, &weekday, &r.date.day().to_string(), false);
            let cover = rect(area.min.x + 56.0, area.min.y + 10.0, 52.0, 52.0);
            let image = self.listed_artwork(r.artwork.as_ref());
            widgets::cover(ui, cover, image, 6.0, dark);
            let (title, what) = kind(&r.title);
            let tag = ui.layout_text(&what.to_uppercase(), &social::kicker_style());
            let right = area.max.x - tag.size.x - 4.0;
            let middle = area.center().y;
            ui.painter()
                .text(vec2(right, middle - tag.size.y * 0.5), &tag, p.soft);
            if notice.unread {
                social::dot(ui, vec2(right - 10.0, middle));
            }
            let x = cover.max.x + 16.0;
            let room = (right - 24.0 - x).max(1.0);
            let name = TextStyle::new(15.0).weight(Weight::Semibold).truncate(room);
            social::put(ui, vec2(x, middle - 19.0), title, name, p.ink);
            let by = TextStyle::new(13.0).truncate(room);
            social::put(ui, vec2(x, middle + 2.0), &r.artist, by, p.soft);
        }
        self.album_context(ui, &response, &r.id, &r.title, &r.artist);
        if response.clicked {
            self.follow(Action::Open(r.id.clone()));
        }
    }

    /// The artists followed, at a glance beside the releases, under the plus
    /// that adds one.
    fn following_rail(&mut self, ui: &mut Ui, app: &App) {
        let p = social::palette(ui);
        let f = &app.following;
        let width = ui.available_width();
        let head = ui.allocate(vec2(width, 46.0));
        let title = format!("Your artists · {}", f.library.artists.len()).to_uppercase();
        let at = vec2(head.min.x, head.center().y - 7.0);
        let all = ui.make_id("following-all");
        let style = social::kicker_style();
        if social::link_at(ui, all, at, &title, style, p.ink, false).clicked {
            self.follow(Action::Tab(Tab::Artists));
        }
        let plus = ui.make_id("following-plus");
        let center = vec2(head.max.x - 14.0, head.center().y);
        if social::round_at(
            ui,
            plus,
            center,
            28.0,
            Icon::Plus,
            "Follow an artist",
            false,
        )
        .clicked
        {
            ui.ctx.set(adding(), true);
            self.follow(Action::Tab(Tab::Artists));
        }
        let roster = f.roster();
        let side = (width - 12.0 * 3.0) / 4.0;
        for row in roster.chunks(4).take(3) {
            let area = ui.allocate(vec2(width, side));
            ui.space(12.0);
            for (index, (id, artist, last)) in row.iter().enumerate() {
                let place = rect(
                    area.min.x + (side + 12.0) * index as f32,
                    area.min.y,
                    side,
                    side,
                );
                let key = ui.make_id(("following-face", id));
                let response = social::hit(ui, key, place, &artist.name, Corner::Capsule);
                let visible = place.intersects(&ui.clip);
                match self.following_picture(app, &artist.name, *last, visible) {
                    Some(image) => widgets::cover(ui, place, Some(image), side * 0.5, app.dark),
                    None => social::avatar(ui, place, &artist.name),
                }
                if response.clicked {
                    self.send(Message::OpenArtistPage {
                        id: (*id).into(),
                        name: artist.name.clone(),
                    });
                }
            }
        }
    }

    /// The picture that stands for an artist followed: their own when the
    /// library has it, else the cover of their last release.
    fn following_picture(
        &mut self,
        app: &App,
        name: &str,
        last: Option<&Notice>,
        visible: bool,
    ) -> Option<ImageId> {
        let art = app
            .artist_pictures
            .get(name)
            .or(last.and_then(|n| n.release.artwork.as_ref()));
        self.request_visible_artwork(visible, art);
        self.listed_artwork(art)
    }

    fn following_artists(&mut self, ui: &mut Ui, app: &App, apple: bool) {
        let p = social::palette(ui);
        let f = &app.following;
        let count = f.library.artists.len();
        let open: bool = ui.ctx.get(adding());
        let searching = count == 0 || open || !f.query.is_empty() || f.matches.is_some();
        if count > 0 {
            let width = ui.available_width();
            let head = ui.allocate(vec2(width, 52.0));
            let title = format!("You follow · {count}");
            social::kicker(ui, vec2(head.min.x, head.center().y - 7.0), &title, p.ink);
            let (icon, label) = if searching {
                (Icon::Close, "Close the search")
            } else {
                (Icon::Plus, "Follow an artist")
            };
            let plus = ui.make_id("following-add");
            let center = vec2(head.max.x - 14.0, head.center().y);
            if social::round_at(ui, plus, center, 28.0, icon, label, false).clicked {
                ui.ctx.set(adding(), !searching);
                if searching {
                    self.follow(Action::Query(String::new()));
                }
            }
        } else {
            ui.space(24.0);
            caption(
                ui,
                "Search here or use the bell on an artist’s page. Alerts appear on this device.",
            );
            ui.space(12.0);
        }
        if searching {
            self.following_search(ui, f, apple);
            ui.space(28.0);
        }
        if count > 0 {
            self.following_grid(ui, app);
        }
    }

    /// The field that finds an artist, and under it those found.
    fn following_search(&mut self, ui: &mut Ui, f: &Following, apple: bool) {
        let p = social::palette(ui);
        let width = ui.available_width().min(440.0);
        ui.vertical(width, |ui| {
            ui.spacing = 0.0;
            let mut query = f.query.clone();
            let search = form::field(ui, "", &mut query, "Artist name");
            self.text_editing |= search.focused;
            if search.changed() {
                self.follow(Action::Query(query.clone()));
            }
            let ready = apple && !f.searching && !query.trim().is_empty();
            let entered = ready && search.focused && ui.ctx.input.take_key(Key::Enter);
            ui.space(10.0);
            match &f.matches {
                _ if f.searching => caption(ui, "Searching…"),
                Some(items) if items.is_empty() => {
                    caption(ui, "No artists found. Try another name.")
                }
                Some(items) => {
                    for (index, item) in items.iter().enumerate() {
                        if index > 0 {
                            social::rule(ui, false);
                        }
                        self.following_found(ui, f, item);
                    }
                }
                None if ready => {
                    let style = social::link_style();
                    if social::link(ui, "following-find", "Find artists", style, p.ink, true)
                        .clicked
                        || entered
                    {
                        self.follow(Action::Search);
                    }
                }
                None => {}
            }
        });
    }

    /// An artist the search found: pressing the name opens their page, and
    /// the bell follows them.
    fn following_found(&mut self, ui: &mut Ui, f: &Following, item: &am_applemusic::search::Item) {
        let p = social::palette(ui);
        let area = ui.allocate(vec2(ui.available_width(), 56.0));
        let on = f.follows(&item.id);
        let left = rect(
            area.min.x,
            area.min.y,
            (area.width() - 108.0).max(1.0),
            area.height(),
        );
        let key = ui.make_id(("following-found", &item.id));
        let name = if item.subtitle.is_empty() {
            item.title.clone()
        } else {
            format!("{}, {}", item.title, item.subtitle)
        };
        let row = social::hit(ui, key, left, &name, 8.0);
        if row.hovered {
            ui.painter().fill(left, 8.0, p.wash);
        }
        let face = rect(left.min.x, left.min.y + 8.0, 40.0, 40.0);
        let visible = area.intersects(&ui.clip);
        self.request_visible_artwork(visible, item.artwork.as_ref());
        match self.listed_artwork(item.artwork.as_ref()) {
            Some(image) => widgets::cover(ui, face, Some(image), 20.0, ui.ctx.theme.dark),
            None => social::avatar(ui, face, &item.title),
        }
        let x = face.max.x + 12.0;
        let room = (left.max.x - x - 8.0).max(1.0);
        let middle = area.center().y;
        let title = TextStyle::new(15.0).weight(Weight::Semibold).truncate(room);
        if item.subtitle.is_empty() {
            let tall = social::measure(ui, &item.title, title).y;
            social::put(ui, vec2(x, middle - tall * 0.5), &item.title, title, p.ink);
        } else {
            social::put(ui, vec2(x, middle - 19.0), &item.title, title, p.ink);
            let genre = TextStyle::new(13.0).truncate(room);
            social::put(ui, vec2(x, middle + 2.0), &item.subtitle, genre, p.soft);
        }
        if row.clicked {
            self.send(Message::OpenArtistPage {
                id: item.id.clone(),
                name: item.title.clone(),
            });
        }
        let style = social::link_style().weight(Weight::Semibold);
        if on {
            let words = ui.layout_text("Following", &social::link_style());
            let at = vec2(area.max.x - words.size.x, middle - words.size.y * 0.5);
            ui.painter().text(at, &words, p.soft);
            ui.painter()
                .icon(vec2(at.x - 12.0, middle), 13.0, Icon::Check, p.soft);
        } else {
            let wide = social::measure(ui, "Follow", style).x;
            let at = vec2(area.max.x - wide, middle - 8.0);
            let bell = ui.make_id(("following-follow", &item.id));
            ui.painter()
                .icon(vec2(at.x - 13.0, middle), 14.0, Icon::Bell, p.ink);
            if social::link_at(ui, bell, at, "Follow", style, p.ink, false).clicked {
                self.follow(Action::Follow(item.id.clone(), item.title.clone()));
            }
        }
    }

    /// The artists followed, those who released last first.
    fn following_grid(&mut self, ui: &mut Ui, app: &App) {
        let roster = app.following.roster();
        let width = ui.available_width();
        let across = (((width + BETWEEN) / (112.0 + BETWEEN)).floor() as usize).clamp(2, 6);
        let side = (width - BETWEEN * (across as f32 - 1.0)) / across as f32;
        let tall = side + 48.0;
        for row in roster.chunks(across) {
            let area = ui.allocate(vec2(width, tall));
            ui.space(28.0);
            if !area.expand(120.0).intersects(&ui.clip) && !ui.ctx.accessibility() {
                continue;
            }
            for (index, (id, artist, last)) in row.iter().enumerate() {
                let x = area.min.x + (side + BETWEEN) * index as f32;
                let tile = rect(x, area.min.y, side, tall);
                self.following_tile(ui, app, tile, id, &artist.name, *last);
            }
        }
    }

    /// One artist followed: their picture, their name and when they last
    /// released something. Under the pointer that last line turns into the way
    /// to stop following them.
    fn following_tile(
        &mut self,
        ui: &mut Ui,
        app: &App,
        tile: Rect,
        id: &str,
        name: &str,
        last: Option<&Notice>,
    ) {
        let p = social::palette(ui);
        let side = tile.width();
        let face = rect(tile.min.x, tile.min.y, side, side);
        let fresh = last.is_some_and(|n| n.unread);
        let when = match last {
            Some(n) if n.unread => format!("New {}", social::day(n.release.date)),
            Some(n) => social::day(n.release.date),
            None => "No releases yet".to_owned(),
        };
        let top = Rect {
            min: tile.min,
            max: vec2(tile.max.x, face.max.y + 28.0),
        };
        let key = ui.make_id(("following-artist", id));
        let response = social::hit(ui, key, top, &format!("{name}, {when}"), 12.0);
        let visible = tile.intersects(&ui.clip);
        if fresh {
            ui.painter()
                .stroke(face.expand(3.0), Corner::Capsule, 2.0, p.accent);
        }
        match self.following_picture(app, name, last, visible) {
            Some(image) => widgets::cover(ui, face, Some(image), side * 0.5, app.dark),
            None => social::avatar(ui, face, name),
        }
        let middle = tile.center().x;
        let title = ui.layout_text(
            name,
            &TextStyle::new(14.0).weight(Weight::Semibold).truncate(side),
        );
        let at = vec2(middle - title.size.x * 0.5, face.max.y + 9.0);
        ui.painter().text(at, &title, p.ink);
        if response.clicked {
            self.send(Message::OpenArtistPage {
                id: id.into(),
                name: name.into(),
            });
        }
        // The last line is also where following stops.
        let line = rect(tile.min.x, face.max.y + 29.0, side, 19.0);
        let stop = ui.make_id(("following-stop", id));
        let unfollow = social::hit(ui, stop, line, &format!("Unfollow {name}"), 6.0);
        let inside = response.pointer.is_some_and(|at| tile.contains(at));
        let (words, style, color) = if inside || unfollow.focused {
            let ink = if unfollow.hovered { p.ink } else { p.soft };
            ("Unfollow", social::link_style(), ink)
        } else if fresh {
            (when.as_str(), social::kicker_style(), p.accent)
        } else {
            (when.as_str(), TextStyle::new(12.0), p.soft)
        };
        let shown = if style == social::kicker_style() {
            words.to_uppercase()
        } else {
            words.to_owned()
        };
        let text = ui.layout_text(&shown, &style.truncate(side));
        let at = vec2(
            middle - text.size.x * 0.5,
            line.center().y - text.size.y * 0.5,
        );
        ui.painter().text(at, &text, color);
        if unfollow.clicked {
            self.follow(Action::Unfollow(id.into()));
        }
    }
}

/// The day of the week in three letters.
fn date_word(date: chrono::NaiveDate) -> String {
    date.format("%a").to_string()
}

#[cfg(test)]
#[tokio::test]
#[ignore = "requires a GPU, renders synthetic release alerts"]
async fn following_preview() {
    use super::preview_tests::{preview_app, save_preview, services};
    use am_applemusic::search::{Item, Kind};
    use rust_glass::{headless::Headless, input::Event, App as _};
    let services = services().await;
    let dir = tempfile::tempdir().unwrap();
    for (w, h) in [(1160, 900), (390, 844)] {
        let mut app = preview_app(services.clone());
        let (sender, mut messages) = tokio::sync::mpsc::unbounded_channel();
        app.input = sender;
        let mut host = Headless::new(w, h, 1.).unwrap();
        host.ctx.set_accessibility(true);
        app.setup(&mut host.ctx);
        {
            let mut state = app.app.lock();
            state.screen = crate::Screen::Following;
            state.collapsed_sections.clear();
            state.dark = w > 500;
            state.following = crate::following::tests::sample(dir.path());
            state.following.query = "Aurora".into();
            state.following.matches = Some(vec![Item {
                kind: Kind::Artist,
                id: "68".into(),
                title: "Aurora Avenue".into(),
                subtitle: "Alternative".into(),
                artwork: None,
                url: None,
                explicit: false,
                track: None,
            }]);
        }
        for (tab, name) in [
            (Tab::Releases, "releases"),
            (Tab::New, "new"),
            (Tab::Artists, "artists"),
        ] {
            app.app.lock().following.tab = tab;
            host.settle(&mut app, 0.45);
            save_preview(&host, w, h, &format!("following-{w}-{name}"));
            let displayed = |text: &str| {
                host.ctx
                    .access_nodes()
                    .iter()
                    .any(|n| n.label.contains(text))
            };
            assert_eq!(displayed("Northern Lines"), tab != Tab::Artists);
            assert_eq!(displayed("Quiet Hours"), tab == Tab::Releases);
            // The release not seen yet opens the New tab; the search of the
            // Artists tab offers to follow whoever it found.
            let wanted = |label: &str| match tab {
                Tab::Releases => false,
                Tab::New => label.starts_with("New, ") && label.contains("Northern Lines"),
                Tab::Artists => label == "Follow",
            };
            if tab == Tab::Releases {
                continue;
            }
            let at = host
                .ctx
                .access_nodes()
                .iter()
                .find(|n| n.focusable && wanted(&n.label))
                .expect("inbox action")
                .rect
                .center();
            for event in [
                Event::PointerMoved(at),
                Event::PointerDown,
                Event::PointerUp,
            ] {
                host.step(&mut app, 1.0 / 60., &[event]);
            }
            let mut actions = vec![];
            while let Ok(message) = messages.try_recv() {
                if let Message::Following(action) = message {
                    actions.push(action);
                }
            }
            match tab {
                Tab::New => assert!(matches!(actions.as_slice(), [Action::Open(id)] if id == "32")),
                Tab::Artists => {
                    assert!(matches!(actions.as_slice(), [Action::Follow(id, _)] if id == "68"))
                }
                _ => unreachable!(),
            }
        }
    }
    services.engine.shutdown();
}
