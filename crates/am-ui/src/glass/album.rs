//! The page of an album, laid out as Apple Music does on the iPhone: the cover
//! melts into a page of its own color, with the facts, the buttons and the
//! numbered songs below it. Every playlist opens with the same head.

use crate::lang::{fill, tr};
use am_applemusic::home::HomeSection;
use am_core::{Album, AudioBadge};
use chrono::Datelike;
use rust_glass::accessibility::Role;
use rust_glass::paint::Feather;
use rust_glass::prelude::*;

use super::collection_menu::playlist_share_button;
use super::playlists::{length, long_date, month_name, plain_text, track_count};
use super::{icons, GlassApp};
use crate::chrome::TITLE_BAR;
use crate::collection_menu::CollectionMessage;
use crate::theme::{colors, sidebar_width, spacing, Metrics};
use crate::widgets;
use crate::{glyphs, App, Message};

pub(super) mod navigation;
mod square;

/// Metadata and actions share the same placement in both layouts.
#[derive(Clone, Copy)]
enum Anchor {
    Center(f32),
    Leading(f32),
}

impl Anchor {
    fn start(self, width: f32) -> f32 {
        match self {
            Self::Center(x) => x - width * 0.5,
            Self::Leading(x) => x,
        }
    }
}

/// Distance of the page from the top of the window, which the cover reaches.
pub(super) const ABOVE: f32 = TITLE_BAR + spacing::SM;
/// Where the page of the videos is kept, among those of the shelves.
const VIDEOS_SHELF_PAGE: usize = usize::MAX - 2;
/// Share of the cover after which nothing of it is left.
const MELTED: f32 = 0.92;
/// How the sides of the cover go out of focus: the radius, where it starts and
/// the distance it takes to set in, as shares of the side of the cover.
const SOFTENING: [(f32, f32, f32); 3] = [(0.008, 0.0, 0.1), (0.022, 0.06, 0.25), (0.05, 0.2, 0.5)];
/// The edge of a cover its sides grow from, as a share of it: titles and logos
/// keep further in.
const STRIP: f32 = 0.02;
/// What is left out all around a cover: many have a pale line on their edge,
/// which its sides would double.
const TRIM: f32 = 0.006;
pub(super) const BUTTON: f32 = 48.0;
const PLAY_WIDTH: f32 = 168.0;
/// Rows with the artist under the title, and without.
const TALL_ROW: f32 = 58.0;
const SHORT_ROW: f32 = 46.0;
/// Where the titles start, after the numbers.
const TITLES: f32 = 44.0;
const META: f32 = 13.0;

/// The two colors of the page: what is written, and what it is written on.
#[derive(Clone, Copy)]
pub(super) struct Page {
    pub ink: Color,
    pub paper: Color,
}

