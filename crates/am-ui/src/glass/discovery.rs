//! Music Blogs reads like a small magazine: the release most of the writers
//! picked opens the page under its headline, then what is new this week, what
//! is coming out, and everything else. It shares the Library's scroll view and
//! playback queue.
use super::{settings, social, GlassApp};
use crate::{
    discovery::{
        catalog::SERVICES, feeds::SUGGESTIONS, Action as A, Discovery, Filter, Front, Mention,
        Page, Record,
    },
    widgets, App, Message,
};
use chrono::{Datelike, Local, NaiveDate};
use rust_glass::{input::Key, prelude::*};

/// The tabs, in the order they are shown, and what each one lists.
const TABS: [(&str, Filter); 6] = [
    ("Latest", Filter::All),
    ("New", Filter::New),
    ("Upcoming", Filter::Upcoming),
    ("Starred", Filter::Starred),
    ("Historic", Filter::Historic),
    ("History", Filter::History),
];
/// Releases with a date to come shown on the front page.
const SOON: usize = 4;
/// Tracks and credits shown before the rest is asked for.
const FIRST: usize = 8;

fn caption(ui: &mut Ui, text: &str) {
    ui.styled_text(
        text,
        TextStyle::new(13.).wrap(ui.available_width()),
        ui.surface.secondary_color(),
    );
}

fn text_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn released(date: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()
}

/// When a release came out, or will.
fn out(date: &str) -> String {
    let Some(day) = released(date) else {
        return date.to_owned();
    };
    let today = Local::now().date_naive();
    if day == today {
        "Out today".into()
    } else if day > today && day.year() == today.year() {
        day.format("Out %b %-d").to_string()
    } else if day > today {
        day.format("Out %b %-d, %Y").to_string()
    } else {
        day.format("%b %-d, %Y").to_string()
    }
}

/// Where a feed lives, as a short name under the one it was given.
fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let host = rest.split('/').next().unwrap_or(rest);
    host.strip_prefix("www.").unwrap_or(host)
}

/// The words of the link to what a source wrote.
fn read_label(m: &Mention) -> &'static str {
    if matches!(m.source.as_str(), "MusicBrainz" | "Apple Music") {
        "Open"
    } else {
        "Read the article"
    }
}

impl GlassApp {
    fn discover(&self, a: A) {
        self.send(Message::Discovery(Box::new(a)));
    }

    pub(super) fn draw_discovery(&mut self, ui: &mut Ui, app: &App) {
        let d = &app.discovery;
        let width = social::page_width(ui);
        ui.vertical(width, |ui| {
            ui.spacing = 0.0;
            match &d.page {
                Page::Feed if d.library.records.is_empty() && d.library.sources.is_empty() => {
                    self.blog_intro(ui, d)
                }
                Page::Feed => self.blog_feed(ui, app),
                Page::Sources => self.blog_sources(ui, d),
                Page::Settings => {
                    self.blog_bar(ui, d);
                    social::rule(ui, true);
                    ui.space(24.0);
                    let width = ui.available_width().min(settings::PAGE);
                    ui.vertical(width, |ui| self.discovery_settings(ui, d));
                }
                Page::Detail(key) => {
                    if let Some(r) = d.get(*key) {
                        self.blog_release(ui, app, r);
                    }
                }
                Page::Person(name) => self.blog_person(ui, d, name),
            }
        });
    }

    /// The line over every page but the front one: the way back at the left,
    /// and room at the right for what the page adds.
    fn blog_bar(&mut self, ui: &mut Ui, d: &Discovery) -> social::Trailing {
        let p = social::palette(ui);
        let bar = ui.allocate(vec2(ui.available_width(), 40.0));
        let middle = bar.center().y;
        ui.painter().icon(
            vec2(bar.min.x + 5.0, middle),
            13.0,
            Icon::ChevronLeft,
            p.soft,
        );
        let back = ui.make_id("blog-back");
        let at = vec2(bar.min.x + 16.0, middle - 8.0);
        let style = social::link_style();
        let from = social::link_at(ui, back, at, "Music Blogs", style, p.soft, false);
        if from.clicked {
            self.discover(A::Page(Page::Feed));
        }
        // From the releases of someone, back to the release they were found on.
        if let (Page::Person(_), Some(key)) = (&d.page, d.from) {
            let album = ui.make_id("blog-back-album");
            let at = vec2(from.rect.max.x + 14.0, middle - 8.0);
            if social::link_at(ui, album, at, "Back to album", style, p.soft, false).clicked {
                self.discover(A::Open(key));
            }
        }
        social::Trailing {
            x: bar.max.x,
            y: middle,
            gap: 10.0,
        }
    }

    /// What the feeds are doing, when there is something to say about it.
    /// `errors` adds that some could not be read, on the pages that do not
    /// show which.
    fn blog_status(&mut self, ui: &mut Ui, d: &Discovery, errors: bool) {
        let mut lines = Vec::new();
        if !d.status.is_empty() {
            lines.push(d.status.clone());
        }
        if d.matched.is_some() {
            lines.push(format!(
                "Finding artwork and release dates · {} left",
                d.queue.len() + 1
            ));
        }
        if errors && !d.errors.is_empty() {
            lines.push("Some feeds couldn’t refresh. Check Sources for details.".into());
        }
        for line in lines {
            ui.space(12.0);
            caption(ui, &line);
        }
    }

    fn blog_feed(&mut self, ui: &mut Ui, app: &App) {
        let d = &app.discovery;
        let p = social::palette(ui);
        let now = Local::now();
        let stamp = now.timestamp();
        let (left, width) = (ui.next_pos().x, ui.available_width());
        let news = d.news(stamp);
        let mut dateline = vec![(now.format("%A, %B %-d").to_string(), false)];
        match news {
            0 => {}
            1 => dateline.push(("1 new this week".to_owned(), true)),
            news => dateline.push((format!("{news} new this week"), true)),
        }
        let checked = d.library.sources.iter().map(|s| s.last).max();
        if !d.loading.is_empty() {
            dateline.push((format!("Reading {} feeds…", d.loading.len()), false));
        } else if let Some(last) = checked.filter(|last| *last > 0) {
            dateline.push((format!("Updated {}", social::ago(last)), false));
        }
        let mut tools = social::masthead(ui, "Music Blogs", &dateline, 380.0);
        if tools
            .icon(ui, "blog-settings", Icon::Gear, "Music Blogs settings")
            .clicked
        {
            self.discover(A::Page(Page::Settings));
        }
        let sources = match d.library.sources.len() {
            1 => "1 source".to_owned(),
            sources => format!("{sources} sources"),
        };
        if tools.link(ui, "blog-sources", &sources, p.soft).clicked {
            self.discover(A::Page(Page::Sources));
        }
        if !d.library.sources.is_empty() && tools.refresh(ui, "blog-refresh", "Refresh").clicked {
            self.discover(A::Refresh(None));
        }
        let room = if width < social::NARROW {
            tools.x - left
        } else {
            210.0
        };
        let field = tools.take(room.max(80.0), 30.0);
        let mut query = d.query.clone();
        let height = std::mem::replace(&mut ui.ctx.theme.control_height, 30.0);
        let search = ui.in_rect("blog-search", field, |ui| {
            ui.add(
                TextEdit::new(&mut query)
                    .hint("Search releases")
                    .search()
                    .style(TextStyle::new(13.0))
                    .flat(Corner::Radius(8.0), p.wash)
                    .width(field.width()),
            )
        });
        ui.ctx.theme.control_height = height;
        self.text_editing |= search.focused;
        if search.changed() {
            self.discover(A::Query(query));
        }

        let tabs: Vec<_> = TABS
            .iter()
            .map(|(label, filter)| social::Tab::new(label, d.filter == *filter))
            .collect();
        let (pressed, mut trailing) = social::tabs(ui, "blog-tab", &tabs);
        if let Some(index) = pressed {
            self.discover(A::Filter(TABS[index].1));
        }
        // What acts on the list: beside the tabs where there is room for both.
        if width < 860.0 {
            let line = ui.allocate(vec2(width, 36.0));
            trailing = social::Trailing {
                x: line.max.x,
                y: line.center().y,
                gap: 20.0,
            };
        }
        let covers = d.library.crate_view;
        if trailing
            .view(ui, "blog-crate", true, covers, "Record crate")
            .clicked
            && !covers
        {
            self.discover(A::Crate);
        }
        trailing.x += 10.0;
        if trailing
            .view(ui, "blog-rows", false, !covers, "List")
            .clicked
            && covers
        {
            self.discover(A::Crate);
        }
        let list = d.list();
        if !list.is_empty()
            && d.filter != Filter::Upcoming
            && trailing.link(ui, "blog-shuffle", "Shuffle", p.soft).clicked
        {
            self.discover(A::Shuffle);
        }
        let chosen = d
            .source
            .as_deref()
            .map_or("All sources", |url| d.source_name(url));
        let chosen = widgets::fitted(chosen, 156.0, 13.0);
        let chooser = trailing.chooser(ui, "blog-source", &chosen, p.soft);
        let menu = chooser.id;
        social::menu(ui, &chooser, 250.0, |ui| {
            let all = MenuItem::new("All sources").checked(d.source.is_none());
            if ui.add(all).clicked() {
                ui.ctx.set_popup(menu, false);
                self.discover(A::Source(None));
            }
            for s in &d.library.sources {
                let name = widgets::fitted(&s.name, 210., 14.);
                let item = MenuItem::new(&name).checked(d.source.as_ref() == Some(&s.url));
                if ui.add(item).clicked() {
                    ui.ctx.set_popup(menu, false);
                    self.discover(A::Source(Some(s.url.clone())));
                }
            }
        });
        self.blog_status(ui, d, true);

        // The front page is Latest with nothing searched for: a search and
        // the other tabs are lists.
        if d.filter == Filter::All && d.query.trim().is_empty() {
            let front = d.front(now);
            self.blog_front(ui, app, &front);
        } else if list.is_empty() {
            ui.space(24.0);
            caption(
                ui,
                "No releases here yet. Try a different filter or add another source.",
            );
        } else {
            ui.space(8.0);
            self.blog_rows(ui, app, &list);
        }
    }

