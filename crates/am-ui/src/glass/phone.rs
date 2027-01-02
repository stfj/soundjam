//! Narrow windows, laid out like Music on an iPhone: five tabs, rows of covers
//! that scroll sideways and a library made of a list of pages.

use am_applemusic::home::HomeItem;
use am_config::WindowButtons;
use rust_glass::accessibility::Action;
use rust_glass::input::Key;
use rust_glass::prelude::*;
use rust_glass::widgets::scroll::{scroll_offset, scroll_to};
use rust_glass::widgets::tab_bar::TabBar;

use super::GlassApp;
use crate::chrome::TITLE_BAR;
use crate::lang::tr;
use crate::theme::{colors, rounded, spacing, Metrics};
use crate::{widgets, App, Message, Screen};

pub(super) const TABS: [(Icon, &str, Screen); 5] = [
    (Icon::Home, "Home", Screen::Home),
    (Icon::Grid, "New", Screen::Browse),
    (Icon::Radio, "Radio", Screen::Radio),
    (Icon::MusicLibrary, "Library", Screen::Library),
    (Icon::Search, "Search", Screen::Search),
];

/// The pages behind the Library tab.
const LIBRARY: [(Icon, &str, Screen); 11] = [
    (Icon::Layers, "Queue", Screen::Queue),
    (Icon::Folder, "Playlists", Screen::Playlists),
    (Icon::User, "Artists", Screen::Artists),
    (Icon::Grid, "Albums", Screen::Albums),
    (Icon::Music, "Songs", Screen::Songs),
    (Icon::Heart, "Favourites", Screen::Favourites),
    (Icon::Download, "Downloaded", Screen::Downloaded),
    (Icon::Flash, "My Stations", Screen::Stations),
    (Icon::Eye, "History", Screen::History),
    (Icon::Calendar, "Recently Added", Screen::RecentlyAdded),
    (Icon::Window, "Local Songs", Screen::LocalSongs),
];

const SOCIAL: [(Icon, &str, Screen); 3] = [
    (Icon::MusicLibrary, "Music Blogs", Screen::ManualPlay),
    (Icon::Mail, "Friends", Screen::Friends),
    (Icon::Bell, "Following", Screen::Following),
];

pub(super) const CARD: f32 = 156.0;
const GAP: f32 = 12.0;
const ROW: f32 = 50.0;
const AVATAR: f32 = 36.0;
/// The cards at the top of Home: the cover, and the words below it.
const HERO: Vec2 = vec2(240.0, 324.0);
const BACK: f32 = 32.0;

/// The tab a page belongs to. The others keep the tab they were opened from.
pub(super) fn tab_of(screen: &Screen) -> Option<usize> {
    if matches!(screen, Screen::SmartPlaylist(_)) {
        return Some(3);
    }
    TABS.iter()
        .position(|(_, _, page)| page == screen)
        .or_else(|| {
            LIBRARY
                .iter()
                .chain(&SOCIAL)
                .any(|(_, _, page)| page == screen)
                .then_some(3)
        })
}

/// Pages one gets into from another page, without a way back of their own.
fn needs_back(app: &App) -> bool {
    match &app.screen {
        Screen::Settings => app.preferences.page.is_none(),
        Screen::Album(_)
        | Screen::Playlist(_)
        | Screen::DownloadedGroup(_)
        | Screen::Artist(_)
        | Screen::Diagnostics => false,
        screen => !TABS.iter().any(|(_, _, page)| page == screen),
    }
}

/// Where the arrow back goes in the strip of the title, clear of the window
/// buttons.
fn back_area(buttons: WindowButtons) -> Rect {
    let left = if cfg!(target_os = "android") {
        12.0
    } else {
        match buttons {
            WindowButtons::Mac => 88.0,
            WindowButtons::Windows | WindowButtons::System => 12.0,
        }
    };
    rect(
        left,
        if cfg!(target_os = "android") {
            28.0
        } else {
            (TITLE_BAR - BACK) * 0.5
        },
        BACK,
        BACK,
    )
}