/// A mark, for the formats, and a text.
type Fact = (Option<&'static glyphs::Glyph>, String);

/// What the head of an album and of a playlist do not share.
pub(super) struct Head<'a> {
    pub id: &'a str,
    pub title: &'a str,
    /// The key of the animated cover, if the catalog may have one.
    pub motion: Option<String>,
    pub subtitle: &'a str,
    /// The subtitle opens the page of the artist of this song.
    pub artist: Option<&'a am_core::Track>,
    pub facts: Vec<Fact>,
    /// The day it comes out, for a countdown while that is still to come.
    pub release: Option<&'a str>,
    /// What the buttons play, in the order shown.
    pub tracks: &'a [am_core::Track],
    /// How Apple calls it, when it can enter the library.
    pub addable: Option<&'static str>,
    /// What the download button asks for, and what it is called.
    pub download: Option<(String, &'static str)>,
}

impl Page {
    pub(super) fn soft(&self) -> Color {
        self.ink.alpha(0.62)
    }
}

fn centered(
    ui: &mut Ui,
    middle: f32,
    top: f32,
    text: &str,
    style: TextStyle,
    color: Color,
) -> Vec2 {
    let layout = ui.layout_text(text, &style.align(rust_glass::text::TextAlign::Center));
    let width = style.wrap.unwrap_or(layout.size.x);
    ui.painter()
        .text(vec2(middle - width * 0.5, top), &layout, color);
    layout.size
}

fn header_control(ui: &mut Ui, response: &Response, role: Role, name: &str) {
    if let Some(node) = ui.access(response.id, role, response.rect) {
        node.label(name);
    }
    ui.focusable(response.id);
    if ui.ctx.shows_focus(response.id) {
        // Space, including any repeats, belongs to this control while focused.
        ui.ctx.input.take_key(rust_glass::input::Key::Space);
    }
}

/// A round button of the page. The caller draws what is inside.
pub(super) fn round(ui: &mut Ui, page: Page, name: &str) -> Response {
    let response = ui.allocate_response(vec2(BUTTON, BUTTON), Sense::Click);
    header_control(ui, &response, Role::Button, name);
    if response.hovered {
        ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
        tooltip(ui.ctx, response.id, response.rect, name);
    }
    let hover = ui
        .ctx
        .animate_bool(response.id.with("hover"), response.hovered, Tuning::SNAP);
    let held = ui
        .ctx
        .animate_bool(response.id.with("held"), response.held, Tuning::PRESS);
    ui.painter().fill(
        response.rect.shrink(held * 2.0),
        Corner::Capsule,
        page.ink.alpha(0.12 + 0.08 * hover),
    );
    ui.focus_ring(response.id, response.rect, Corner::Capsule);
    response
}

fn play_button(ui: &mut Ui, page: Page, shuffle: bool) -> Response {
    let name = if shuffle { tr("Shuffle") } else { tr("Play") };
    let response = ui.allocate_response(vec2(PLAY_WIDTH, BUTTON), Sense::Click);
    header_control(ui, &response, Role::Button, name);
    if response.hovered {
        ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
    }
    let hover = ui
        .ctx
        .animate_bool(response.id.with("hover"), response.hovered, Tuning::SNAP);
    let held = ui
        .ctx
        .animate_bool(response.id.with("held"), response.held, Tuning::PRESS);
    ui.painter().fill(
        response.rect.shrink(held * 2.0),
        Corner::Capsule,
        page.ink.alpha(1.0 - 0.12 * hover),
    );
    let label = ui.layout_text(name, &TextStyle::new(17.0).weight(Weight::Semibold));
    let gap = if shuffle { 32.0 } else { 26.0 };
    let left = response.rect.center().x - (label.size.x + gap) * 0.5;
    let middle = response.rect.center().y;
    if shuffle {
        icons::SHUFFLE.draw(ui, vec2(left + 13.0, middle), page.paper);
    } else {
        ui.painter()
            .icon(vec2(left + 9.0, middle), 20.0, Icon::Play, page.paper);
    }
    ui.painter().text(
        vec2(left + gap, middle - label.size.y * 0.5),
        &label,
        page.paper,
    );
    ui.focus_ring(response.id, response.rect, Corner::Capsule);
    response
}

impl GlassApp {
    pub(super) fn draw_album(&mut self, ui: &mut Ui, app: &App, metrics: Metrics, id: &str) {
        let album = app.detail_album.as_ref();
        // Only an album of the catalog has an animation or enters the library.
        let catalog = id.bytes().all(|b| b.is_ascii_digit());
        let head = Head {
            id,
            title: &app.detail_title,
            release: album.and_then(|album| album.release_date.as_deref()),
            motion: catalog.then(|| format!("albums/{id}")),
            subtitle: album.map_or("", |album| album.artist.as_str()),
            artist: album_artist_track(app),
            facts: album_facts(app, album, &app.detail_tracks),
            tracks: &app.detail_tracks,
            addable: (catalog && app.connected()).then_some("albums"),
            download: None,
        };
        let page = self.draw_head(ui, app, metrics, &head);

        if let Some(text) = album.and_then(|album| album.about.description.as_deref()) {
            description(ui, page, id, &plain_text(text));
        }
        if app.detail_tracks.is_empty() {
            let (title, subtitle) = if app.detail_loading {
                (
                    tr("Loading songs…"),
                    tr("They will appear as soon as they are ready."),
                )
            } else {
                (tr("No Songs"), tr("This album has no songs to show."))
            };
            widgets::empty_state(ui, title, subtitle, app.dark);
            return;
        }
        let artist = album.map(|album| album.artist.as_str());
        self.album_tracks(ui, app, page, &app.detail_tracks, artist);
        album_footer(ui, page, album, &app.detail_tracks, &[]);
        self.album_videos(ui, app, metrics, id);
    }

    /// The videos of the songs of the album, paged like the shelves of the Home.
    fn album_videos(&mut self, ui: &mut Ui, app: &App, metrics: Metrics, id: &str) {
        let videos = app.album_videos(id);
        if videos.is_empty() {
            return;
        }
        ui.space(spacing::XL);
        let section = HomeSection {
            title: tr("Music videos").to_string(),
            items: videos.to_vec(),
            ..Default::default()
        };
        self.draw_shelf(ui, app, metrics, VIDEOS_SHELF_PAGE, &section, true);
    }

    /// The cover melting into the page, then title, facts and buttons.
    pub(super) fn draw_head(
        &mut self,
        ui: &mut Ui,
        app: &App,
        metrics: Metrics,
        head: &Head<'_>,
    ) -> Page {
        let artwork = app.page_artwork();
        let (page, loaded) = self.page_colors(app, artwork);
        if metrics.sidebar
            && ui.available_width() >= square::MIN_WIDTH
            && app.services.config.lock().ui.square_covers
        {
            self.square_head(ui, app, head, page, loaded);
            return page;
        }

        let width = ui.available_width();
        let origin = ui.next_pos();
        let middle = origin.x + width * 0.5;
        let anchor = Anchor::Center(middle);
        let side = self.album_backdrop(
            ui,
            metrics,
            head.id,
            head.motion.as_deref(),
            artwork,
            loaded,
            page,
            middle,
            app.detail_loading,
        );

        let bounds = rect(origin.x, origin.y - ABOVE, width, side * MELTED + 42.);
        self.cover_context(ui, app, head, bounds);
        self.page_back(ui, app, page, origin);
        playlist_share_button(ui, app, page, origin);

        // Title, artist and facts start where the cover is gone.
        let mut y = origin.y - ABOVE + side * MELTED;
        let text_width = width.min(620.0);
        let coming = head.release.and_then(Coming::of);
        if let Some(coming) = &coming {
            // Without the sidebar that corner is the account button's.
            let below = if metrics.sidebar {
                0.0
            } else {
                BUTTON + spacing::SM
            };
            countdown(ui, page, origin + vec2(0.0, below), width, coming.seconds);
        }
        if !head.title.is_empty() {
            if let Some(coming) = &coming {
                y += release_badge(ui, page, anchor, y, &coming.label) + spacing::SM;
            }
            let title = TextStyle::new(28.0).weight(Weight::Bold).wrap(text_width);
            y += centered(ui, middle, y, head.title, title, page.ink).y + 4.0;
            let subtitle = widgets::fitted(head.subtitle, text_width, 20.0);
            self.album_artist(ui, head.artist, page, anchor, y, &subtitle);
            y += 32.0;
            draw_facts(ui, page, anchor, y, &head.facts);
            y += 34.0;
            self.album_buttons(ui, app, page, anchor, y, head);
            y += BUTTON;
        }
        ui.allocate(vec2(width, y - origin.y));
        ui.space(spacing::LG);
        page
    }

    fn cover_context(&mut self, ui: &mut Ui, app: &App, head: &Head<'_>, bounds: Rect) {
        let id = ui.make_id(("collection-cover", head.id));
        let target = ui.interact(id, bounds, Sense::Hover);
        if target.secondary_clicked || ui.ctx.popup_open(id.with("ctx")) {
            self.collection_menu(ui, &target, app, head.tracks);
        }
    }

    /// The colors of the page of `artwork`, and whether it has arrived.
    pub(super) fn page_colors(
        &self,
        app: &App,
        artwork: Option<&am_core::Artwork>,
    ) -> (Page, bool) {
        let cover = artwork.and_then(|artwork| self.cover(artwork));
        let paper = cover
            .and_then(|cover| cover.color)
            .map_or(colors::canvas(app.dark), |color| {
                crate::song_tone::paper(color, app.dark)
            });
        let ink = if app.dark { Color::WHITE } else { Color::BLACK };
        (Page { ink, paper }, cover.is_some())
    }

    pub(super) fn page_back(&self, ui: &mut Ui, app: &App, page: Page, origin: Vec2) {
        // A downloaded page reopened at start has no history, only the list.
        let listed = matches!(app.screen, crate::Screen::DownloadedGroup(_));
        if app.can_go_back() || listed {
            let row = rect(origin.x, origin.y, BUTTON, BUTTON);
            let back = ui.row_in_rect("album-back", row, |ui| {
                navigation::button(ui, page, Icon::ChevronLeft, tr("Back"), None)
            });
            if back.clicked() {
                self.send(if app.can_go_back() {
                    Message::Back
                } else {
                    Message::Navigate(crate::Screen::Downloaded)
                });
            }
        }
    }

    /// Paints the page behind the content and the cover fading into it. It
    /// returns how tall the cover is, from the top of the window.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn album_backdrop(
        &mut self,
        ui: &mut Ui,
        metrics: Metrics,
        id: &str,
        motion: Option<&str>,
        artwork: Option<&am_core::Artwork>,
        loaded: bool,
        page: Page,
        middle: f32,
        loading: bool,
    ) -> f32 {
        let screen = ui.ctx.screen;
        let left = if metrics.sidebar {
            sidebar_width()
        } else {
            0.0
        };
        let width = metrics.content_x + metrics.content_width + spacing::XL - left;
        let side = width.min((screen.height() * 0.55).clamp(280.0, 520.0));
        let top = ui.next_pos().y - ABOVE;

        // Out of sight the animation is not asked for, which stops it.
        let image = motion
            .filter(|_| top + side > 0.0)
            .and_then(|key| self.motion_cover(ui.ctx, key, side))
            .or_else(|| self.large_artwork(artwork));
        let shown = ui
            .ctx
            .animate_bool(Id::new(("album-page", id)), loaded, Tuning::new(0.5, 1.0))
            .clamp(0.0, 1.0);

        let whole = rect(TRIM, TRIM, 1.0 - 2.0 * TRIM, 1.0 - 2.0 * TRIM);
        let density = ui.ctx.pixels_per_point.max(0.5);
        // The background layer, so the page also runs below the title bar.
        let mut painter = ui.ctx.background();
        painter.fill(
            rect(left, 0.0, width, screen.height()),
            Corner::Radius(0.0),
            page.paper.alpha(shown),
        );
        let spare = (width - side).max(0.0);
        if let Some(image) = image {
            let x = if spare > 1.0 {
                middle - side * 0.5
            } else {
                left
            };
            let end = left + width;
            // Whole pixels: an edge between two would show as a line.
            let snap = |value: f32| (value * density).round() / density;
            let x = snap(x);
            let side = snap(side);
            // The pieces at the sides stop at the sidebar.
            let page_area = rect(left, top, width, side);
            let inside = painter.add_mask(page_area, 0.0, false, Feather::default());
            let mut draw = |area: Rect, uv: Rect| {
                painter.with_mask(inside, |p| {
                    p.image(area, 0.0, image, uv, Color::white(shown))
                });
            };
            draw(rect(x, top, side, side), whole);
            // On a wide window the cover goes on at its sides. They grow
            // from the strip along its edge, where nothing is written:
            // back and forth, wider each time, so no seam shows.
            for before in [true, false] {
                let limit = if before { x - left } else { end - x - side };
                let (mut from, mut wide, mut back) = (0.0, snap(STRIP * side * 3.0), true);
                while from < limit {
                    let at = if before {
                        x - from - wide
                    } else {
                        x + side + from
                    };
                    // The strip from its outer end to its inner one.
                    let (outer, inner) = if before {
                        (TRIM, STRIP)
                    } else {
                        (1.0 - TRIM, 1.0 - STRIP)
                    };
                    // Along the page the nearer end comes last on the left.
                    let (near, far) = if back { (outer, inner) } else { (inner, outer) };
                    let (u0, u1) = if before { (far, near) } else { (near, far) };
                    let uv = Rect {
                        min: vec2(u0, whole.min.y),
                        max: vec2(u1, whole.max.y),
                    };
                    // One pixel over the piece before: two soft edges
                    // side by side would let the page through.
                    let over = 1.0 / density;
                    let at = if before { at } else { at - over };
                    draw(rect(at, top, wide + over, side), uv);
                    from += wide;
                    wide = snap(wide * 1.9);
                    back = !back;
                }
            }
            // The further from the cover, the more out of focus.
            let sides = [(left, x - left, true), (x + side, end - x - side, false)];
            for (from, wide, before) in sides {
                if wide < 1.0 {
                    continue;
                }
                let area = rect(from, top, wide, side * MELTED);
                for (radius, start, ramp) in SOFTENING {
                    let start = start * side;
                    if wide <= start {
                        continue;
                    }
                    let (at, ramp) = (if before { from } else { from + start }, ramp * side);
                    let part = rect(at, top, wide - start, area.height());
                    let feather = Feather {
                        left: if before { 0.0 } else { ramp },
                        right: if before { ramp } else { 0.0 },
                        ..Feather::default()
                    };
                    let mask = painter.add_mask(part, 0.0, false, feather);
                    painter.with_mask(mask, |p| p.blur(area, 0.0, radius * side));
                }
                // Dimmed towards the edges, so the eye stays on the cover.
                let (near, far) = (page.paper.alpha(0.0), page.paper.alpha(0.45 * shown));
                let (start, stop) = if before { (far, near) } else { (near, far) };
                painter.gradient(area, 0.0, start, stop, vec2(1.0, 0.0));
            }
            // The page closes over the cover, rather than the cover fading,
            // which would show where its pieces overlap. It is gone before the
            // title, or words on it would show behind.
            let melt = side * 0.36;
            let start = top + side * MELTED - melt;
            let closing = rect(left - 8.0, start, width + 16.0, side);
            let feather = Feather {
                top: melt,
                ..Feather::default()
            };
            let mask = painter.add_mask(closing, 0.0, false, feather);
            painter.with_mask(mask, |p| {
                let area = rect(left, start, width, top + side + 2.0 - start);
                p.fill(area, 0.0, page.paper.alpha(shown));
            });
        } else if artwork.is_none() && !loading {
            // Nothing to show: a light in the accent color instead.
            let glow = crate::song_tone::accent(colors::SYSTEM_BLUE);
            let area = rect(left, top, width, side);
            painter.gradient(area, 0.0, glow.alpha(0.55), glow.alpha(0.0), vec2(0.0, 1.0));
            painter.icon(
                vec2(middle, top + side * 0.5),
                side * 0.3,
                Icon::Music,
                page.ink.alpha(0.3),
            );
        }
        side
    }

    /// The artist, which opens their page when it is a single one.
    #[allow(clippy::too_many_arguments)]
    fn album_artist(
        &mut self,
        ui: &mut Ui,
        track: Option<&am_core::Track>,
        page: Page,
        anchor: Anchor,
        y: f32,
        name: &str,
    ) {
        if name.is_empty() {
            return;
        }
        let layout = ui.layout_text(name, &TextStyle::new(20.0));
        let area = rect(anchor.start(layout.size.x), y, layout.size.x, layout.size.y);
        let mut color = page.ink.alpha(0.9);
        if let Some(track) = track {
            let link = ui.interact(ui.make_id("album-artist"), area, Sense::Click);
            header_control(ui, &link, Role::Link, name);
            ui.focus_ring(link.id, area, Corner::Radius(6.0));
            if link.hovered {
                ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
                color = page.soft();
            }
            if link.clicked() {
                self.open_track_artist(track);
            }
        }
        ui.painter().text(area.min, &layout, color);
    }

    pub(super) fn open_track_artist(&self, track: &am_core::Track) {
        self.send(Message::OpenTrackArtist {
            id: track.id.0.clone(),
            name: track.artist.clone(),
        });
    }

    fn album_buttons(
        &mut self,
        ui: &mut Ui,
        app: &App,
        page: Page,
        anchor: Anchor,
        y: f32,
        head: &Head<'_>,
    ) {
        let id = head.id;
        let row_width = |circles: u8| PLAY_WIDTH + (BUTTON + spacing::MD) * circles as f32;
        let mut circles = 2 + head.addable.is_some() as u8;
        // Without room for it the download is only in the menu of the dots.
        let download = head
            .download
            .as_ref()
            .filter(|_| row_width(circles + 1) <= ui.available_width());
        circles += download.is_some() as u8;
        let width = row_width(circles);
        let row = rect(anchor.start(width), y, width, BUTTON);
        ui.row_in_rect("album-actions", row, |ui| {
            ui.spacing = spacing::MD;
            // Keep tracks borrowed until a user action needs the whole list.
            let album = matches!(app.screen, crate::Screen::Album(_));
            let ready = if album {
                head.tracks.iter().any(crate::queue::playable)
            } else {
                !head.tracks.is_empty()
            };
            ui.add_enabled(ready, |ui| {
                // Keep both choices. Only the primary action and the sidebar
                // shortcut follow the stored preference.
                let preferred = matches!(&app.screen, crate::Screen::Playlist(id) if app.shuffle_by_default(id));
                let alternate = if preferred {
                    let button = round(ui, page, tr("Play"));
                    ui.painter().icon(button.rect.center(), 21.0, Icon::Play, page.ink);
                    button
                } else {
                    let button = round(ui, page, tr("Shuffle"));
                    icons::SHUFFLE.draw(ui, button.rect.center(), page.ink);
                    button
                };
                let primary = play_button(ui, page, preferred);
                if primary.clicked() || alternate.clicked() {
                    let shuffle = if primary.clicked() { preferred } else { !preferred };
                    let Some(action) =
                        header_play(&app.screen, app.detail_loading, head.tracks, shuffle)
                    else {
                        return;
                    };
                    if app.shuffle && matches!(&action, Message::PlayTracks { .. }) {
                        self.send(Message::ToggleShuffle);
                    }
                    self.send(action);
                }
            });
            if let Some(kind) = head.addable {
                let added = app.added_to_library(id);
                let (name, icon) = if added {
                    (tr("Added to the library"), Icon::Check)
                } else {
                    (tr("Add to Library"), Icon::Plus)
                };
                let add = round(ui, page, name);
                ui.painter().icon(add.rect.center(), 22.0, icon, page.ink);
                if add.clicked() && !added {
                    self.send(Message::Collection(CollectionMessage::AddToLibrary {
                        kind,
                        id: id.to_string(),
                    }));
                }
            }
            if let Some((list, label)) = download {
                let busy = app.playlist_download().is_some();
                ui.add_enabled(!busy, |ui| {
                    let name = if busy { tr("Downloading…") } else { label };
                    let response = round(ui, page, name);
                    ui.painter()
                        .icon(response.rect.center(), 21.0, Icon::Download, page.ink);
                    if response.clicked() {
                        self.send(Message::DownloadPlaylist(list.clone()));
                    }
                });
            }
            let more = round(ui, page, tr("More Options"));
            ui.painter()
                .icon(more.rect.center(), 22.0, Icon::Ellipsis, page.ink);
            self.collection_menu(ui, &more, app, head.tracks);
        });
    }

    /// The numbered songs of an album, credited to `artist`.
    pub(super) fn album_tracks(
        &mut self,
        ui: &mut Ui,
        app: &App,
        page: Page,
        tracks: &[am_core::Track],
        artist: Option<&str>,
    ) {
        // Nothing here can be reordered: a drag in flight ends without a move.
        self.track_drag = None;
        // One artist for the whole album is not repeated under every song.
        let named = tracks.iter().any(|t| Some(t.artist.as_str()) != artist);
        let height = if named { TALL_ROW } else { SHORT_ROW };
        let discs = tracks.iter().any(|t| t.disc_number.unwrap_or(1) > 1);
        let reveal = super::locate::target(ui.ctx, app, tracks);
        let mut disc = None;
        let button = app.song_button();
        let spacing = std::mem::replace(&mut ui.spacing, 0.0);
        line(ui, page, 0.0);
        for (index, track) in tracks.iter().enumerate() {
            if discs && disc != track.disc_number {
                disc = track.disc_number;
                let area = ui.allocate(vec2(ui.available_width(), 44.0));
                let title = fill("Disc {0}", &[&disc.unwrap_or(1)]);
                let at = area.min + vec2(0.0, 16.0);
                widgets::text(ui, at, &title, 15.0, Weight::Bold, page.ink);
            }
            self.album_track(
                ui,
                app,
                page,
                tracks,
                index,
                height,
                named,
                button,
                reveal == Some(index),
            );
            if index + 1 < tracks.len() {
                line(ui, page, TITLES);
            }
        }
        ui.spacing = spacing;
    }

    #[allow(clippy::too_many_arguments)]
    fn album_track(
        &mut self,
        ui: &mut Ui,
        app: &App,
        page: Page,
        tracks: &[am_core::Track],
        index: usize,
        height: f32,
        named: bool,
        button: am_config::SongButton,
        reveal: bool,
    ) {
        let track = &tracks[index];
        let width = ui.available_width();
        let mut row = ui.allocate_response(vec2(width, height), Sense::Click);
        if reveal {
            super::locate::found(ui.ctx, row.id);
        }
        let menu_open = ui.ctx.popup_open(row.id.with("ctx"));
        // A row far from the screen only takes its space. The margin keeps the
        // next rows reachable with the keyboard.
        if !row.rect.expand(192.0).intersects(&ui.clip) && !ui.ctx.accessibility() {
            if row.focused {
                ui.focusable(row.id);
            }
            if menu_open {
                self.track_menu(ui, &row, track, app);
            }
            return;
        }
        ui.ctx.focusable(row.id);
        if let Some(node) = ui.access(row.id, rust_glass::accessibility::Role::Button, row.rect) {
            node.label(&track.title);
        }
        let unavailable = track.info.unavailable;
        if menu_open || (row.hovered && !unavailable) {
            ui.painter().fill(
                row.rect.expand2(vec2(8.0, 0.0)),
                Corner::Radius(10.0),
                page.ink.alpha(0.07),
            );
        }
        if app.is_linked_song(&track.id.0) && !row.hovered {
            ui.painter().fill(
                row.rect.expand2(vec2(8.0, 0.0)),
                Corner::Radius(10.0),
                page.ink.alpha(0.12),
            );
        }
        ui.focus_ring(row.id, row.rect, Corner::Radius(10.0));
        let opacity = ui.opacity;
        if unavailable {
            ui.opacity = opacity * widgets::UNAVAILABLE;
        }
        let center = row.rect.center().y;
        let left = row.rect.min.x;

        // Number, or the moving bars of the song in the player.
        let active = app.now.as_ref().is_some_and(|now| now.id == track.id);
        if active {
            let playing = app.transport == am_audio::Transport::Playing;
            widgets::playing_indicator(ui, vec2(left + 19.0, center), playing, page.ink);
        } else {
            let number = track.track_number.unwrap_or(index as u32 + 1).to_string();
            let layout = ui.layout_text(&number, &TextStyle::new(16.0));
            let at = vec2(left + 28.0 - layout.size.x, center - layout.size.y * 0.5);
            ui.painter().text(at, &layout, page.soft());
        }

        // From the right: the menu, then the length or the state of an upload.
        let dots = rect(row.rect.max.x - 36.0, center - 18.0, 36.0, 36.0);
        let more = ui.interact(row.id.with("more"), dots, Sense::Click);
        ui.ctx.focusable(more.id);
        ui.ctx
            .access_label(more.id, fill("Options for {0}", &[&track.title]));
        if more.hovered {
            ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
            ui.painter()
                .fill(dots, Corner::Capsule, page.ink.alpha(0.12));
        }
        ui.focus_ring(more.id, dots, Corner::Capsule);
        ui.painter()
            .icon(dots.center(), 19.0, Icon::Ellipsis, page.ink.alpha(0.8));
        let mut right = dots.min.x - 10.0;
        if super::queue_button::available(button, track) {
            let side = 40.0_f32.min(row.rect.height());
            let area = rect(dots.min.x - side - 2.0, center - side * 0.5, side, side);
            self.queue_button(ui, &mut row, track, button, area, page.ink);
            right -= side + 2.0;
        }
        if let Some(upload) = app.upload_badge(&track.id.0) {
            widgets::draw_upload_badge(ui, vec2(right - 10.0, center), upload);
            right -= 30.0;
        } else if !unavailable {
            let duration = am_platform::format_duration(track.duration_ms);
            let layout = ui.layout_text(&duration, &TextStyle::new(14.0));
            let at = vec2(right - layout.size.x, center - layout.size.y * 0.5);
            ui.painter().text(at, &layout, page.soft());
            right -= layout.size.x + 12.0;
        }

        let text = left + TITLES;
        let downloaded = app.is_downloaded(&track.id.0);
        let badges = 18.0 * (track.info.explicit as u8 + downloaded as u8) as f32;
        let room = (right - text).max(40.0);
        let title = widgets::fitted(&track.title, room - badges, 16.0);
        let weight = if active {
            Weight::Semibold
        } else {
            Weight::Regular
        };
        let layout = ui.layout_text(&title, &TextStyle::new(16.0).weight(weight));
        let top = if named {
            row.rect.min.y + 9.0
        } else {
            center - layout.size.y * 0.5
        };
        ui.painter().text(vec2(text, top), &layout, page.ink);
        let mut badge = text + layout.size.x + 7.0;
        let badge_y = top + layout.size.y * 0.5;
        if track.info.explicit {
            glyphs::EXPLICIT.draw(ui, vec2(badge, badge_y - 5.5), 11.0, page.soft());
            badge += 18.0;
        }
        if downloaded {
            ui.painter().icon(
                vec2(badge + 6.0, badge_y),
                12.0,
                Icon::Download,
                page.soft(),
            );
        }
        if named && !track.artist.is_empty() {
            let artist = widgets::fitted(&track.artist, room, 13.0);
            let layout = ui.layout_text(&artist, &TextStyle::new(13.0));
            let area = rect(text, row.rect.min.y + 32.0, layout.size.x, layout.size.y);
            let link = ui.interact(row.id.with("artist"), area, Sense::Click);
            ui.ctx.access_label(link.id, &track.artist);
            let color = if link.hovered { page.ink } else { page.soft() };
            ui.painter().text(area.min, &layout, color);
            if link.clicked() {
                self.open_track_artist(track);
            }
        }

        ui.opacity = opacity;

        if !unavailable && super::song_click::play(ui, app, &row, track, false) {
            self.send(Message::PlayTracks {
                tracks: tracks.to_vec(),
                start: index,
            });
        }
        // The dots open the same menu as the secondary button.
        row.secondary_clicked |= more.clicked() || more.secondary_clicked;
        self.track_menu(ui, &row, track, app);
    }
}