    fn blog_front(&mut self, ui: &mut Ui, app: &App, front: &Front<'_>) {
        let p = social::palette(ui);
        let Some(lead) = front.lead else {
            ui.space(24.0);
            caption(
                ui,
                "No releases here yet. Try a different filter or add another source.",
            );
            return;
        };
        ui.space(32.0);
        self.blog_lead(ui, app, lead);
        ui.space(36.0);
        if !front.fresh.is_empty() {
            social::section(ui, "New this week");
            ui.space(4.0);
            self.blog_stories(ui, app, &front.fresh);
            ui.space(36.0);
        }
        if !front.soon.is_empty() {
            let mut beside = social::section(ui, "Out soon");
            if front.soon.len() > SOON
                && beside
                    .link(ui, "blog-upcoming", "All upcoming", p.soft)
                    .clicked
            {
                self.discover(A::Filter(Filter::Upcoming));
            }
            ui.space(2.0);
            self.blog_soon(ui, app, &front.soon[..front.soon.len().min(SOON)]);
            ui.space(36.0);
        }
        if !front.earlier.is_empty() {
            let mut beside = social::section(ui, "Earlier");
            let count = match front.earlier.len() {
                1 => "1 release".to_owned(),
                count => format!("{count} releases"),
            };
            beside.text(ui, &count, p.soft);
            self.blog_rows(ui, app, &front.earlier);
        }
    }

    fn blog_cover(&mut self, ui: &mut Ui, area: Rect, r: &Record, dark: bool, large: bool) {
        let art = r
            .album
            .as_ref()
            .and_then(|a| a.art.as_ref())
            .map(|url| am_core::Artwork {
                url_template: url.clone(),
                width: None,
                height: None,
            });
        let image = if large {
            self.request_card_artwork(area.intersects(&ui.clip), art.as_ref());
            self.large_artwork(art.as_ref())
        } else {
            self.artwork(art.as_ref())
        };
        let radius = match area.width() {
            side if side > 120.0 => 10.0,
            side if side > 60.0 => 8.0,
            _ => 6.0,
        };
        widgets::cover(ui, area, image, radius, dark);
    }

    fn star_at(&mut self, ui: &mut Ui, center: Vec2, r: &Record, size: f32) {
        let p = social::palette(ui);
        let (icon, label, color) = if r.starred {
            (Icon::Star, "Unstar release", p.ink)
        } else {
            (Icon::StarOutline, "Star release", p.soft)
        };
        let id = ui.make_id(("blog-star", r.key));
        if social::icon_at(ui, id, center, icon, size, label, color).clicked {
            self.discover(A::Star(r.key));
        }
    }