/// The end of the strip taken by the arrow back, where the window isn't dragged.
pub(super) fn back_inset(app: &App, metrics: Metrics, buttons: WindowButtons) -> f32 {
    if metrics.compact && needs_back(app) {
        back_area(buttons).max.x + 4.0
    } else {
        0.0
    }
}

impl GlassApp {
    pub(super) fn draw_compact_tabs(&mut self, ctx: &mut Context, metrics: Metrics) {
        let mut selected = self.nav_index;
        let center = vec2(ctx.screen.center().x, metrics.tab_y + 33.0);
        let items = TABS.map(|(icon, name, _)| (icon, tr(name)));
        let bar = TabBar::new(&mut selected, &items).max_width(metrics.player_width);
        let id = Id::new("liquid-tabs");
        let changed = bar.show_at(ctx, id, center);
        // Another tap on the open tab goes back to its first page.
        let tapped = ctx.is_active(id)
            && ctx.input.released
            && ctx
                .input
                .pointer
                .is_some_and(|p| (p - ctx.input.press_origin).length() < 6.0);
        let asked = ctx.access_requested(id.with(("tab", selected)), &Action::Click)
            || (ctx.shows_focus(id)
                && (ctx.input.take_key(Key::Enter) || ctx.input.take_key(Key::Space)));
        if changed || tapped || asked {
            self.nav_index = selected;
            self.send(Message::Navigate(TABS[selected].2.clone()));
            ctx.request_relayout();
        }
    }

    /// The arrow back beside the window buttons.
    pub(super) fn draw_compact_back(&mut self, ctx: &mut Context, app: &App) {
        if !needs_back(app) {
            return;
        }
        let area = back_area(self.window_buttons);
        let dark = app.dark || app.screen == Screen::Lyrics;
        region(ctx, "compact-back", area, |ui| {
            let id = ui.make_id("back");
            let response = ui.interact(id, area, Sense::Click);
            ui.ctx.focusable(id);
            ui.ctx.access_label(id, tr("Back"));
            let ink = colors::label(dark);
            let fill = ink.alpha(if response.hovered { 0.16 } else { 0.08 });
            ui.painter().fill(area, Corner::Capsule, fill);
            ui.painter()
                .icon(area.center(), 17.0, Icon::ChevronLeft, ink);
            ui.focus_ring(id, area, Corner::Capsule);
            if response.clicked {
                self.send(if app.history.is_empty() {
                    Message::Navigate(Screen::Library)
                } else {
                    Message::Back
                });
            }
        });
    }

    /// The picture of the account at the end of the title of a tab.
    pub(super) fn compact_account(&mut self, ui: &mut Ui, app: &App) {
        if !TABS.iter().any(|(_, _, page)| *page == app.screen) {
            return;
        }
        let at = ui.next_pos();
        let left = at.x + ui.available_width()
            - AVATAR
            - if cfg!(target_os = "android") {
                48.0
            } else {
                0.0
            };
        let area = rect(left, at.y + 3.0, AVATAR, AVATAR);
        #[cfg(target_os = "android")]
        {
            let settings = area.translate(vec2(44.0, 0.0));
            let id = ui.make_id("compact-settings");
            let response = ui.interact(id, settings, Sense::Click);
            ui.ctx.access_label(id, tr("Settings"));
            ui.painter()
                .icon(settings.center(), 19.0, Icon::Gear, colors::label(app.dark));
            if response.clicked {
                self.send(Message::Navigate(Screen::Settings));
            }
        }
        let id = ui.make_id("compact-account");
        let response = ui.interact(id, area, Sense::Click);
        ui.ctx.focusable(id);
        ui.ctx.access_label(id, tr("Account"));
        let avatar = app.avatar();
        self.request_visible_artwork(area.intersects(&ui.clip), avatar);
        let ink = colors::label(app.dark);
        match self.listed_artwork(avatar) {
            Some(image) => widgets::cover(ui, area, Some(image), AVATAR * 0.5, app.dark),
            None => {
                ui.painter().fill(area, Corner::Capsule, ink.alpha(0.1));
                ui.painter().icon(area.center(), 19.0, Icon::User, ink);
            }
        }
        if response.hovered {
            ui.painter().fill(area, Corner::Capsule, ink.alpha(0.1));
        }
        ui.focus_ring(id, area, Corner::Capsule);
        if response.clicked {
            self.send(Message::Navigate(Screen::Account));
        }
    }

