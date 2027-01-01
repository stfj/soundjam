//! Local release inbox and artist subscriptions.
use super::{form, GlassApp};
use crate::{
    following::{Action, Following, Notice, Tab},
    widgets, App, Message,
};
use rust_glass::{accessibility::Role, prelude::*};

fn caption(ui: &mut Ui, text: &str) {
    ui.styled_text(
        text,
        TextStyle::new(13.).wrap(ui.available_width()),
        ui.surface.secondary_color(),
    );
}

impl GlassApp {
    pub(super) fn draw_following(&mut self, ui: &mut Ui, app: &App) {
        let f = &app.following;
        let count = f.library.artists.len();
        let artists = if count == 1 {
            "1 artist".to_owned()
        } else {
            format!("{count} artists")
        };
        let subtitle = format!("{artists}  ·  {} new", f.unread);
        widgets::page_title(
            ui,
            "Following",
            (count > 0).then_some(subtitle.as_str()),
            app.dark,
        );
        let apple = app.services.apple.read().is_some();
        let width = ui.available_width().min(super::settings::PAGE);
        ui.vertical(width, |ui| {
            if count > 0 {
                ui.horizontal(|ui| {
                    for (tab, name) in [
                        (Tab::Releases, "Releases"),
                        (Tab::New, "New"),
                        (Tab::Artists, "Artists"),
                    ] {
                        let button = Button::new(name).small();
                        let button = if tab == f.tab { button.prominent() } else { button };
                        if ui.add(button).clicked() {
                            self.send(Message::Following(Action::Tab(tab)));
                        }
                    }
                });
            }
            if !apple {
                caption(ui, "Connect Apple Music to find artists and check for releases.");
            }
            if !f.error.is_empty() {
                caption(ui, &f.error);
            }
            if count == 0 || f.tab == Tab::Artists {
                if count == 0 {
                    widgets::section_title(ui, "Get new release alerts", app.dark);
                }
                caption(
                    ui,
                    "Search here or use the bell on an artist’s page. Alerts appear on this device.",
                );
                self.following_artists(ui, f, app.dark, apple);
                return;
            }
            self.following_releases(ui, f, apple, app.dark);
        });
    }

    fn following_releases(&mut self, ui: &mut Ui, f: &Following, apple: bool, dark: bool) {
        use chrono::Datelike;
        let checking = apple && f.busy();
        ui.horizontal(|ui| {
            if ui.add_enabled(apple && !checking, |ui| {
                ui.add(Button::new(if checking { "Checking…" } else { "Check Now" }).small())
                    .clicked()
            }) {
                self.send(Message::Following(Action::Refresh));
            }
            if f.unread > 0 && form::link(ui, "Mark all read") {
                self.send(Message::Following(Action::MarkAll));
            }
        });
        if !f.failed.is_empty() {
            caption(
                ui,
                "Some artists couldn’t be checked. Use Check Now to retry.",
            );
        } else if !f.last_check.is_empty() {
            let checked = format!(
                "Checked at {}  ·  Updates hourly while Soundjam is open",
                f.last_check
            );
            caption(ui, &checked);
        }
        if f.tab == Tab::New && f.unread == 0 {
            caption(ui, "You’re caught up. New releases will appear here.");
            return;
        }
        if f.order.is_empty() && !checking {
            caption(ui, "No releases yet. Choose Artists to manage your alerts.");
        }
        let mut month = None;
        for id in &f.order {
            let n = &f.library.notices[id];
            if f.tab == Tab::New && !n.unread {
                continue;
            }
            let date = n.release.date;
            let key = (date.year(), date.month());
            if month != Some(key) {
                ui.space(12.);
                widgets::section_title(ui, &date.format("%B %Y").to_string(), dark);
                month = Some(key);
            }
            self.following_release(ui, n, dark);
        }
    }

    fn following_release(&mut self, ui: &mut Ui, notice: &Notice, dark: bool) {
        let r = &notice.release;
        let area = ui.allocate(vec2(ui.available_width(), 88.));
        let id = ui.make_id(("following-release", &r.id));
        let response = ui.interact(id, area, Sense::Click);
        ui.focusable(id);
        let date = r.date.format("%b %-d").to_string();
        let status = if notice.unread {
            format!("NEW  ·  {date}")
        } else {
            date
        };
        if let Some(node) = ui.access(id, Role::Button, area) {
            node.label(format!("{status}, {} by {}", r.title, r.artist));
        }
        let visible = area.intersects(&ui.clip);
        self.request_visible_artwork(visible, r.artwork.as_ref());
        if visible {
            let ink = ui.surface.text_color();
            let soft = ui.surface.secondary_color();
            let accent = ui.ctx.theme.accent;
            let fill = if notice.unread {
                accent.alpha(0.09)
            } else {
                ink.alpha(0.035)
            };
            ui.painter().fill(
                area,
                Corner::Radius(13.),
                if response.hovered {
                    ink.alpha(0.1)
                } else {
                    fill
                },
            );
            let art = rect(area.min.x + 10., area.min.y + 10., 68., 68.);
            widgets::cover(ui, art, self.listed_artwork(r.artwork.as_ref()), 7., dark);
            let room = (area.width() - 126.).max(1.);
            for (line, y, size, weight, color) in [
                (
                    &status,
                    10.,
                    12.,
                    Weight::Semibold,
                    if notice.unread { accent } else { soft },
                ),
                (&r.title, 31., 16., Weight::Semibold, ink),
                (&r.artist, 55., 14., Weight::Regular, soft),
            ] {
                let text =
                    ui.layout_text(line, &TextStyle::new(size).weight(weight).truncate(room));
                ui.painter().text(area.min + vec2(90., y), &text, color);
            }
            ui.painter().icon(
                vec2(area.max.x - 17., area.center().y),
                14.,
                Icon::ChevronRight,
                soft,
            );
        }
        ui.focus_ring(id, area, Corner::Radius(13.));
        self.album_context(ui, &response, &r.id, &r.title, &r.artist);
        if response.clicked {
            self.send(Message::Following(Action::Open(r.id.clone())));
        }
    }