/// A header starts the list, not a particular row. Wait for a complete
/// playlist and resolve its first playable position before changing Shuffle.
fn header_play(
    screen: &crate::Screen,
    loading: bool,
    tracks: &[am_core::Track],
    shuffle: bool,
) -> Option<Message> {
    let (tracks, start) = match screen {
        crate::Screen::Playlist(id) if loading => {
            return Some(Message::PlayPlaylist {
                id: id.clone(),
                shuffle,
            });
        }
        crate::Screen::Playlist(_) => {
            let start = tracks.iter().position(crate::queue::playable)?;
            (tracks.to_vec(), start)
        }
        crate::Screen::Album(_) => (album_songs(tracks).into_owned(), 0),
        _ => (tracks.to_vec(), 0),
    };
    Some(if shuffle {
        Message::PlayShuffled(tracks)
    } else {
        Message::PlayTracks { tracks, start }
    })
}

pub(super) fn album_songs(tracks: &[am_core::Track]) -> std::borrow::Cow<'_, [am_core::Track]> {
    if tracks.iter().all(crate::queue::playable) {
        std::borrow::Cow::Borrowed(tracks)
    } else {
        tracks
            .iter()
            .filter(|t| crate::queue::playable(t))
            .cloned()
            .collect()
    }
}

/// A song by the artist the album is credited to, to find their page.
pub(super) fn album_artist_track(app: &App) -> Option<&am_core::Track> {
    song_by(&app.detail_tracks, &app.detail_album.as_ref()?.artist)
}