    /// A row of cards that scrolls sideways out of both edges of the window.
    /// With a mouse two arrows show over it.
    pub(super) fn strip(
        &mut self,
        ui: &mut Ui,
        key: usize,
        count: usize,
        card: Vec2,
        mut draw: impl FnMut(&mut Self, &mut Ui, usize),
    ) {
        const ID: &str = "strip";
        let start = ui.next_pos();
        let width = ui.available_width();
        let view = rect(
            start.x - spacing::XL,
            start.y,
            width + 2.0 * spacing::XL,
            card.y,
        );
        let total = count as f32 * (card.x + GAP) - GAP + 2.0 * spacing::XL;
        ui.in_rect(("strip", key), view, |ui| {
            let most = (total - view.width()).max(0.0);
            let offset = scroll_offset(ui, ID).x.clamp(0.0, most);
            ScrollArea::horizontal()
                .id(ID)
                .width(view.width())
                .height(card.y)
                .show(ui, |ui| {
                    ui.spacing = 0.0;
                    let row = ui.allocate(vec2(total, card.y));
                    for index in 0..count {
                        let x = row.min.x + spacing::XL + index as f32 * (card.x + GAP);
                        let area = rect(x, row.min.y, card.x, card.y);
                        if area.max.x > view.min.x && area.min.x < view.max.x {
                            ui.in_rect(("card", index), area, |ui| draw(self, ui, index));
                        }
                    }
                });
            let over = ui.ctx.input.pointer.is_some_and(|at| view.contains(at));
            if most < 1.0 || !over || !view.intersects(&ui.clip) {
                return;
            }
            let step = ((view.width() - spacing::XL) / (card.x + GAP)).floor();
            let step = step.max(1.0) * (card.x + GAP);
            let middle = view.min.y + card.x.min(card.y) * 0.5;
            for (x, icon, name, to, shown) in [
                (
                    view.min.x + 24.0,
                    Icon::ChevronLeft,
                    tr("Previous"),
                    offset - step,
                    offset > 1.0,
                ),
                (
                    view.max.x - 24.0,
                    Icon::ChevronRight,
                    tr("Next"),
                    offset + step,
                    offset < most - 1.0,
                ),
            ] {
                if !shown {
                    continue;
                }
                let area = Rect::from_center_size(vec2(x, middle), vec2(32.0, 32.0));
                let id = ui.make_id(("strip-arrow", name));
                let response = ui.interact(id, area, Sense::Click);
                ui.ctx.access_label(id, name);
                let fill = if response.hovered { 0.72 } else { 0.5 };
                ui.painter().fill(area, Corner::Capsule, Color::black(fill));
                ui.painter().icon(area.center(), 16.0, icon, Color::WHITE);
                if response.clicked {
                    scroll_to(ui, ID, vec2(to.clamp(0.0, most), 0.0));
                    ui.ctx.request_repaint();
                }
            }
        });
        ui.allocate(vec2(width, card.y));
    }

    /// A shelf of Home, New or Radio as a strip.
    pub(super) fn draw_strip_shelf(
        &mut self,
        ui: &mut Ui,
        app: &App,
        key: usize,
        items: &[HomeItem],
        hero: bool,
        videos: bool,
    ) {
        let width = ui.available_width();
        if hero {
            self.strip(ui, key, items.len(), HERO, |me, ui, index| {
                me.hero_card(ui, app, &items[index]);
            });
        } else if videos {
            let card = (width * 0.8).min(300.0);
            let size = vec2(card, card * 9.0 / 16.0 + 52.0);
            self.strip(ui, key, items.len(), size, |me, ui, index| {
                me.draw_wide_card(ui, app, "", &items[index], 16.0 / 9.0);
            });
        } else {
            let size = vec2(CARD, CARD + 62.0);
            self.strip(ui, key, items.len(), size, |me, ui, index| {
                me.draw_home_card(ui, app, &items[index]);
            });
        }
    }