    fn following_artists(&mut self, ui: &mut Ui, f: &Following, dark: bool, apple: bool) {
        let mut query = f.query.clone();
        let search = form::field(ui, "", &mut query, "Artist name");
        self.text_editing |= search.focused;
        if search.changed() {
            self.send(Message::Following(Action::Query(query.clone())));
        }
        let ready = apple && !f.searching && !query.trim().is_empty();
        ui.horizontal(|ui| {
            if ui.add_enabled(ready, |ui| {
                ui.add(
                    Button::new(if f.searching {
                        "Searching…"
                    } else {
                        "Find Artists"
                    })
                    .icon(Icon::Search)
                    .small()
                    .prominent(),
                )
                .clicked()
            }) || (ready
                && search.focused
                && ui.ctx.input.take_key(rust_glass::input::Key::Enter))
            {
                self.send(Message::Following(Action::Search));
            }
            if !query.is_empty() && form::link(ui, "Clear") {
                self.send(Message::Following(Action::Query(String::new())));
            }
        });
        if let Some(items) = &f.matches {
            if items.is_empty() {
                caption(ui, "No artists found. Try another name.");
            }
            for item in items {
                self.following_artist(ui, &item.id, &item.title, f.follows(&item.id), Some(item));
            }
        }
        if !f.library.artists.is_empty() {
            ui.space(12.);
            widgets::section_title(ui, "Followed artists", dark);
            let mut list: Vec<_> = f.library.artists.iter().collect();
            list.sort_by_cached_key(|(_, artist)| artist.name.to_lowercase());
            for (id, artist) in list {
                self.following_artist(ui, id, &artist.name, true, None);
            }
        }
    }

    fn following_artist(
        &mut self,
        ui: &mut Ui,
        id: &str,
        name: &str,
        on: bool,
        item: Option<&am_applemusic::search::Item>,
    ) {
        let result = item.is_some();
        let area = ui.allocate(vec2(ui.available_width(), 46.));
        let key = ui.make_id(("followed-artist", id, result));
        let left = rect(
            area.min.x,
            area.min.y,
            (area.width() - 108.).max(1.),
            area.height(),
        );
        let row = ui.interact(key, left, Sense::Click);
        ui.focusable(key);
        let genre = item.map(|i| i.subtitle.as_str()).unwrap_or_default();
        if let Some(node) = ui.access(key, Role::Button, left) {
            if genre.is_empty() {
                node.label(name);
            } else {
                node.label(format!("{name}, {genre}"));
            }
        }
        if row.hovered {
            let wash = ui.surface.text_color().alpha(0.06);
            ui.painter().fill(left, Corner::Radius(8.), wash);
        }
        let mut x = left.min.x + 4.;
        if let Some(art) = item.and_then(|i| i.artwork.as_ref()) {
            let visible = left.intersects(&ui.clip);
            self.request_visible_artwork(visible, Some(art));
            if visible {
                let portrait = rect(x, left.min.y + 4., 38., 38.);
                let dark = ui.ctx.theme.dark;
                widgets::cover(ui, portrait, self.listed_artwork(Some(art)), 19., dark);
            }
            x += 48.;
        }
        let width = (left.max.x - x - 8.).max(1.);
        let ink = ui.surface.text_color();
        let label = ui.layout_text(
            name,
            &TextStyle::new(15.).weight(Weight::Medium).truncate(width),
        );
        let mut center = left.center().y;
        if !genre.is_empty() {
            center -= 8.;
            let soft = ui.surface.secondary_color();
            let detail = ui.layout_text(genre, &TextStyle::new(12.).truncate(width));
            ui.painter().text(vec2(x, center + 10.), &detail, soft);
        }
        ui.painter()
            .text(vec2(x, center - label.size.y * 0.5), &label, ink);
        ui.focus_ring(key, left, Corner::Radius(8.));
        if row.clicked {
            self.send(Message::OpenArtistPage {
                id: id.into(),
                name: name.into(),
            });
        }
        let right = rect(area.max.x - 102., area.min.y + 6., 102., 34.);
        ui.row_in_rect(("follow-artist", id, result), right, |ui| {
            if on && result {
                caption(ui, "Following");
            } else if on {
                if ui.add(Button::new("Unfollow").small()).clicked() {
                    self.send(Message::Following(Action::Unfollow(id.into())));
                }
            } else if ui
                .add(Button::new("Follow").small().icon(Icon::Bell))
                .clicked()
            {
                self.send(Message::Following(Action::Follow(id.into(), name.into())));
            }
        });
    }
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
            let target = match tab {
                Tab::Releases => continue,
                Tab::New => "NEW",
                Tab::Artists => "Follow",
            };
            let at = host
                .ctx
                .access_nodes()
                .iter()
                .find(|n| n.focusable && (n.label == target || n.label.starts_with("NEW  ·")))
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