pub(super) fn song_by<'a>(
    tracks: &'a [am_core::Track],
    artist: &str,
) -> Option<&'a am_core::Track> {
    tracks.iter().find(|t| t.artist == artist)
}

/// A release still to come: how it is announced and how long is left.
struct Coming {
    label: String,
    seconds: i64,
}

impl Coming {
    fn of(release: &str) -> Option<Self> {
        let day = chrono::NaiveDate::parse_from_str(release.get(..10)?, "%Y-%m-%d").ok()?;
        let seconds = seconds_left(day, &chrono::Local::now())?;
        let month = month_name(day.month0() as usize)?;
        Some(Self {
            label: fill("Coming {0} {1}", &[&day.day(), &tr(month)]),
            seconds,
        })
    }
}

/// Seconds to the midnight that opens `day` where the listener is, as Apple
/// counts them; `None` once it has passed.
fn seconds_left<Z: chrono::TimeZone>(
    day: chrono::NaiveDate,
    now: &chrono::DateTime<Z>,
) -> Option<i64> {
    let midnight = day.and_hms_opt(0, 0, 0)?;
    let out = now.timezone().from_local_datetime(&midnight).earliest()?;
    let seconds = out.signed_duration_since(now.clone()).num_seconds();
    (seconds > 0).then_some(seconds)
}