    /// The words of the button that plays, which names the service when that
    /// is not this app.
    fn play_label<'a>(&self, d: &'a Discovery) -> &'a str {
        if d.library.service == "Soundjam" {
            "Play"
        } else {
            &d.library.service
        }
    }

    /// The release that opens the front page, under what was written about it.
    fn blog_lead(&mut self, ui: &mut Ui, app: &App, r: &Record) {
        let d = &app.discovery;
        let p = social::palette(ui);
        let width = ui.available_width();
        let narrow = width < 560.0;
        let (side, gap) = if narrow {
            (112.0, 16.0)
        } else {
            ((width * 0.34).clamp(160.0, 300.0), 36.0)
        };
        let room = (width - side - gap).max(1.0);
        let fresh = d.fresh(r, chrono::Utc::now().timestamp());
        let mention = r.mentions.first();
        let said = mention
            .map(|m| m.headline.trim())
            .filter(|headline| !headline.is_empty())
            .unwrap_or(&r.title);
        let style = social::serif(ui, if narrow { 21.0 } else { 40.0 }).weight(Weight::Medium);
        let headline = social::clamped(ui, said, style, room, if narrow { 4 } else { 3 });
        let excerpt = mention
            .map(|m| text_line(&m.excerpt))
            .filter(|excerpt| !excerpt.is_empty() && !narrow)
            .map(|excerpt| {
                let style = social::serif(ui, 18.0);
                social::clamped(ui, &excerpt, style, room, 3)
            });
        let beside = if narrow { 0.0 } else { 16.0 + social::PILL };
        let words = 26.0
            + headline.size.y
            + excerpt
                .as_ref()
                .map_or(0.0, |excerpt| 12.0 + excerpt.size.y)
            + 16.0
            + 40.0
            + beside;
        let block = words.max(side);
        let under = if narrow { 12.0 + 44.0 } else { 0.0 };
        let area = ui.allocate(vec2(width, block + under));
        let id = ui.make_id(("blog-lead", r.key));
        let story = rect(area.min.x, area.min.y, width, block);
        let response = social::hit(ui, id, story, &r.label(), 10.0);
        self.share_context(ui, &response, || crate::friends::Action::blog(r));
        let cover = rect(area.min.x, area.min.y + (block - side) * 0.5, side, side);
        self.blog_cover(ui, cover, r, app.dark, true);
        let x = cover.max.x + gap;
        let mut y = area.min.y + (block - words) * 0.5;
        let mut kx = x;
        if fresh {
            social::dot(ui, vec2(kx + 3.5, y + 7.0));
            kx += 13.0 + social::kicker(ui, vec2(kx + 13.0, y), "New", p.accent).x + 8.0;
        }
        if let Some(m) = mention {
            let mut from = d.source_name(&m.source).to_uppercase();
            if fresh {
                from.insert_str(0, "·  ");
            }
            from.push_str(&format!(
                "  ·  {}",
                social::day_of(m.published).to_uppercase()
            ));
            let style = social::kicker_style().truncate((x + room - kx).max(1.0));
            social::put(ui, vec2(kx, y), &from, style, p.soft);
        }
        y += 26.0;
        ui.painter().text(vec2(x, y), &headline, p.ink);
        y += headline.size.y;
        if let Some(excerpt) = &excerpt {
            y += 12.0;
            ui.painter().text(vec2(x, y), excerpt, p.ink.fade(0.8));
            y += excerpt.size.y;
        }
        y += 16.0;
        let title = TextStyle::new(15.0).weight(Weight::Semibold).truncate(room);
        social::put(ui, vec2(x, y), &r.title, title, p.ink);
        let mut about = vec![r.artist.as_str()];
        if let Some(album) = &r.album {
            about.push(&album.genre);
        }
        let when = out(&r.date);
        about.push(&when);
        about.retain(|part| !part.is_empty());
        let style = TextStyle::new(14.0).truncate(room);
        social::put(ui, vec2(x, y + 20.0), &about.join("  ·  "), style, p.soft);
        y += 40.0;

        // What can be done with it: beside the words, or under the cover.
        let mut at = if narrow {
            vec2(area.min.x, area.min.y + block + 12.0 + 5.0)
        } else {
            vec2(x, y + 16.0)
        };
        let middle = at.y + social::PILL * 0.5;
        let play = social::pill_at(
            ui,
            id.with("play"),
            at,
            self.play_label(d),
            Some(Icon::Play),
        );
        if play.clicked {
            self.discover(A::Listen(r.key, 0, false));
        }
        at.x = play.rect.max.x + 24.0;
        self.star_at(ui, vec2(at.x, middle), r, 19.0);
        at.x += 28.0;
        if let Some(m) = mention.filter(|m| !m.link.is_empty()) {
            let read = id.with("read");
            let place = vec2(at.x, middle - 8.0);
            let style = social::link_style();
            let link = social::link_at(ui, read, place, read_label(m), style, p.ink, true);
            if link.clicked {
                self.send(Message::OpenLink(m.link.clone()));
            }
            at.x = link.rect.max.x + 14.0;
        }
        // Who else wrote about it: what made it open the page.
        let mut others: Vec<&str> = Vec::new();
        for m in r.mentions.iter().skip(1) {
            let name = d.source_name(&m.source);
            let first = mention.is_some_and(|first| first.source == m.source);
            if !first && !others.contains(&name) {
                others.push(name);
            }
        }
        let also = match others.as_slice() {
            [] => String::new(),
            [one] => format!("Also covered by {one}"),
            [one, two] => format!("Also covered by {one} and {two}"),
            [one, rest @ ..] => format!("Also covered by {one} and {} more", rest.len()),
        };
        let rest = area.max.x - at.x;
        if !also.is_empty() && rest > 120.0 {
            let style = TextStyle::new(13.0).truncate(rest);
            let tall = social::measure(ui, &also, style).y;
            social::put(ui, vec2(at.x, middle - tall * 0.5), &also, style, p.soft);
        }
        if response.clicked {
            self.discover(A::Open(r.key));
        }
    }

    /// The other new releases, each under its cover with its headline.
    fn blog_stories(&mut self, ui: &mut Ui, app: &App, list: &[&Record]) {
        let width = ui.available_width();
        let across = match width {
            width if width >= 820.0 => 4,
            width if width >= 420.0 => 2,
            _ => 1,
        };
        if across == 1 {
            for (index, r) in list.iter().enumerate() {
                if index > 0 {
                    social::rule(ui, false);
                }
                self.blog_story_row(ui, app, r);
            }
            return;
        }
        let gap = 24.0;
        let each = (width - gap * (across as f32 - 1.0)) / across as f32;
        let widths = vec![each; across];
        for (line, chunk) in list.chunks(across).enumerate() {
            if line > 0 {
                ui.space(28.0);
            }
            social::columns(ui, ("blog-stories", line), &widths, gap, |ui, index| {
                if let Some(r) = chunk.get(index) {
                    self.blog_story(ui, app, r);
                }
            });
        }
    }

    /// Where the words of a story come from: the source, then the day.
    fn blog_byline(&mut self, ui: &mut Ui, d: &Discovery, r: &Record, at: Vec2, room: f32) {
        let p = social::palette(ui);
        let mut x = at.x;
        if d.fresh(r, chrono::Utc::now().timestamp()) {
            social::dot(ui, vec2(x + 3.5, at.y + 7.0));
            x += 13.0;
        }
        let Some(m) = r.mentions.first() else { return };
        let from = format!(
            "{}  ·  {}",
            d.source_name(&m.source),
            social::day_of(m.published)
        );
        let style = social::kicker_style().truncate((at.x + room - x).max(1.0));
        social::put(ui, vec2(x, at.y), &from.to_uppercase(), style, p.soft);
    }

    fn blog_story(&mut self, ui: &mut Ui, app: &App, r: &Record) {
        let d = &app.discovery;
        let p = social::palette(ui);
        let width = ui.available_width();
        let start = ui.next_pos();
        let cover = ui.allocate(vec2(width, width));
        self.blog_cover(ui, cover, r, app.dark, true);
        ui.space(12.0);
        let line = ui.allocate(vec2(width, 14.0));
        self.blog_byline(ui, d, r, line.min, width);
        ui.space(6.0);
        let said = r
            .mentions
            .first()
            .map(|m| m.headline.trim())
            .filter(|headline| !headline.is_empty())
            .unwrap_or(&r.title);
        let style = social::serif(ui, 19.0).weight(Weight::Medium);
        social::flow(ui, said, style, p.ink, 3);
        ui.space(6.0);
        let about = format!("{}  ·  {}", r.title, r.artist);
        social::line(ui, &about, TextStyle::new(13.0), p.soft);
        let all = Rect {
            min: start,
            max: vec2(start.x + width, ui.next_pos().y),
        };
        let id = ui.make_id(("blog-story", r.key));
        let response = social::hit(ui, id, all, &r.label(), 10.0);
        self.share_context(ui, &response, || crate::friends::Action::blog(r));
        if response.clicked {
            self.discover(A::Open(r.key));
        }
    }

    /// A story where there is only room for one column: the cover beside it.
    fn blog_story_row(&mut self, ui: &mut Ui, app: &App, r: &Record) {
        let d = &app.discovery;
        let p = social::palette(ui);
        let width = ui.available_width();
        let room = (width - 78.0).max(1.0);
        let said = r
            .mentions
            .first()
            .map(|m| m.headline.trim())
            .filter(|headline| !headline.is_empty())
            .unwrap_or(&r.title);
        let style = social::serif(ui, 17.0).weight(Weight::Medium);
        let headline = social::clamped(ui, said, style, room, 2);
        let tall = (14.0 + 4.0 + headline.size.y + 4.0 + 17.0).max(64.0) + 20.0;
        let area = ui.allocate(vec2(width, tall));
        if !area.expand(160.0).intersects(&ui.clip) && !ui.ctx.accessibility() {
            return;
        }
        let id = ui.make_id(("blog-story", r.key));
        let response = social::hit(ui, id, area, &r.label(), 8.0);
        self.share_context(ui, &response, || crate::friends::Action::blog(r));
        let cover = rect(area.min.x, area.min.y + 10.0, 64.0, 64.0);
        self.blog_cover(ui, cover, r, app.dark, false);
        let x = cover.max.x + 14.0;
        let mut y = area.min.y + 10.0;
        self.blog_byline(ui, d, r, vec2(x, y), room);
        y += 18.0;
        ui.painter().text(vec2(x, y), &headline, p.ink);
        y += headline.size.y + 4.0;
        let about = format!("{}  ·  {}", r.title, r.artist);
        social::put(
            ui,
            vec2(x, y),
            &about,
            TextStyle::new(13.0).truncate(room),
            p.soft,
        );
        if response.clicked {
            self.discover(A::Open(r.key));
        }
    }

    /// What is coming out, each under the day it does.
    fn blog_soon(&mut self, ui: &mut Ui, app: &App, list: &[&Record]) {
        let p = social::palette(ui);
        let _ = app;
        let width = ui.available_width();
        let across = match width {
            width if width >= 820.0 => 4,
            width if width >= 420.0 => 2,
            _ => 1,
        };
        let gap = 24.0;
        let each = (width - gap * (across as f32 - 1.0)) / across as f32;
        for chunk in list.chunks(across) {
            let area = ui.allocate(vec2(width, 56.0));
            for (index, r) in chunk.iter().enumerate() {
                let cell = rect(
                    area.min.x + (each + gap) * index as f32,
                    area.min.y,
                    each,
                    area.height(),
                );
                if index > 0 {
                    let between = rect(cell.min.x - gap * 0.5, cell.min.y + 8.0, 1.0, 40.0);
                    ui.painter().fill(between, 0.0, p.hair);
                }
                let id = ui.make_id(("blog-soon", r.key));
                let spoken = format!("{}, {}", r.label(), out(&r.date));
                let response = social::hit(ui, id, cell, &spoken, 8.0);
                if response.hovered {
                    ui.painter().fill(cell.expand2(vec2(6.0, 0.0)), 8.0, p.wash);
                }
                let day = rect(cell.min.x, cell.min.y, 44.0, cell.height());
                match released(&r.date) {
                    Some(date) => {
                        let month = date.format("%b").to_string();
                        social::date_block(ui, day, &month, &date.day().to_string(), true);
                    }
                    None => social::date_block(ui, day, "", "–", true),
                }
                let x = day.max.x + 14.0;
                let room = (cell.max.x - x).max(1.0);
                let middle = cell.center().y;
                let title = TextStyle::new(14.0).weight(Weight::Semibold).truncate(room);
                social::put(ui, vec2(x, middle - 18.0), &r.title, title, p.ink);
                let by = TextStyle::new(13.0).truncate(room);
                social::put(ui, vec2(x, middle + 1.0), &r.artist, by, p.soft);
                self.share_context(ui, &response, || crate::friends::Action::blog(r));
                if response.clicked {
                    self.discover(A::Open(r.key));
                }
            }
        }
    }

    /// A list of releases: its rows, or its covers side by side, as many as
    /// have been asked for so far.
    fn blog_rows(&mut self, ui: &mut Ui, app: &App, list: &[&Record]) {
        let d = &app.discovery;
        let p = social::palette(ui);
        let shown = &list[..d.limit.min(list.len())];
        if d.library.crate_view {
            ui.space(8.0);
            self.blog_crate(ui, app, shown);
        } else {
            for (index, r) in shown.iter().enumerate() {
                if index > 0 {
                    social::rule(ui, false);
                }
                self.blog_row(ui, app, r);
            }
            social::rule(ui, false);
        }
        if list.len() > shown.len() {
            ui.space(16.0);
            let label = format!("Show {} more", (list.len() - shown.len()).min(40));
            let style = social::link_style();
            if social::link(ui, "blog-more", &label, style, p.soft, false).clicked {
                self.discover(A::More);
            }
        }
    }

    fn blog_row(&mut self, ui: &mut Ui, app: &App, r: &Record) {
        let d = &app.discovery;
        let p = social::palette(ui);
        let width = ui.available_width();
        let area = ui.allocate(vec2(width, 62.0));
        if !area.expand(164.0).intersects(&ui.clip) && !ui.ctx.accessibility() {
            return;
        }
        let id = ui.make_id(("release", r.key));
        let response = social::hit(ui, id, area, &r.label(), 8.0);
        if response.hovered {
            ui.painter().fill(area, 8.0, p.wash);
        }
        self.share_context(ui, &response, || crate::friends::Action::blog(r));
        let middle = area.center().y;
        let cover = rect(area.min.x, middle - 22.0, 44.0, 44.0);
        self.blog_cover(ui, cover, r, app.dark, false);
        let play = ui.make_id(("blog-play", r.key));
        let center = vec2(area.max.x - 14.0, middle);
        if social::icon_at(ui, play, center, Icon::Play, 15.0, "Play release", p.ink).clicked {
            self.discover(A::Listen(r.key, 0, false));
        }
        self.star_at(ui, vec2(area.max.x - 46.0, middle), r, 17.0);
        let mut right = area.max.x - 72.0;
        // Where it was written about and when, where there is room to say it.
        if width >= 560.0 {
            let mut about = Vec::new();
            if let Some(m) = r.mentions.first() {
                let mut from = d.source_name(&m.source).to_owned();
                if r.coverage() > 1 {
                    from.push_str(&format!(" + {} more", r.coverage() - 1));
                }
                about.push(from);
            }
            let upcoming = released(&r.date).is_some_and(|day| day > Local::now().date_naive());
            if d.filter == Filter::History {
                about.push(format!("Played {}", social::day_of(r.played)));
            } else if upcoming {
                about.push(out(&r.date));
            } else {
                about.push(social::day_of(r.published()));
            }
            about.retain(|part| !part.is_empty());
            let style = TextStyle::new(13.0).truncate(width * 0.4);
            let about = ui.layout_text(&about.join("  ·  "), &style);
            right -= about.size.x;
            ui.painter()
                .text(vec2(right, middle - about.size.y * 0.5), &about, p.soft);
            if d.fresh(r, chrono::Utc::now().timestamp()) {
                social::dot(ui, vec2(right - 10.0, middle));
                right -= 16.0;
            }
            right -= 16.0;
        }
        let x = cover.max.x + 14.0;
        let room = (right - x).max(1.0);
        let title = TextStyle::new(15.0).weight(Weight::Semibold).truncate(room);
        social::put(ui, vec2(x, middle - 19.0), &r.title, title, p.ink);
        let by = TextStyle::new(13.0).truncate(room);
        social::put(ui, vec2(x, middle + 2.0), &r.artist, by, p.soft);
        if response.clicked {
            self.discover(A::Open(r.key));
        }
    }

    /// The covers of a list side by side, as in a crate of records.
    fn blog_crate(&mut self, ui: &mut Ui, app: &App, list: &[&Record]) {
        let p = social::palette(ui);
        let width = ui.available_width();
        let across = (((width + 16.0) / 176.0).floor() as usize).max(2);
        let side = (width - 16.0 * (across as f32 - 1.0)) / across as f32;
        for row in list.chunks(across) {
            let area = ui.allocate(vec2(width, side + 50.0));
            ui.space(24.0);
            if !area.expand(164.0).intersects(&ui.clip) && !ui.ctx.accessibility() {
                continue;
            }
            for (index, r) in row.iter().enumerate() {
                let x = area.min.x + (side + 16.0) * index as f32;
                let tile = rect(x, area.min.y, side, area.height());
                let id = ui.make_id(("release", r.key));
                let response = social::hit(ui, id, tile, &r.label(), 8.0);
                self.share_context(ui, &response, || crate::friends::Action::blog(r));
                self.blog_cover(ui, rect(x, tile.min.y, side, side), r, app.dark, true);
                let y = tile.min.y + side + 8.0;
                let title = TextStyle::new(14.0).weight(Weight::Semibold).truncate(side);
                social::put(ui, vec2(x, y), &r.title, title, p.ink);
                let by = TextStyle::new(13.0).truncate(side);
                social::put(ui, vec2(x, y + 19.0), &r.artist, by, p.soft);
                if response.clicked {
                    self.discover(A::Open(r.key));
                }
            }
        }
    }

    /// A release on a page of its own: what it is, what was written about it,
    /// its songs and who made it.
    fn blog_release(&mut self, ui: &mut Ui, app: &App, r: &Record) {
        let d = &app.discovery;
        let p = social::palette(ui);
        let mut beside = self.blog_bar(ui, d);
        let list = d.list();
        if let Some(index) = list.iter().position(|other| other.key == r.key) {
            let (before, after) = (
                index.checked_sub(1).and_then(|before| list.get(before)),
                list.get(index + 1),
            );
            let next = ui.add_enabled(after.is_some(), |ui| {
                beside.icon(ui, "blog-next", Icon::ChevronRight, "Next release")
            });
            let previous = ui.add_enabled(before.is_some(), |ui| {
                beside.icon(ui, "blog-previous", Icon::ChevronLeft, "Previous release")
            });
            beside.text(ui, &format!("{} of {}", index + 1, list.len()), p.soft);
            let to = after
                .filter(|_| next.clicked)
                .or(before.filter(|_| previous.clicked));
            if let Some(to) = to {
                self.discover(A::Open(to.key));
            }
        }
        social::rule(ui, true);
        self.blog_status(ui, d, false);
        ui.space(32.0);
        self.blog_hero(ui, app, r);
        ui.space(36.0);
        social::rule(ui, true);
        let width = ui.available_width();
        let widths = social::with_rail(width, 280.0);
        let stacked = widths.len() == 1;
        social::columns(ui, "blog-release", &widths, social::GUTTER, |ui, index| {
            if index == 0 {
                self.blog_coverage(ui, d, r);
            }
            if index == 1 || stacked {
                if stacked {
                    ui.space(12.0);
                    social::rule(ui, true);
                }
                self.blog_tracks(ui, d, r);
                self.blog_credits(ui, d, r);
            }
        });
    }

    /// The cover of a release beside its name, and what can be done with it.
    fn blog_hero(&mut self, ui: &mut Ui, app: &App, r: &Record) {
        let d = &app.discovery;
        let p = social::palette(ui);
        let width = ui.available_width();
        let narrow = width < 560.0;
        let (side, gap) = if narrow {
            (112.0, 16.0)
        } else {
            ((width * 0.29).clamp(160.0, 260.0), 36.0)
        };
        let room = (width - side - gap).max(1.0);
        let big = TextStyle::new(if narrow { 26.0 } else { 48.0 }).weight(Weight::Heavy);
        let title = social::clamped(ui, &r.title, big, room, if narrow { 3 } else { 2 });
        let artist = ui.layout_text(
            &r.artist,
            &TextStyle::new(if narrow { 17.0 } else { 22.0 }).truncate(room),
        );
        let beside = if narrow { 0.0 } else { 18.0 + social::PILL };
        let words = 24.0 + title.size.y + 6.0 + artist.size.y + beside;
        let block = words.max(side);
        let under = if narrow { 12.0 + 44.0 } else { 0.0 };
        let area = ui.allocate(vec2(width, block + under));
        let cover = rect(area.min.x, area.min.y, side, side);
        let id = ui.make_id(("blog-hero", r.key));
        let hover = ui.interact(id, cover, Sense::Hover);
        self.share_context(ui, &hover, || crate::friends::Action::blog(r));
        self.blog_cover(ui, cover, r, app.dark, true);

        // The words stand on the foot of the cover.
        let x = cover.max.x + gap;
        let mut y = area.min.y + block - words;
        let mut about = Vec::new();
        if let Some(album) = &r.album {
            about.push(album.genre.clone());
        }
        about.push(out(&r.date));
        if let Some(Ok(notes)) = &d.notes {
            about.push(notes.label.clone());
        }
        about.retain(|part| !part.is_empty());
        let mut kx = x;
        if d.fresh(r, chrono::Utc::now().timestamp()) {
            social::dot(ui, vec2(kx + 3.5, y + 7.0));
            kx += 13.0 + social::kicker(ui, vec2(kx + 13.0, y), "New", p.accent).x + 8.0;
            about.insert(0, String::new());
        }
        let style = social::kicker_style().truncate((x + room - kx).max(1.0));
        let line = about.join("  ·  ").trim_start().to_uppercase();
        social::put(ui, vec2(kx, y), &line, style, p.soft);
        y += 24.0;
        ui.painter().text(vec2(x, y), &title, p.ink);
        y += title.size.y + 6.0;
        let by = r.album.as_ref().and_then(|album| album.artist_id.as_ref());
        match by {
            Some(artist_id) => {
                let place = Rect::from_min_size(vec2(x, y), artist.size);
                let response = social::hit(ui, id.with("artist"), place, &r.artist, 6.0);
                let color = if response.hovered { p.ink } else { p.soft };
                ui.painter().text(place.min, &artist, color);
                if response.clicked {
                    self.send(Message::OpenArtistPage {
                        id: artist_id.clone(),
                        name: r.artist.clone(),
                    });
                }
            }
            None => ui.painter().text(vec2(x, y), &artist, p.soft),
        }
        y += artist.size.y;

        let mut at = if narrow {
            vec2(area.min.x, area.min.y + block + 12.0 + 5.0)
        } else {
            vec2(x, y + 18.0)
        };
        let middle = at.y + social::PILL * 0.5;
        let play = social::pill_at(
            ui,
            id.with("play"),
            at,
            self.play_label(d),
            Some(Icon::Play),
        );
        if play.clicked {
            self.discover(A::Listen(r.key, 0, false));
        }
        at.x = play.rect.max.x + 24.0;
        self.star_at(ui, vec2(at.x, middle), r, 19.0);
        at.x += 28.0;
        let style = social::link_style();
        if let Some(album) = &r.apple_id {
            let place = vec2(at.x, middle - 8.0);
            let open =
                social::link_at(ui, id.with("open"), place, "Open album", style, p.ink, true);
            if open.clicked {
                self.send(Message::OpenAlbum(album.clone()));
            }
            at.x = open.rect.max.x + 14.0;
        }
        let place = vec2(at.x, middle - 8.0);
        let queue = social::link_at(
            ui,
            id.with("queue"),
            place,
            "Add to queue",
            style,
            p.soft,
            false,
        );
        if queue.clicked {
            self.discover(A::Listen(r.key, 0, true));
        }
        at.x = queue.rect.max.x + 24.0;
        let more = id.with("more");
        let dots = social::icon_at(
            ui,
            more,
            vec2(at.x, middle),
            Icon::Ellipsis,
            18.0,
            "More",
            p.soft,
        );
        social::menu(ui, &dots, 236.0, |ui| {
            if let Some(artist_id) = by {
                if ui.add(MenuItem::new("View artist in Soundjam")).clicked() {
                    ui.ctx.set_popup(more, false);
                    self.send(Message::OpenArtistPage {
                        id: artist_id.clone(),
                        name: r.artist.clone(),
                    });
                }
            }
            if ui.add(MenuItem::new("Search Soundjam")).clicked() {
                ui.ctx.set_popup(more, false);
                self.discover(A::Search(r.label()));
            }
            for &service in &SERVICES[1..] {
                if ui.add(MenuItem::new(service)).clicked() {
                    ui.ctx.set_popup(more, false);
                    self.discover(A::External(r.key, service.into()));
                }
            }
        });
    }

    /// What the sources wrote, the last of them first and at length.
    fn blog_coverage(&mut self, ui: &mut Ui, d: &Discovery, r: &Record) {
        let p = social::palette(ui);
        if r.mentions.is_empty() {
            return;
        }
        let head = ui.allocate(vec2(ui.available_width(), 26.0));
        let title = format!("Coverage · {}", r.mentions.len());
        social::kicker(ui, head.min + vec2(0.0, 12.0), &title, p.ink);
        for (index, m) in r.mentions.iter().enumerate() {
            if index > 0 {
                social::rule(ui, false);
            }
            ui.space(22.0);
            let line = ui.allocate(vec2(ui.available_width(), 14.0));
            let from = format!(
                "{}  ·  {}",
                d.source_name(&m.source),
                social::day_of(m.published)
            );
            social::kicker(ui, line.min, &from, p.soft);
            let first = index == 0;
            if !m.headline.trim().is_empty() {
                ui.space(10.0);
                let size = if first { 30.0 } else { 22.0 };
                let style = social::serif(ui, size).weight(Weight::Medium);
                social::flow(ui, m.headline.trim(), style, p.ink, 4);
            }
            let excerpt = text_line(&m.excerpt);
            if !excerpt.is_empty() {
                ui.space(10.0);
                let style = social::serif(ui, if first { 18.0 } else { 16.0 });
                social::flow(ui, &excerpt, style, p.ink.fade(0.8), 6);
            }
            if !m.link.is_empty() {
                ui.space(12.0);
                let label = match read_label(m) {
                    "Open" => "Open".to_owned(),
                    _ => format!("Read at {}", d.source_name(&m.source)),
                };
                let style = social::link_style();
                if social::link(ui, ("blog-read", index), &label, style, p.ink, true).clicked {
                    self.send(Message::OpenLink(m.link.clone()));
                }
            }
            ui.space(24.0);
        }
    }

    /// The songs of a release, which play from the one pressed.
    fn blog_tracks(&mut self, ui: &mut Ui, d: &Discovery, r: &Record) {
        let p = social::palette(ui);
        let width = ui.available_width();
        let head = ui.allocate(vec2(width, 38.0));
        social::kicker(ui, head.min + vec2(0.0, 12.0), "Tracks", p.ink);
        let tracks = match &d.tracks {
            None => {
                caption(ui, "Looking up tracks…");
                return;
            }
            Some(Err(error)) => {
                caption(ui, error);
                ui.space(8.0);
                let style = social::link_style();
                if social::link(ui, "blog-retry", "Try again", style, p.ink, true).clicked {
                    self.discover(A::Retry(r.key));
                }
                ui.space(8.0);
                if social::link(
                    ui,
                    "blog-search-it",
                    "Search Soundjam",
                    style,
                    p.soft,
                    false,
                )
                .clicked
                {
                    self.discover(A::Search(r.label()));
                }
                return;
            }
            Some(Ok(tracks)) => tracks,
        };
        let seconds: u64 = tracks.iter().map(|t| t.length).sum();
        let count = match tracks.len() {
            1 => "1 song".to_owned(),
            count => format!("{count} songs"),
        };
        let total = ui.layout_text(
            &format!("{count}  ·  {} min", (seconds + 30) / 60),
            &TextStyle::new(12.0),
        );
        let at = vec2(head.max.x - total.size.x, head.min.y + 11.0);
        ui.painter().text(at, &total, p.soft);
        social::rule(ui, false);
        let all = ui.make_id(("blog-tracks-all", r.key));
        let whole: bool = ui.ctx.get(all);
        let shown = if whole { tracks.len() } else { FIRST };
        for (index, t) in tracks.iter().take(shown).enumerate() {
            let area = ui.allocate(vec2(width, 36.0));
            social::rule(ui, false);
            if !area.expand(80.0).intersects(&ui.clip) && !ui.ctx.accessibility() {
                continue;
            }
            let id = ui.make_id(("blog-song", r.key, index));
            let name = if t.disc > 1 {
                format!("Disc {}  ·  {}", t.disc, t.name)
            } else {
                t.name.clone()
            };
            let response = social::hit(ui, id, area, &format!("{}. {name}", index + 1), 6.0);
            self.share_context(ui, &response, || crate::friends::Action::blog_song(r, t));
            let middle = area.center().y;
            if response.hovered {
                ui.painter().fill(area, 6.0, p.wash);
                ui.painter()
                    .icon(vec2(area.min.x + 11.0, middle), 11.0, Icon::Play, p.ink);
            } else {
                let number = ui.layout_text(&(index + 1).to_string(), &TextStyle::new(13.0));
                let at = vec2(
                    area.min.x + 18.0 - number.size.x,
                    middle - number.size.y * 0.5,
                );
                ui.painter().text(at, &number, p.soft);
            }
            let length = format!("{}:{:02}", t.length / 60, t.length % 60);
            let length = ui.layout_text(&length, &TextStyle::new(12.0));
            let right = area.max.x - length.size.x - 2.0;
            ui.painter()
                .text(vec2(right, middle - length.size.y * 0.5), &length, p.soft);
            let x = area.min.x + 30.0;
            let style = TextStyle::new(14.0).truncate((right - 12.0 - x).max(1.0));
            let name = ui.layout_text(&name, &style);
            ui.painter()
                .text(vec2(x, middle - name.size.y * 0.5), &name, p.ink);
            if response.clicked {
                self.discover(A::Track(r.key, index));
            }
        }
        if tracks.len() > shown {
            ui.space(10.0);
            let label = format!("Show all {}", tracks.len());
            let style = social::link_style();
            if social::link(ui, "blog-tracks-more", &label, style, p.soft, false).clicked {
                ui.ctx.set(all, true);
            }
        }
    }

    /// Who made a release, each leading to what else they made.
    fn blog_credits(&mut self, ui: &mut Ui, d: &Discovery, r: &Record) {
        let p = social::palette(ui);
        let style = social::link_style();
        let credits = match &d.notes {
            None if !r.artist.is_empty() && r.apple_id.is_some() => {
                ui.space(24.0);
                caption(ui, "Looking up credits…");
                return;
            }
            None => return,
            Some(Ok(notes)) => notes.credits.clone(),
            // Without the credits, at least who performs the songs.
            Some(Err(_)) => match &d.tracks {
                Some(Ok(songs)) => crate::discovery::catalog::performers(songs)
                    .into_iter()
                    .cloned()
                    .collect(),
                _ => Vec::new(),
            },
        };
        ui.space(28.0);
        if !credits.is_empty() {
            let head = ui.allocate(vec2(ui.available_width(), 26.0));
            social::kicker(ui, head.min, "Credits", p.ink);
            social::rule(ui, true);
        }
        let all = ui.make_id(("blog-credits-all", r.key));
        let whole: bool = ui.ctx.get(all);
        let shown = if whole { credits.len() } else { FIRST };
        for (index, c) in credits.iter().take(shown).enumerate() {
            let area = ui.allocate(vec2(ui.available_width(), 52.0));
            social::rule(ui, false);
            let id = ui.make_id(("blog-credit", r.key, index));
            let roles = if c.roles.is_empty() {
                "Recording artist".to_owned()
            } else {
                c.roles.join(", ")
            };
            let response = social::hit(ui, id, area, &format!("{}, {roles}", c.name), 6.0);
            if response.hovered {
                ui.painter().fill(area, 6.0, p.wash);
            }
            let room = area.width();
            let name = TextStyle::new(14.0).weight(Weight::Medium).truncate(room);
            social::put(ui, area.min + vec2(0.0, 8.0), &c.name, name, p.ink);
            let what = TextStyle::new(13.0).truncate(room);
            social::put(ui, area.min + vec2(0.0, 27.0), &roles, what, p.soft);
            if response.clicked {
                self.discover(A::ShowPerson(c.clone()));
            }
        }
        if credits.len() > shown {
            ui.space(10.0);
            let label = format!("Show all {}", credits.len());
            if social::link(ui, "blog-credits-more", &label, style, p.soft, false).clicked {
                ui.ctx.set(all, true);
            }
        }
        match &d.notes {
            Some(Ok(notes)) if !notes.url.is_empty() => {
                ui.space(10.0);
                let label = "All credits on MusicBrainz";
                if social::link(ui, "blog-musicbrainz", label, style, p.soft, false).clicked {
                    self.send(Message::OpenLink(notes.url.clone()));
                }
            }
            Some(Err(error)) => {
                ui.space(10.0);
                caption(ui, &format!("Additional credits unavailable. {error}"));
                ui.space(8.0);
                if social::link(
                    ui,
                    "blog-credits-retry",
                    "Try credits again",
                    style,
                    p.ink,
                    true,
                )
                .clicked
                {
                    self.discover(A::Retry(r.key));
                }
            }
            _ => {}
        }
    }

    /// What else someone credited on a release has made.
    fn blog_person(&mut self, ui: &mut Ui, d: &Discovery, name: &str) {
        let p = social::palette(ui);
        self.blog_bar(ui, d);
        social::rule(ui, true);
        ui.space(28.0);
        let mut beside =
            social::masthead(ui, name, &[("Related releases".to_owned(), false)], 120.0);
        if beside
            .link(ui, "blog-person-search", "Search Soundjam", p.soft)
            .clicked
        {
            self.discover(A::Search(name.to_owned()));
        }
        social::rule(ui, true);
        match &d.person {
            None => {
                ui.space(16.0);
                caption(ui, "Looking up releases…");
            }
            Some(Err(error)) => {
                ui.space(16.0);
                caption(ui, error);
            }
            Some(Ok(records)) => {
                for (index, r) in records.iter().enumerate() {
                    let area = ui.allocate(vec2(ui.available_width(), 52.0));
                    social::rule(ui, false);
                    if !area.expand(80.0).intersects(&ui.clip) && !ui.ctx.accessibility() {
                        continue;
                    }
                    let id = ui.make_id(("blog-related", index));
                    let response = social::hit(ui, id, area, &r.title, 6.0);
                    if response.hovered {
                        ui.painter().fill(area, 6.0, p.wash);
                    }
                    let middle = area.center().y;
                    let when = ui.layout_text(&r.date, &TextStyle::new(13.0));
                    let right = area.max.x - when.size.x;
                    ui.painter()
                        .text(vec2(right, middle - when.size.y * 0.5), &when, p.soft);
                    let style = TextStyle::new(15.0)
                        .weight(Weight::Semibold)
                        .truncate((right - 16.0 - area.min.x).max(1.0));
                    let title = ui.layout_text(&r.title, &style);
                    let at = vec2(area.min.x, middle - title.size.y * 0.5);
                    ui.painter().text(at, &title, p.ink);
                    if response.clicked {
                        self.discover(A::AddRelated(index));
                    }
                }
            }
        }
    }

    /// The field that adds a feed, with the name to give it once there is an
    /// address.
    fn blog_add(&mut self, ui: &mut Ui, d: &Discovery, named: bool) {
        let p = social::palette(ui);
        let width = ui.available_width();
        let ready = !d.address.trim().is_empty();
        let room = (width - 96.0).max(1.0);
        ui.space(16.0);
        let fill = p.wash;
        let height = std::mem::replace(&mut ui.ctx.theme.control_height, 34.0);
        let mut address = d.address.clone();
        let field = ui.add(
            TextEdit::new(&mut address)
                .hint("Add a website, RSS, Atom or newsletter address")
                .style(TextStyle::new(14.0))
                .flat(Corner::Radius(8.0), fill)
                .width(room),
        );
        self.text_editing |= field.focused;
        if field.changed() {
            self.discover(A::Address(address.clone()));
        }
        let mut entered = field.focused;
        if ready && named {
            ui.space(8.0);
            let mut name = d.name.clone();
            let naming = ui.add(
                TextEdit::new(&mut name)
                    .hint("Name it (optional)")
                    .style(TextStyle::new(14.0))
                    .flat(Corner::Radius(8.0), fill)
                    .width(room),
            );
            self.text_editing |= naming.focused;
            if naming.changed() {
                self.discover(A::Name(name));
            }
            entered |= naming.focused;
        }
        ui.ctx.theme.control_height = height;
        let style = social::link_style().weight(Weight::Semibold);
        let wide = social::measure(ui, "Subscribe", style).x;
        let at = vec2(field.rect.min.x + width - wide, field.rect.center().y - 8.0);
        let add = ui.make_id("blog-subscribe");
        let color = if ready { p.ink } else { p.soft };
        let pressed = ui.add_enabled(ready, |ui| {
            social::link_at(ui, add, at, "Subscribe", style, color, false).clicked
        });
        if ready && (pressed || (entered && ui.ctx.input.take_key(Key::Enter))) {
            self.discover(A::Subscribe(d.address.clone(), d.name.clone()));
        }
        ui.space(16.0);
    }

    /// The feeds the app knows of that are not subscribed to yet.
    fn blog_suggested(&mut self, ui: &mut Ui, d: &Discovery) {
        let p = social::palette(ui);
        let open: Vec<_> = SUGGESTIONS
            .iter()
            .filter(|(_, _, url)| !d.library.sources.iter().any(|s| s.url == *url))
            .collect();
        if open.is_empty() {
            return;
        }
        social::section(ui, "Suggested");
        let width = ui.available_width();
        let across = if width >= social::NARROW { 2 } else { 1 };
        let gap = social::GUTTER;
        let each = (width - gap * (across as f32 - 1.0)) / across as f32;
        for row in open.chunks(across) {
            social::rule(ui, false);
            let area = ui.allocate(vec2(width, 58.0));
            for (index, (name, topic, url)) in row.iter().enumerate() {
                let cell = rect(
                    area.min.x + (each + gap) * index as f32,
                    area.min.y,
                    each,
                    area.height(),
                );
                let middle = cell.center().y;
                let adding = d.loading.contains(*url);
                let label = if adding { "Adding…" } else { "Subscribe" };
                let style = social::link_style().weight(Weight::Semibold);
                let wide = social::measure(ui, label, style).x;
                let at = vec2(cell.max.x - wide, middle - 8.0);
                if adding {
                    social::put(ui, at, label, style, p.soft);
                } else {
                    ui.painter()
                        .icon(vec2(at.x - 11.0, middle), 13.0, Icon::Plus, p.ink);
                    let id = ui.make_id(("blog-suggested", *url));
                    let spoken = format!("Subscribe to {name}");
                    let place = Rect::from_min_size(at - vec2(20.0, 0.0), vec2(wide + 20.0, 16.0));
                    let response = social::hit(ui, id, place.expand2(vec2(4.0, 6.0)), &spoken, 6.0);
                    let color = if response.hovered {
                        p.ink
                    } else {
                        p.ink.fade(0.9)
                    };
                    social::put(ui, at, label, style, color);
                    if response.clicked {
                        self.discover(A::Subscribe((*url).into(), (*name).into()));
                    }
                }
                let room = (at.x - 36.0 - cell.min.x).max(1.0);
                let title = TextStyle::new(15.0).weight(Weight::Semibold).truncate(room);
                social::put(ui, vec2(cell.min.x, middle - 19.0), name, title, p.ink);
                let about = TextStyle::new(13.0).truncate(room);
                social::put(ui, vec2(cell.min.x, middle + 2.0), topic, about, p.soft);
            }
        }
        social::rule(ui, false);
    }

    /// Before there is any feed: what this page is for, the field that adds
    /// one, and a few to start with.
    fn blog_intro(&mut self, ui: &mut Ui, d: &Discovery) {
        social::masthead(ui, "Music Blogs", &[], 0.0);
        caption(ui, "A release feed from your favorite music writers.");
        self.blog_status(ui, d, false);
        ui.space(8.0);
        self.blog_add(ui, d, false);
        ui.space(12.0);
        self.blog_suggested(ui, d);
        ui.space(20.0);
        caption(ui, "Subscriptions stay on this Mac unless you enable folder sync. Soundjam checks feeds hourly while open, matches releases with Apple and requests credits from MusicBrainz when you open a release. You can turn off automatic refresh in Settings.");
    }

    fn blog_sources(&mut self, ui: &mut Ui, d: &Discovery) {
        let p = social::palette(ui);
        self.blog_bar(ui, d);
        let count = match d.library.sources.len() {
            1 => "1 subscription".to_owned(),
            count => format!("{count} subscriptions"),
        };
        let checking = if d.library.auto {
            "Checked hourly while Soundjam is open"
        } else {
            "Automatic refresh is off"
        };
        let dateline = [(count, false), (checking.to_owned(), false)];
        let mut tools = social::masthead(ui, "Sources", &dateline, 90.0);
        if !d.library.sources.is_empty()
            && tools
                .link(ui, "blog-refresh-all", "Refresh all", p.soft)
                .clicked
        {
            self.discover(A::Refresh(None));
        }
        social::rule(ui, true);
        self.blog_status(ui, d, false);
        if d.editing.is_none() {
            self.blog_add(ui, d, true);
            social::rule(ui, false);
        }
        ui.space(24.0);
        let width = ui.available_width();
        let across = match width {
            width if width >= 760.0 => 3,
            width if width >= 500.0 => 2,
            _ => 1,
        };
        let each = (width - 16.0 * (across as f32 - 1.0)) / across as f32;
        for row in d.library.sources.chunks(across) {
            // A tile being renamed or removed needs room for the question.
            let busy = row.iter().any(|s| {
                d.editing.as_ref() == Some(&s.url) || d.pending_remove.as_ref() == Some(&s.url)
            });
            let area = ui.allocate(vec2(width, if busy { 176.0 } else { 118.0 }));
            ui.space(16.0);
            for (index, s) in row.iter().enumerate() {
                let tile = rect(
                    area.min.x + (each + 16.0) * index as f32,
                    area.min.y,
                    each,
                    area.height(),
                );
                self.blog_tile(ui, d, s, tile);
            }
        }
        ui.space(20.0);
        self.blog_suggested(ui, d);
    }

    /// A feed subscribed to: its name set like the title of a paper, where it
    /// lives, and what it has brought.
    fn blog_tile(&mut self, ui: &mut Ui, d: &Discovery, s: &crate::discovery::Source, tile: Rect) {
        let p = social::palette(ui);
        let id = ui.make_id(("blog-source", &s.url));
        let response = social::hit(ui, id, tile, &format!("Read {}", s.name), 10.0);
        let edge = if response.hovered { 0.32 } else { 0.16 };
        ui.painter().stroke(tile, 10.0, 1.0, p.ink.alpha(edge));
        let x = tile.min.x + 18.0;
        let room = (tile.width() - 36.0).max(1.0);
        let style = social::serif(ui, 26.0)
            .weight(Weight::Medium)
            .truncate(room);
        social::put(ui, vec2(x, tile.min.y + 16.0), &s.name, style, p.ink);
        let lives = TextStyle::new(13.0).truncate(room);
        social::put(ui, vec2(x, tile.min.y + 52.0), host(&s.url), lives, p.soft);
        if response.clicked {
            self.discover(A::Source(Some(s.url.clone())));
        }
        let foot = tile.max.y - 24.0;
        let style = social::link_style();
        if d.editing.as_ref() == Some(&s.url) {
            let field = rect(x, tile.min.y + 84.0, room, 34.0);
            let mut name = d.name.clone();
            let height = std::mem::replace(&mut ui.ctx.theme.control_height, 34.0);
            let naming = ui.in_rect(("blog-rename", &s.url), field, |ui| {
                ui.add(
                    TextEdit::new(&mut name)
                        .hint(&s.name)
                        .style(TextStyle::new(14.0))
                        .flat(Corner::Radius(8.0), p.wash)
                        .width(room),
                )
            });
            ui.ctx.theme.control_height = height;
            self.text_editing |= naming.focused;
            if naming.changed() {
                self.discover(A::Name(name));
            }
            let save = social::link_at(
                ui,
                id.with("save"),
                vec2(x, foot - 8.0),
                "Save name",
                style,
                p.ink,
                true,
            );
            let entered = naming.focused && ui.ctx.input.take_key(Key::Enter);
            if save.clicked || entered {
                self.discover(A::SaveName);
            }
            let at = vec2(save.rect.max.x + 14.0, foot - 8.0);
            if social::link_at(ui, id.with("keep"), at, "Cancel", style, p.soft, false).clicked {
                self.discover(A::Page(Page::Sources));
            }
            return;
        }
        if d.pending_remove.as_ref() == Some(&s.url) {
            let ask = "Remove this feed and its mentions? Starred and played releases will stay.";
            let ask = social::clamped(ui, ask, TextStyle::new(13.0), room, 3);
            ui.painter().text(vec2(x, tile.min.y + 82.0), &ask, p.soft);
            let remove = social::link_at(
                ui,
                id.with("remove"),
                vec2(x, foot - 8.0),
                "Unsubscribe",
                style,
                p.ink,
                true,
            );
            if remove.clicked {
                self.discover(A::ConfirmRemove);
            }
            let at = vec2(remove.rect.max.x + 14.0, foot - 8.0);
            if social::link_at(ui, id.with("keep"), at, "Cancel", style, p.soft, false).clicked {
                self.discover(A::Remove(None));
            }
            return;
        }
        // What it has brought, or why it could not be read.
        let small = TextStyle::new(12.0);
        if let Some(error) = d.errors.get(&s.url) {
            let warn = crate::theme::colors::CONTENT_ORANGE;
            let retry = social::measure(ui, "Try again", style).x;
            let style = small.truncate((room - retry - 44.0).max(1.0));
            let wide = social::put(ui, vec2(x, foot - 7.0), error, style, warn).x;
            let at = vec2(x + wide + 10.0, foot - 8.0);
            let again = social::link_at(
                ui,
                id.with("again"),
                at,
                "Try again",
                social::link_style(),
                p.ink,
                true,
            );
            if again.clicked {
                self.discover(A::Refresh(Some(s.url.clone())));
            }
        } else {
            let now = chrono::Utc::now().timestamp();
            let wrote = |r: &&Record| r.mentions.iter().any(|m| m.source == s.url);
            let all = d.library.records.iter().filter(wrote).count();
            let news = d
                .library
                .records
                .iter()
                .filter(wrote)
                .filter(|r| d.fresh(r, now))
                .count();
            let mut at = vec2(x, foot - 7.0);
            if news > 0 {
                let style = small.weight(Weight::Bold);
                at.x += social::put(ui, at, &format!("{news} new"), style, p.accent).x;
                at.x += social::put(ui, at, "  ·  ", small, p.soft).x;
            }
            let count = match all {
                1 => "1 release".to_owned(),
                all => format!("{all} releases"),
            };
            let mut about = vec![count];
            if d.loading.contains(&s.url) {
                about.push("Reading…".into());
            } else if s.last > 0 {
                about.push(social::ago(s.last));
            }
            let style = small.truncate((tile.max.x - 44.0 - at.x).max(1.0));
            social::put(ui, at, &about.join("  ·  "), style, p.soft);
        }
        let more = id.with("more");
        let center = vec2(tile.max.x - 22.0, foot);
        let label = format!("Manage {}", s.name);
        let dots = social::icon_at(ui, more, center, Icon::Ellipsis, 18.0, &label, p.soft);
        social::menu(ui, &dots, 180.0, |ui| {
            for (label, action) in [
                ("Read", A::Source(Some(s.url.clone()))),
                ("Refresh", A::Refresh(Some(s.url.clone()))),
                ("Rename", A::Edit(s.url.clone())),
                ("Unsubscribe", A::Remove(Some(s.url.clone()))),
            ] {
                if ui.add(MenuItem::new(label)).clicked() {
                    ui.ctx.set_popup(more, false);
                    self.discover(action);
                }
            }
        });
    }

    fn discovery_settings(&self, ui: &mut Ui, d: &Discovery) {
        settings::group(ui, "Music Blogs", |ui| {
            if settings::switch(
                ui,
                "Automatic refresh",
                "Check subscriptions hourly while Soundjam is open.",
                d.library.auto,
            ) {
                self.discover(A::Auto);
            }
            settings::row(
                ui,
                "Historic releases",
                "Show older albums in Historic after this many years.",
                128.,
                |ui, _| {
                    MenuButton::new(&format!("{} years", d.library.years))
                        .chevron()
                        .menu_width(152.)
                        .show(ui, |ui| {
                            for y in [1, 2, 5, 10, 20] {
                                if ui
                                    .add(
                                        MenuItem::new(&if y == 1 {
                                            "1 year".into()
                                        } else {
                                            format!("{y} years")
                                        })
                                        .checked(d.library.years == y),
                                    )
                                    .clicked()
                                {
                                    self.discover(A::Years(y));
                                }
                            }
                        });
                },
            );
            settings::row(
                ui,
                "Play with",
                "External services open a release or a search in your browser.",
                180.,
                |ui, _| {
                    MenuButton::new(&d.library.service)
                        .chevron()
                        .menu_width(194.)
                        .show(ui, |ui| {
                            for &service in SERVICES {
                                if ui
                                    .add(
                                        MenuItem::new(service)
                                            .checked(service == d.library.service),
                                    )
                                    .clicked()
                                {
                                    self.discover(A::Service(service.into()));
                                }
                            }
                        });
                },
            );
            settings::row(
                ui,
                "Listening history",
                "Only releases played in Soundjam count. Clearing history keeps your stars.",
                144.,
                |ui, _| {
                    MenuButton::new("Clear history")
                        .chevron()
                        .menu_width(214.)
                        .show(ui, |ui| {
                            if ui.add(MenuItem::new("Clear listening history")).clicked() {
                                self.discover(A::ClearHistory);
                            }
                        });
                },
            );
        });
        settings::group(ui, "Folder sync", |ui| {
            if let Some(dir)=&d.library.sync.folder{
                if settings::button(ui,if d.syncing{"Checking folder…"}else{&d.sync_status},&dir.display().to_string(),"Sync now"){self.discover(A::SyncNow);}
                if settings::button(ui,"Disconnect this Mac","Existing files stay in the folder.","Stop syncing"){self.discover(A::StopSync);}
            }else if settings::button(ui,"Sync between Macs","Choose the same private iCloud Drive folder on each Mac. Soundjam shares feed addresses, names, stars and listening history as readable files. Only use a folder you control.","Choose folder"){
                self.discover(A::ChooseFolder);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use crate::discovery::catalog::{Credit, Notes, Song};
    use crate::discovery::{Discovery, Mention, Page, Record, Source};
    use crate::glass::preview_tests::{preview_app, save_preview, services};
    use rust_glass::headless::Headless;
    use rust_glass::prelude::*;

    const SOURCES: [(&str, &str); 3] = [
        ("Weekly Journal", "https://weekly.example/feed"),
        ("Tape Hiss", "https://tapehiss.example/rss"),
        ("Low Tide Review", "https://lowtide.example/feed"),
    ];

    /// A release written about `days` ago by each of `mentions`: the source, then
    /// its headline. It comes out `out` days from today.
    fn release(
        key: u64,
        title: &str,
        artist: &str,
        out: i64,
        days: i64,
        mentions: &[(usize, &str)],
    ) -> Record {
        let now = chrono::Local::now();
        let date = now.date_naive() + chrono::Duration::days(out);
        Record {
            key,
            title: title.into(),
            artist: artist.into(),
            date: date.format("%Y-%m-%d").to_string(),
            mentions: mentions
                .iter()
                .enumerate()
                .map(|(index, (source, headline))| Mention {
                    source: SOURCES[*source].1.into(),
                    link: format!("{}/{key}", SOURCES[*source].1),
                    headline: (*headline).into(),
                    published: now.timestamp() - (days + index as i64) * 86_400 - 3600,
                    excerpt: if index == 0 && key == 1 {
                        "A closer look at how this quartet made their debut record: in one room, mostly live, and in no hurry at all.".into()
                    } else {
                        String::new()
                    },
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    /// What a few weeks of reading leave: releases several sources wrote
    /// about, some still to come out, some played already.
    fn sample(d: &mut Discovery) {
        let now = chrono::Utc::now().timestamp();
        d.library.sources = SOURCES
            .iter()
            .map(|(name, url)| Source {
                name: (*name).into(),
                url: (*url).into(),
                last: now - 720,
                changed: 1,
            })
            .collect();
        d.errors
            .insert(SOURCES[2].1.into(), "Couldn’t refresh".into());
        d.library.records = vec![
            release(
                1,
                "Across the Water",
                "Skyline",
                0,
                0,
                &[
                    (0, "Skyline’s debut arrives sounding ten years settled"),
                    (
                        1,
                        "The best first record of the winter was made in one room",
                    ),
                    (2, "Five songs to start with from Across the Water"),
                ],
            ),
            release(
                2,
                "Salt & Ceremony",
                "Marrow Club",
                -3,
                1,
                &[(
                    1,
                    "Marrow Club trade the guitars for a church organ, and win",
                )],
            ),
            release(
                3,
                "Tidewater",
                "Mara Sol",
                -5,
                2,
                &[(2, "Forty minutes of patient, sunlit house from Mara Sol")],
            ),
            release(
                4,
                "Paper Lanterns",
                "June Okafor",
                -6,
                2,
                &[(0, "June Okafor writes the quiet record she kept promising")],
            ),
            release(
                5,
                "Small Hours, Big Rooms",
                "Caro Vance",
                -8,
                3,
                &[(0, "Four friends, one tape machine, and a very good weekend")],
            ),
            release(
                6,
                "Hold Music",
                "Dial Tone Choir",
                8,
                1,
                &[(1, "Dial Tone Choir announce Hold Music")],
            ),
            release(
                7,
                "Greenhouse Tapes",
                "Fennel & Rye",
                15,
                4,
                &[(0, "Fennel & Rye return in the new year")],
            ),
            release(
                8,
                "Night Swimming Lessons",
                "Ottoline",
                -20,
                12,
                &[(0, "Ottoline learn to float")],
            ),
            release(
                9,
                "Chromatic Studies",
                "Studio Aurora",
                -25,
                14,
                &[(2, "A study in colour"), (0, "Studio Aurora, in full")],
            ),
            release(
                10,
                "Slow Television",
                "The Harbour Lights",
                -30,
                16,
                &[(1, "The Harbour Lights slow everything down")],
            ),
            release(
                11,
                "Quiet Hours",
                "Studio Aurora",
                -110,
                40,
                &[(0, "Review of Quiet Hours")],
            ),
        ];
        d.library.records[7].starred = true;
        d.library.records[10].played = now - 4 * 86_400;
        d.tracks = Some(Ok([
            "Ferry Lights",
            "Across the Water",
            "Slow Tide",
            "Harbour Song",
            "Low Sun",
            "Borrowed Coat",
            "Saltwater Hymn",
            "Night Crossing",
            "Lanterns",
            "The Long Way Round",
        ]
        .iter()
        .enumerate()
        .map(|(index, name)| Song {
            id: index.to_string(),
            artist: None,
            name: (*name).into(),
            length: 175 + index as u64 * 17,
            disc: 1,
        })
        .collect()));
        d.notes = Some(Ok(Notes {
            credits: [
                ("Ana Reyes", "vocals, guitar"),
                ("Tom Okada", "drums"),
                ("Priya Nair", "producer"),
            ]
            .iter()
            .map(|(name, role)| Credit {
                name: (*name).into(),
                id: (*name).into(),
                roles: vec![(*role).into()],
            })
            .collect(),
            label: "Harbour Records".into(),
            url: "https://musicbrainz.org/release/example".into(),
            links: vec![],
        }));
    }

    #[tokio::test]
    #[ignore = "requires a GPU, uses synthetic releases"]
    async fn manual_play_preview() {
        let services = services().await;
        for (w, h) in [(1180, 1500), (390, 844)] {
            let mut app = preview_app(services.clone());
            let mut host = Headless::new(w, h, 1.).unwrap();
            host.ctx.set_accessibility(true);
            app.setup(&mut host.ctx);
            for (name, page) in [
                ("intro", Page::Feed),
                ("feed", Page::Feed),
                ("album", Page::Detail(1)),
                ("settings", Page::Settings),
                ("sources", Page::Sources),
                ("grid", Page::Feed),
                ("list", Page::Feed),
            ] {
                {
                    let mut state = app.app.lock();
                    state.screen = crate::Screen::ManualPlay;
                    state.dark = w > 400;
                    let d = &mut state.discovery;
                    d.page = page;
                    d.library.crate_view = name == "grid";
                    if name == "feed" {
                        sample(d);
                    }
                    if name == "list" {
                        d.library.crate_view = false;
                        d.filter = crate::discovery::Filter::New;
                    }
                }
                host.settle(&mut app, 0.45);
                save_preview(&host, w, h, &format!("manual-{w}-{name}"));
                let displayed = |text: &str| {
                    host.ctx
                        .access_nodes()
                        .iter()
                        .any(|n| n.label.contains(text))
                };
                match name {
                    // Before any feed, the page offers those it knows.
                    "intro" => assert!(displayed("Subscribe to Pitchfork")),
                    // The release three sources wrote about opens the page.
                    "feed" | "grid" => {
                        assert!(displayed("Skyline Across the Water"));
                        assert!(displayed("Dial Tone Choir Hold Music"));
                    }
                    "album" => assert!(displayed("3. Slow Tide")),
                    "sources" => assert!(displayed("Read Tape Hiss")),
                    // A list leaves out what is still to come out.
                    "list" => assert!(!displayed("Dial Tone Choir Hold Music")),
                    _ => {}
                }
            }
        }
        services.engine.shutdown();
    }
}