    /// The cover runs on under the words, darker.
    fn hero_card(&mut self, ui: &mut Ui, app: &App, item: &HomeItem) {
        let response = ui.allocate_response(HERO, Sense::Click);
        let area = response.rect;
        let corner = Corner::Radius(rounded::COVER + 4.0);
        ui.ctx.focusable(response.id);
        ui.ctx.access_label(response.id, &item.title);
        let visible = area.intersects(&ui.clip);
        self.request_card_artwork(visible, item.artwork.as_ref());
        self.home_item_context(ui, &response, item);
        if response.clicked() {
            self.open_home_item(item);
        }
        if !visible {
            return;
        }
        let side = HERO.x;
        let cover = rect(area.min.x, area.min.y, side, side);
        ui.painter()
            .fill(area, corner, colors::label(app.dark).alpha(0.08));
        if let Some(image) = self.listed_artwork(item.artwork.as_ref()) {
            // The last rows of the picture, drawn out to the bottom.
            let end = rect(0.0, 0.96, 1.0, 0.04);
            ui.painter().image(area, corner, image, end, Color::WHITE);
            let whole = rect(0.0, 0.0, 1.0, 1.0);
            ui.painter()
                .image(cover, corner, image, whole, Color::WHITE);
            let square = rect(area.min.x, cover.max.y - 14.0, side, 14.0);
            ui.painter()
                .image(square, Corner::Radius(0.0), image, end, Color::WHITE);
        }
        let shade = rect(area.min.x, cover.max.y - 60.0, side, HERO.y - side + 60.0);
        ui.painter().gradient(
            shade,
            corner,
            Color::black(0.0),
            Color::black(0.72),
            vec2(0.0, 1.0),
        );
        if response.hovered {
            ui.painter().fill(area, corner, Color::white(0.06));
        }
        let left = area.min.x + 14.0;
        let room = side - 28.0;
        let style = TextStyle::new(16.0).weight(Weight::Semibold).truncate(room);
        let title = ui.layout_text(&item.title, &style);
        ui.painter()
            .text(vec2(left, cover.max.y + 18.0), &title, Color::WHITE);
        let words = super::home::subtitle(item);
        let words = ui.layout_text(&words, &TextStyle::new(14.0).truncate(room));
        ui.painter()
            .text(vec2(left, cover.max.y + 42.0), &words, Color::white(0.78));
        ui.focus_ring(response.id, area, corner);
    }