/// Days, hours, minutes and seconds in the top corner of the page.
fn countdown(ui: &mut Ui, page: Page, origin: Vec2, width: f32, seconds: i64) {
    const CELL: f32 = 58.0;
    const HEIGHT: f32 = 46.0;
    let parts = [
        (seconds / 86_400, tr("days|countdown")),
        (seconds / 3_600 % 24, tr("hours|countdown")),
        (seconds / 60 % 60, tr("min|countdown")),
        (seconds % 60, tr("sec|countdown")),
    ];
    let left = origin.x + width - CELL * parts.len() as f32;
    let area = rect(left, origin.y, CELL * parts.len() as f32, HEIGHT);
    // Over the cover: a veil of the page keeps the figures readable.
    ui.painter()
        .fill(area, Corner::Radius(14.0), page.paper.alpha(0.72));
    for (index, (value, unit)) in parts.into_iter().enumerate() {
        let x = left + CELL * index as f32;
        if index > 0 {
            let edge = rect(x, origin.y + 9.0, 1.0, HEIGHT - 18.0);
            ui.painter().fill(edge, 0.0, page.ink.alpha(0.16));
        }
        let style = TextStyle::new(17.0).weight(Weight::Bold);
        let value = value.to_string();
        centered(ui, x + CELL * 0.5, origin.y + 6.0, &value, style, page.ink);
        let style = TextStyle::new(11.0);
        centered(
            ui,
            x + CELL * 0.5,
            origin.y + 27.0,
            unit,
            style,
            page.soft(),
        );
    }
    ui.ctx
        .request_repaint_after(std::time::Duration::from_secs(1));
}

/// "Coming 14 January", framed, above the title. It returns its height.
fn release_badge(ui: &mut Ui, page: Page, anchor: Anchor, y: f32, label: &str) -> f32 {
    let layout = ui.layout_text(label, &TextStyle::new(META).weight(Weight::Semibold));
    let size = layout.size + vec2(20.0, 8.0);
    let area = rect(anchor.start(size.x), y, size.x, size.y);
    ui.painter()
        .fill(area, Corner::Radius(7.0), page.ink.alpha(0.13));
    ui.painter()
        .text(area.min + vec2(10.0, 4.0), &layout, page.ink);
    size.y
}

pub(super) fn line(ui: &mut Ui, page: Page, inset: f32) {
    let width = ui.available_width();
    let area = ui.allocate(vec2(width, 1.0));
    ui.painter().fill(
        rect(
            area.min.x + inset,
            area.min.y,
            (width - inset).max(0.0),
            1.0,
        ),
        0.0,
        page.ink.alpha(0.13),
    );
}

/// The formats of the catalog, or for a local album those of its files.
fn album_formats(app: &App, album: Option<&Album>, tracks: &[am_core::Track]) -> Vec<AudioBadge> {
    let listed = album.map(|a| a.about.formats.clone());
    if let Some(formats) = listed.filter(|formats| !formats.is_empty()) {
        return formats;
    }
    let mut formats = [
        AudioBadge::DolbyAtmos,
        AudioBadge::HiResLossless,
        AudioBadge::Lossless,
    ]
    .into_iter()
    .filter(|format| {
        tracks
            .iter()
            .any(|track| app.audio_badge(track) == Some(*format))
    })
    .collect::<Vec<_>>();
    // The better of the two says it all.
    if formats.contains(&AudioBadge::HiResLossless) {
        formats.retain(|format| *format != AudioBadge::Lossless);
    }
    formats
}