    /// The Library tab: a list of pages, then the last albums.
    pub(super) fn draw_compact_library(&mut self, ui: &mut Ui, app: &App, metrics: Metrics) {
        widgets::page_title(ui, tr("Library"), None, app.dark);
        let (ink, soft) = (colors::label(app.dark), colors::secondary(app.dark));
        let tint = crate::song_tone::accent(colors::SYSTEM_BLUE);
        let width = ui.available_width();
        for (social, items) in [(false, LIBRARY.as_slice()), (true, SOCIAL.as_slice())] {
            if social {
                ui.space(spacing::XL);
                widgets::section_title(ui, "Social", app.dark);
            }
            let list = ui.allocate(vec2(width, ROW * items.len() as f32));
            for (index, (icon, name, screen)) in items.iter().enumerate() {
                let row = rect(list.min.x, list.min.y + index as f32 * ROW, width, ROW);
                let id = ui.make_id(("library-row", social, index));
                let response = ui.interact(id, row, Sense::Click);
                ui.focusable(id);
                let (title, unread) = match screen {
                    Screen::Friends => ("Friends".to_string(), app.friends.unread.len()),
                    Screen::Following => (app.following.label(), 0),
                    _ => (tr(name).to_string(), 0),
                };
                if let Some(node) = ui.access(id, rust_glass::accessibility::Role::Button, row) {
                    if unread > 0 {
                        node.label(format!("{title}, {unread} new"));
                    } else {
                        node.label(title.as_str());
                    }
                }
                if response.hovered {
                    let wash = row.expand2(vec2(8.0, 0.0));
                    ui.painter()
                        .fill(wash, Corner::Radius(12.0), ink.alpha(0.06));
                }
                let middle = row.center().y;
                ui.painter()
                    .icon(vec2(row.min.x + 14.0, middle), 22.0, *icon, tint);
                let badge = super::social::unread_badge(ui, vec2(row.max.x - 26.0, middle), unread);
                let style = TextStyle::new(18.0).truncate(width - 72.0 - badge);
                let label = ui.layout_text(&title, &style);
                let at = vec2(row.min.x + 42.0, middle - label.size.y * 0.5);
                ui.painter().text(at, &label, ink);
                let end = vec2(row.max.x - 8.0, middle);
                ui.painter().icon(end, 14.0, Icon::ChevronRight, soft);
                let line = rect(row.min.x + 42.0, row.max.y - 1.0, width - 42.0, 1.0);
                ui.painter().fill(line, Corner::Radius(0.0), ink.alpha(0.1));
                ui.focus_ring(id, row, Corner::Radius(12.0));
                if response.clicked {
                    self.send(Message::Navigate(screen.clone()));
                }
            }
        }
        ui.space(spacing::XXL);
        if !app.library.albums.is_empty() {
            widgets::section_title(ui, tr("Albums"), app.dark);
            self.draw_albums(ui, &app.library.albums, 12, metrics);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_page_of_the_library_belongs_to_its_tab() {
        assert_eq!(tab_of(&Screen::Home), Some(0));
        assert_eq!(tab_of(&Screen::Search), Some(4));
        for (_, _, page) in LIBRARY.iter().chain(&SOCIAL) {
            assert_eq!(tab_of(page), Some(3), "{page:?}");
        }
        assert_eq!(tab_of(&Screen::Settings), None);
    }

    #[test]
    fn the_arrow_back_stays_clear_of_the_window_buttons() {
        assert!(back_area(WindowButtons::Mac).min.x >= 84.0);
        for buttons in [WindowButtons::Mac, WindowButtons::Windows] {
            assert!(back_area(buttons).max.y <= TITLE_BAR);
        }
    }

    /// Every tab stays inside the window, and a tap opens its page even when the
    /// tab is the open one already.
    #[tokio::test]
    async fn the_tabs_fit_and_each_one_opens_its_page() {
        let mut app =
            crate::glass::preview_tests::preview_app(crate::glass::preview_tests::services().await);
        let (input, mut messages) = tokio::sync::mpsc::unbounded_channel();
        app.input = input;
        let mut ctx = Context::new();
        ctx.set_accessibility(true);
        let mut time = 0.0;
        for width in [320.0, 360.0, 390.0, 430.0, 500.0, 899.0] {
            let metrics = Metrics::new(width, 844.0);
            let mut frame = |ctx: &mut Context, events: &[rust_glass::input::Event]| {
                time += 1.0 / 60.0;
                ctx.begin_frame(vec2(width, 844.0), 1.0, time, events);
                app.draw_compact_tabs(ctx, metrics);
                ctx.end_frame();
            };
            frame(&mut ctx, &[]);
            let tabs = ctx.access_nodes().to_vec();
            assert_eq!(tabs.len(), TABS.len());
            for (index, tab) in tabs.iter().enumerate().rev() {
                use rust_glass::input::Event;
                assert_eq!(tab.label, tr(TABS[index].1));
                assert!(tab.rect.min.x >= 0.0 && tab.rect.max.x <= width);
                for _ in 0..2 {
                    frame(&mut ctx, &[Event::PointerMoved(tab.rect.center())]);
                    frame(&mut ctx, &[Event::PointerDown]);
                    frame(&mut ctx, &[Event::PointerUp]);
                    let sent = messages.try_recv();
                    assert!(matches!(sent, Ok(Message::Navigate(page)) if page == TABS[index].2));
                }
            }
        }
    }
}