/// The formats as facts, with their marks.
pub(super) fn format_facts(
    app: &App,
    album: Option<&Album>,
    tracks: &[am_core::Track],
) -> impl Iterator<Item = Fact> {
    album_formats(app, album, tracks)
        .into_iter()
        .map(|format| match format {
            AudioBadge::DolbyAtmos => (Some(&glyphs::DOLBY), "Dolby Atmos".to_string()),
            AudioBadge::HiResLossless => (Some(&glyphs::LOSSLESS), "Hi-Res Lossless".to_string()),
            AudioBadge::Lossless => (Some(&glyphs::LOSSLESS), "Lossless".to_string()),
        })
}

/// "Dance · 2026 · Dolby Atmos · Lossless".
pub(super) fn album_facts(
    app: &App,
    album: Option<&Album>,
    tracks: &[am_core::Track],
) -> Vec<Fact> {
    let genre = album
        .and_then(|a| a.about.genre.clone())
        .or_else(|| tracks.iter().find_map(|track| track.info.genre.clone()));
    let year = album
        .and_then(|a| a.release_date.as_deref())
        .and_then(|date| date.get(..4))
        .map(str::to_string);
    let written = [genre, year].into_iter().flatten().map(|text| (None, text));
    written.chain(format_facts(app, album, tracks)).collect()
}

/// Keep the facts together when possible. On the right of a cover,
/// start a fresh line between facts when a translation needs more room.
fn draw_facts(ui: &mut Ui, page: Page, anchor: Anchor, mut y: f32, parts: &[Fact]) -> f32 {
    const MARK: f32 = 9.0;
    const GAP: f32 = 4.0;
    let style = TextStyle::new(META).weight(Weight::Semibold);
    let dot = ui.layout_text(" · ", &style);
    let room = match anchor {
        Anchor::Center(_) => ui.available_width(),
        Anchor::Leading(left) => ui.next_pos().x + ui.available_width() - left,
    };
    let layouts: Vec<_> = parts
        .iter()
        .map(|(glyph, text)| {
            let mark = glyph.map_or(0.0, |glyph| glyph.width(MARK) + GAP);
            (
                *glyph,
                mark,
                ui.layout_text(text, &style.truncate(room - mark)),
            )
        })
        .collect();
    let total: f32 = layouts
        .iter()
        .map(|(_, mark, l)| mark + l.size.x)
        .sum::<f32>()
        + dot.size.x * layouts.len().saturating_sub(1) as f32;
    let start = anchor.start(total);
    let right = match anchor {
        Anchor::Center(_) => f32::INFINITY,
        Anchor::Leading(_) => ui.next_pos().x + ui.available_width(),
    };
    let top = y;
    let mut x = start;
    for (index, (glyph, mark, layout)) in layouts.iter().enumerate() {
        if index > 0 && x + dot.size.x + mark + layout.size.x > right {
            y += dot.size.y + GAP;
            x = start;
        } else if index > 0 {
            ui.painter().text(vec2(x, y), &dot, page.soft());
            x += dot.size.x;
        }
        if let Some(glyph) = glyph {
            let at = vec2(x, y + (layout.size.y - MARK) * 0.5);
            glyph.draw(ui, at, MARK, page.soft());
            x += mark;
        }
        ui.painter().text(vec2(x, y), layout, page.soft());
        x += layout.size.x;
    }
    y - top + dot.size.y
}

/// Two lines of the editorial notes, the rest behind "MORE".
pub(super) fn description(ui: &mut Ui, page: Page, id: &str, text: &str) {
    if text.is_empty() {
        return;
    }
    let width = ui.available_width();
    let color = page.ink.alpha(0.75);
    let layout = ui.layout_text(text, &TextStyle::new(15.0).wrap(width));
    let line = ui
        .layout_text("A", &TextStyle::new(15.0).wrap(width))
        .size
        .y;
    let open_id = Id::new(("album-notes", id));
    let open: bool = ui.ctx.get(open_id);
    let long = layout.size.y > line * 2.5;
    if open || !long {
        let area = ui.allocate_response(vec2(width, layout.size.y), Sense::Click);
        ui.painter().text(area.rect.min, &layout, color);
        if open && area.clicked() {
            ui.ctx.set(open_id, false);
            ui.ctx.request_relayout();
        }
    } else {
        let response = ui.allocate_response(vec2(width, line * 2.0), Sense::Click);
        ui.ctx.focusable(response.id);
        ui.ctx
            .access_label(response.id, tr("Show the whole description"));
        let more = ui.layout_text(tr("MORE"), &TextStyle::new(13.0).weight(Weight::Bold));
        let area = response.rect;
        let first = rect(area.min.x, area.min.y, width, line);
        let second = rect(
            area.min.x,
            area.min.y + line,
            width - more.size.x - 10.0,
            line,
        );
        let mut painter = ui.painter();
        let fade = Feather {
            right: 70.0,
            ..Feather::default()
        };
        for (part, feather) in [(first, Feather::default()), (second, fade)] {
            let mask = painter.add_mask(part, 0.0, false, feather);
            painter.with_mask(mask, |p| p.text(area.min, &layout, color));
        }
        painter.text(
            vec2(
                area.max.x - more.size.x,
                area.max.y - line * 0.5 - more.size.y * 0.5,
            ),
            &more,
            page.ink,
        );
        if response.hovered {
            ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
        }
        ui.focus_ring(response.id, area, Corner::Radius(6.0));
        if response.clicked() {
            ui.ctx.set(open_id, true);
            ui.ctx.request_relayout();
        }
    }
    ui.space(spacing::MD);
}

/// Release date, size and rights, under the last song.
/// `more` follows the count of the songs on its line.
pub(super) fn album_footer(
    ui: &mut Ui,
    page: Page,
    album: Option<&Album>,
    tracks: &[am_core::Track],
    more: &[String],
) {
    let mut lines = Vec::new();
    if let Some(date) = album.and_then(|a| long_date(a.release_date.as_deref()?)) {
        lines.push(date);
    }
    let millis: u64 = tracks.iter().filter_map(|t| t.duration_ms).sum();
    let mut count = format!("{}, {}", track_count(tracks.len()), length(millis / 60_000));
    for part in more {
        count = format!("{count} · {part}");
    }
    lines.push(count);
    if let Some(rights) = album.and_then(|a| a.about.copyright.clone()) {
        lines.push(rights);
    }
    ui.space(spacing::LG);
    let width = ui.available_width();
    let layout = ui.layout_text(&lines.join("\n"), &TextStyle::new(13.0).wrap(width));
    let area = ui.allocate(vec2(width, layout.size.y));
    ui.painter().text(area.min, &layout, page.soft());
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[tokio::test]
    async fn a_recent_album_queues_the_saved_rows_in_page_order() {
        use crate::glass::preview_tests::{preview_app, services, track};
        use crate::glass::AppTrait;
        use crate::Screen;
        use rust_glass::input::Event;

        let services = services().await;
        let mut app = preview_app(services.clone());
        let shared = app.app.clone();
        let (tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
        app.input = tx;
        let songs = [1, 2, 7, 10].map(|n| am_core::Track {
            title: format!("Saved {n}"),
            artwork: None,
            ..track(n - 1)
        });
        let mut album = shared.lock().library.albums[0].clone();
        album.id = am_core::Id::new("l.saved");
        album.artwork = None;
        {
            let mut state = shared.lock();
            state.library.recent_albums = vec![album.clone()];
            state.library.account_tracks.clear();
            state.screen = Screen::RecentlyAdded;
        }
        let mut ctx = Context::new();
        ctx.set_accessibility(true);
        app.setup(&mut ctx);
        let mut time = 0.;
        let mut frame = |ctx: &mut Context, events: &[Event]| {
            time += 1. / 60.;
            ctx.begin_frame(vec2(1280., 1000.), 1., time, events);
            app.update(ctx, &FrameInfo::default());
            ctx.end_frame();
        };
        let mut click = |ctx: &mut Context, label: &str| {
            for _ in 0..8 {
                frame(ctx, &[]);
            }
            let at = ctx
                .access_nodes()
                .iter()
                .find(|n| n.label == label && n.focusable)
                .unwrap_or_else(|| panic!("No {label}"))
                .rect
                .center();
            for event in [
                Event::PointerMoved(at),
                Event::PointerDown,
                Event::PointerUp,
            ] {
                frame(ctx, &[event]);
            }
        };
        click(&mut ctx, &album.title);
        let start = std::iter::from_fn(|| sent.try_recv().ok())
            .find(|m| matches!(m, Message::OpenAlbum(id) if id == "l.saved"))
            .expect("open the library ID");
        {
            let mut state = shared.lock();
            drop(state.dispatch(start));
            let generation = state.detail_generation;
            drop(state.dispatch(Message::AlbumLoaded {
                id: "l.saved".into(),
                generation,
                result: Ok((album, songs.to_vec())),
            }));
        }
        click(&mut ctx, "Saved 7");
        assert!(std::iter::from_fn(|| sent.try_recv().ok())
            .any(|m| matches!(m, Message::PlayTracks { tracks, start: 2 } if tracks == songs)));
        services.engine.shutdown();
    }

    #[test]
    fn the_countdown_runs_to_the_midnight_of_the_release() {
        let day = chrono::NaiveDate::from_ymd_opt(2027, 1, 14).unwrap();
        let zone = chrono::FixedOffset::east_opt(3_600).unwrap();
        let now = zone.with_ymd_and_hms(2026, 12, 29, 15, 15, 45).unwrap();
        let left = 15 * 86_400 + 8 * 3_600 + 44 * 60 + 15;
        assert_eq!(seconds_left(day, &now), Some(left));
        let out = zone.with_ymd_and_hms(2027, 1, 14, 0, 0, 0).unwrap();
        assert_eq!(seconds_left(day, &out), None);
    }

    #[test]
    fn playlist_header_starts_at_the_first_playable_song_in_the_chosen_order() {
        use crate::glass::preview_tests::track;
        use crate::playlist_view::{sorted, PlaylistSort};

        let page = crate::Screen::Playlist("p.mix".into());
        let mut songs = [track(1), track(2), track(2), track(3)];
        songs[3].info.unavailable = true;
        let ordered = sorted(&songs, PlaylistSort::decode("added:desc"));
        assert!(matches!(
            header_play(&page, false, &ordered, false),
            Some(Message::PlayTracks { tracks, start: 1 }) if tracks == ordered
        ));
        assert!(matches!(
            header_play(&page, false, &ordered, true),
            Some(Message::PlayShuffled(tracks)) if tracks == ordered
        ));
        for song in &mut songs {
            song.info.unavailable = true;
        }
        for shuffle in [false, true] {
            assert!(header_play(&page, false, &songs, shuffle).is_none());
            assert!(matches!(
                header_play(&page, true, &songs, shuffle),
                Some(Message::PlayPlaylist { id, shuffle: requested }) if id == "p.mix" && requested == shuffle
            ));
        }
    }

    #[test]
    fn the_album_menu_borrows_complete_lists_and_keeps_each_playable_copy() {
        use crate::glass::preview_tests::track;
        let mut songs = [track(2), track(1), track(2), track(3)];
        let std::borrow::Cow::Borrowed(all) = album_songs(&songs) else {
            panic!("copied all the songs");
        };
        assert_eq!(all.as_ptr(), songs.as_ptr());
        songs[1].info.unavailable = true;
        assert_eq!(&*album_songs(&songs), &[track(2), track(2), track(3)]);
        for song in &mut songs {
            song.info.unavailable = true;
        }
        assert!(album_songs(&songs).is_empty());
    }
}
