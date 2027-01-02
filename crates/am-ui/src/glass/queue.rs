//! What plays next, laid out as Apple Music does on the iPhone: the cover of
//! the song on one side, the play modes and the songs to come on the other.

use crate::lang::{fill, tr};
use crate::song_sound::{Sleep, SoundMsg};
use rust_glass::prelude::*;

use super::player::modes::{self, Mode};
use super::GlassApp;
use crate::theme::{colors, spacing, Metrics};
use crate::track_drag::{insertion, line_y, TrackDrag, SLOP};
use crate::{widgets, App, Message, Repeat, Screen};

mod edit;
mod sidebar;
pub(super) use sidebar::Sidebar;

/// The sidebar lays out only the visible rows. Include the rows above
/// them, except the one already picked up.
fn queue_insertion(
    rows: &[(usize, Rect)],
    from: usize,
    pointer: Vec2,
    count: usize,
) -> Option<usize> {
    let first = rows.first()?.0;
    let offset = first - usize::from(from < first);
    let local = insertion(rows, from, pointer, count)?;
    Some((offset + local).min(count.saturating_sub(1)))
}

/// Space activates the focused control just once, without also toggling playback.
fn queue_focus(ui: &mut Ui, id: Id) {
    ui.focusable(id);
    if ui.ctx.shows_focus(id) {
        ui.ctx.input.take_key(rust_glass::input::Key::Space);
    }
}

/// Width from which the cover stands beside the songs.
const BESIDE: f32 = 700.0;
const ROW: f32 = 60.0;
const ART: f32 = 46.0;
const PILL: f32 = 40.0;
/// Height of the title and the artist under the cover.
const NAMES: f32 = 76.0;

/// Focus and popups follow an occurrence when another row moves past it.
pub(super) fn row_id(ui: &Ui, app: &App, list: &str, index: usize) -> Id {
    match app.queue_key(index) {
        Some(key) => ui.make_id((list, key)),
        None => ui.make_id((list, "preview", index)),
    }
}

/// A drag uses relative positions. Cancel it if its origin has changed.
fn page_key(app: &App, from: usize) -> String {
    let key = app.queue_key(app.queue_index + 1 + from);
    format!("queue:{}:{key:?}", app.queue_index)
}

/// Whether `drag` was picked up from the queue as it is now.
pub(super) fn carries(app: &App, drag: &TrackDrag) -> bool {
    app.screen == Screen::Queue && drag.playlist == page_key(app, drag.from)
}

impl GlassApp {
    /// Opens the queue, or leaves it when it is the page on screen.
    pub(super) fn toggle_queue(&mut self, app: &App) {
        if app.screen == Screen::Queue {
            self.leave_queue(app);
        } else if !self.queue_sidebar.toggle() {
            self.send(Message::Navigate(Screen::Queue));
        }
    }

    fn leave_queue(&mut self, app: &App) {
        // The app can open on the queue, with no page before it.
        self.send(if app.history.is_empty() {
            Message::Navigate(Screen::Home)
        } else {
            Message::Back
        });
    }

    pub(super) fn draw_queue(&mut self, ui: &mut Ui, app: &App, metrics: Metrics) {
        let back = widgets::plain_icon(ui, Icon::ChevronLeft);
        ui.ctx.access_label(back.id, tr("Back"));
        if back.clicked() {
            self.leave_queue(app);
        }
        ui.space(spacing::SM);
        if app.now.is_none() && app.queue.is_empty() {
            widgets::page_title(ui, tr("Up Next"), None, app.dark);
            widgets::empty_state(
                ui,
                tr("The Queue Is Empty"),
                tr("Open an album and press Play, or add it with the + button."),
                app.dark,
            );
            ui.space(spacing::MD);
            if ui
                .add(Button::new(tr("Discover Music")).icon(Icon::Grid))
                .clicked()
            {
                self.send(Message::Navigate(Screen::Browse));
            }
            return;
        }
        let width = ui.available_width();
        if width < BESIDE {
            let head = ui.allocate(vec2(width, 72.0));
            self.queue_art(ui, app, rect(head.min.x, head.min.y, 72.0, 72.0));
            let names = rect(head.min.x + 88.0, head.min.y + 12.0, width - 88.0, 52.0);
            self.queue_names(ui, app, names, 18.0, false);
            ui.space(spacing::LG);
            self.queue_list(ui, app);
            return;
        }
        let start = ui.next_pos();
        let room = ui.clip.height() - metrics.bottom_inset - NAMES - spacing::XL * 2.0;
        let side = (width * 0.42).min(room).clamp(180.0, 460.0);
        let gap = (width * 0.05).clamp(28.0, 64.0);
        let left = start.x + side + gap;
        let list = Rect {
            min: vec2(left, start.y),
            max: vec2(start.x + width, ui.max_rect.max.y),
        };
        let (_, used) = ui.in_rect_sized("queue-list", list, |ui| self.queue_list(ui, app));
        // The cover stays in sight while the songs scroll.
        let top = start.y.max(ui.clip.min.y + spacing::SM);
        self.queue_art(ui, app, rect(start.x, top, side, side));
        let names = rect(start.x, top + side + 20.0, side, 52.0);
        self.queue_names(ui, app, names, 20.0, true);
        ui.allocate(vec2(width, used.y.max(side + NAMES)));
    }

    fn queue_art(&mut self, ui: &mut Ui, app: &App, area: Rect) {
        let artwork = app.now.as_ref().and_then(|track| track.artwork.as_ref());
        let still = self.large_artwork(artwork);
        let moving = app
            .now
            .as_ref()
            .and_then(super::player::motion_key)
            .and_then(|key| self.motion_cover(ui.ctx, &key, area.width()));
        let radius = if area.width() > 100.0 { 14.0 } else { 8.0 };
        ui.painter().shadow(
            area.translate(vec2(0.0, area.width() * 0.035)),
            Corner::Radius(radius),
            area.width() * 0.05,
            Color::black(0.3),
        );
        widgets::cover(ui, area, moving.or(still), radius, app.dark);
    }

    fn queue_names(&mut self, ui: &mut Ui, app: &App, area: Rect, size: f32, centred: bool) {
        let title = rect(area.min.x, area.min.y, area.width(), size + 6.0);
        self.title_line(ui, app, title, size, centred);
        let credits = rect(area.min.x, title.max.y + 5.0, area.width(), 20.0);
        self.credits_line(ui, app, "queue-credits", credits, 15.0, centred);
    }

    fn queue_list(&mut self, ui: &mut Ui, app: &App) {
        self.queue_modes(ui, app);
        ui.space(spacing::LG);
        if self
            .track_drag
            .as_ref()
            .is_some_and(|drag| drag.playlist != page_key(app, drag.from))
        {
            self.track_drag = None;
        }
        self.drag_rows.clear();
        ui.spacing = 0.0;
        let upcoming = app.upcoming();
        let chosen = app.chosen_upcoming();
        // Beside the first title, whichever it is.
        let line = rect(ui.next_pos().x, ui.next_pos().y, ui.available_width(), 28.0);
        let buttons = self.queue_actions(ui, app, line);
        if chosen > 0 {
            let songs = &upcoming[..chosen];
            let from = source(app, songs).map(|name| fill("From {0}", &[&name]));
            heading(ui, tr("Keep Listening"), from.as_deref(), app.dark, buttons);
            self.queue_rows(ui, app, 0, songs);
            ui.space(spacing::LG);
        }
        if chosen < upcoming.len() {
            let after = if chosen > 0 {
                tr("They go on by themselves when the queue ends")
            } else {
                tr("They go on by themselves after this song")
            };
            heading(
                ui,
                tr("Similar Songs"),
                Some(after),
                app.dark,
                if chosen == 0 { buttons } else { 0.0 },
            );
            self.queue_rows(ui, app, chosen, &upcoming[chosen..]);
        } else if upcoming.is_empty() {
            let (title, text) = if app.repeat != Repeat::Off {
                (
                    tr("Repeat On"),
                    tr("The music starts again when the queue ends"),
                )
            } else if app.awaits_similar() {
                (
                    tr("Similar Songs"),
                    tr("Looking for what to play after this song…"),
                )
            } else if app.goes_on() {
                (
                    tr("Last song in the queue"),
                    tr("Then similar songs follow, if Apple Music has any"),
                )
            } else {
                (
                    tr("Last song in the queue"),
                    tr("Turn on ∞ to go on with similar songs"),
                )
            };
            heading(ui, title, Some(text), app.dark, buttons);
        }
        self.drop_queued(ui, app);
    }

    /// Returns the width to leave free at the end of the first heading.
    fn queue_actions(&mut self, ui: &mut Ui, app: &App, line: Rect) -> f32 {
        let mut reserved = 0.0;
        if !app.queue_history.is_empty() {
            for redo in [false, true] {
                let x = line.max.x - if redo { 34.0 } else { 72.0 };
                let button = rect(x, line.min.y - 2.0, 34.0, line.height());
                self.queue_edit_button(
                    ui,
                    app.queue_history.command(redo),
                    redo,
                    button,
                    None,
                    1.0,
                );
            }
            reserved = 78.0;
        }
        if app.upcoming().is_empty() {
            return reserved;
        }
        let style = TextStyle::new(13.5).weight(Weight::Semibold);
        let text = ui.layout_text(tr("Clear"), &style);
        let width = text.size.x + 24.0;
        let pill = rect(
            line.max.x - reserved - width,
            line.min.y - 2.0,
            width,
            line.height(),
        );
        let id = ui.make_id("queue-clear");
        let response = ui.interact(id, pill, Sense::Click);
        queue_focus(ui, id);
        if let Some(node) = ui.access(id, rust_glass::accessibility::Role::Button, pill) {
            node.label(tr("Clear Queue"));
        }
        if response.hovered {
            ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
            tooltip(ui.ctx, id, pill, tr("Clear Queue"));
        }
        let ink = colors::label(app.dark);
        let wash = ink.alpha(if response.held {
            0.24
        } else if response.hovered {
            0.16
        } else {
            0.1
        });
        ui.painter().fill(pill, Corner::Capsule, wash);
        ui.painter().text_centered(pill, &text, ink, 1.0);
        ui.focus_ring(id, pill, Corner::Capsule);
        if response.clicked() {
            self.track_drag = None;
            self.send(Message::QueueClear);
        }
        reserved + width + 8.0
    }

    /// The play modes, as wide as the list.
    fn queue_modes(&mut self, ui: &mut Ui, app: &App) {
        let area = ui.allocate(vec2(ui.available_width(), PILL));
        let gap = 10.0;
        let can_save = app.queue_songs().next().is_some();
        let count = if can_save { 5 } else { 4 };
        let wide = (area.width() + gap) / count as f32 - gap;
        let autoplay = app.goes_on();
        let timer = match app.sleeps_in() {
            Some(minutes) => fill("Music stops in {0} minutes", &[&minutes]),
            None if app.sleeps() => tr("Music stops at the end of this song").into(),
            None => tr("Sleep timer").to_string(),
        };
        let modes = [
            (
                if app.shuffle {
                    tr("Shuffle On")
                } else {
                    tr("Shuffle")
                },
                app.shuffle,
                Some(Message::ToggleShuffle),
            ),
            (
                app.repeat.label(),
                app.repeat != Repeat::Off,
                Some(Message::CycleRepeat),
            ),
            (
                if autoplay {
                    tr("Similar songs after the queue: on")
                } else {
                    tr("Similar songs after the queue: off")
                },
                autoplay,
                Some(Message::ToggleAutoplay),
            ),
            (&timer, app.sleeps(), None),
            (
                if app.new_playlist.started() {
                    tr("Add Queue to Draft…")
                } else {
                    tr("Save Queue as Playlist…")
                },
                false,
                Some(Message::QueueToPlaylist),
            ),
        ];
        let menu = Id::new("sleep-timer");
        let ink = colors::label(app.dark);
        for (index, (name, active, message)) in modes.into_iter().take(count).enumerate() {
            let x = area.min.x + (wide + gap) * index as f32;
            let pill = rect(x, area.min.y, wide, PILL);
            let id = ui.make_id(("queue-mode", index));
            let response = ui.interact(id, pill, Sense::Click);
            queue_focus(ui, id);
            if let Some(node) = ui.access(id, rust_glass::accessibility::Role::Button, pill) {
                node.label(name);
                if index < 3 {
                    node.toggled(active);
                }
            }
            if response.hovered {
                ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
                tooltip(ui.ctx, id, pill, name);
            }
            // The play modes reverse their glyph and background together.
            let mode = match index {
                0 => Some(Mode::Shuffle(app.shuffle)),
                1 => Some(Mode::Repeat(app.repeat)),
                _ => None,
            };
            let rest = if response.hovered { 0.16 } else { 0.1 };
            let (fill, color) = match (mode, active) {
                (Some(_), true) => modes::selected(app.dark),
                (Some(_), false) => (ink.alpha(rest), ink),
                (None, _) => {
                    let lit = ui.ctx.animate_bool(id.with("lit"), active, Tuning::SNAP);
                    let fill = ink.alpha(rest + (0.92 - rest) * lit.clamp(0.0, 1.0));
                    let color = if active {
                        colors::canvas(app.dark)
                    } else {
                        ink
                    };
                    (fill, color)
                }
            };
            ui.painter().fill(pill, Corner::Capsule, fill);
            let center = pill.center();
            match (mode, index) {
                (Some(mode), _) => {
                    let at = center - vec2(0.0, mode.lift(ui.ctx, id));
                    mode.icon().draw_width(ui, at, color, 33.0);
                }
                (_, 2) => ui.painter().icon(center, 24.0, Icon::Infinity, color),
                (_, 3) => ui.painter().icon(center, 21.0, Icon::Clock, color),
                _ => {
                    // A list with a plus, distinct from adding a song to the library.
                    let mut painter = ui.painter();
                    for (offset, width) in [(-7.0, 18.0), (-1.0, 10.0), (5.0, 10.0)] {
                        painter.fill(
                            rect(center.x - 10.0, center.y + offset, width, 2.0),
                            Corner::Capsule,
                            color,
                        );
                    }
                    painter.icon(center + vec2(6.5, 3.0), 15.0, Icon::Plus, color);
                }
            }
            ui.focus_ring(id, pill, Corner::Capsule);
            match message {
                Some(message) if response.clicked() => self.send(message),
                None => {
                    if response.clicked() {
                        ui.ctx.toggle_popup(menu);
                    }
                    popup(ui.ctx, menu, pill, 250.0, |ui| {
                        self.timer_menu(ui, app, menu)
                    });
                }
                _ => {}
            }
        }
    }

    pub(super) fn timer_menu(&mut self, ui: &mut Ui, app: &App, menu: Id) {
        let minutes = [15, 30, 45, 60, 90].map(|minutes| {
            let name = fill("{0} minutes", &[&minutes]);
            (name, Some(Sleep::After(minutes)))
        });
        let end = (tr("End of the song").into(), Some(Sleep::EndOfSong));
        let off = (tr("Turn off the timer").into(), None);
        let entries = minutes.into_iter().chain([end]);
        for (name, sleep) in entries.chain(app.sleeps().then_some(off)) {
            if ui.add(MenuItem::new(&name)).clicked() {
                self.send(Message::Sound(SoundMsg::Sleep(sleep)));
                ui.ctx.set_popup(menu, false);
            }
        }
    }

    /// `tracks` of the queue, the first of which is the upcoming one `first`.
    fn queue_rows(&mut self, ui: &mut Ui, app: &App, first: usize, tracks: &[am_core::Track]) {
        for (offset, track) in tracks.iter().enumerate() {
            let place = first + offset;
            let area = ui.allocate(vec2(ui.available_width(), ROW));
            self.drag_rows.push((place, area));
            let index = app.queue_index + 1 + place;
            let id = row_id(ui, app, "queue-row", index);
            let menu = ui.ctx.popup_open(id.with("ctx"));
            if !area.expand(192.0).intersects(&ui.clip) && !ui.ctx.accessibility() && !menu {
                continue;
            }
            let response = ui.interact(id, area, Sense::Click);
            let touch = ui.ctx.input.touch;
            let grip_response = if touch {
                Some(ui.interact(
                    id.with("grip"),
                    rect(area.max.x - 44.0, area.min.y, 44.0, area.height()),
                    Sense::Drag,
                ))
            } else {
                None
            };
            queue_focus(ui, id);
            if let Some(node) = ui.access(id, rust_glass::accessibility::Role::Button, area) {
                node.label(format!("{}, {}", track.title, track.artist));
                node.disabled |= track.info.unavailable;
            }
            let carried = self
                .track_drag
                .as_ref()
                .is_some_and(|drag| drag.from == place);
            if area.intersects(&ui.clip) {
                let opacity = ui.opacity;
                if carried {
                    ui.opacity *= 0.3;
                }
                if response.hovered && self.track_drag.is_none() {
                    ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
                    let wash = colors::label(app.dark).alpha(0.06);
                    let around = area.expand2(vec2(8.0, 0.0));
                    ui.painter().fill(around, Corner::Radius(10.0), wash);
                }
                self.queue_row(ui, app, area, track, id);
                ui.opacity = opacity;
                ui.focus_ring(id, area, Corner::Radius(10.0));
            }
            self.request_visible_artwork(area.intersects(&ui.clip), track.artwork.as_ref());
            if self.track_drag.is_none() {
                // A press that moves picks the row up; a click never does.
                let moved = response
                    .pointer
                    .is_some_and(|at| (at - ui.ctx.input.press_origin).length() > SLOP);
                let on_grip = grip_response.as_ref().is_some_and(|r| r.held);
                if (response.held || on_grip)
                    && (touch || ui.ctx.dragged_id().is_none())
                    && moved
                    && (!touch || on_grip)
                {
                    self.track_drag = Some(TrackDrag {
                        playlist: page_key(app, place),
                        from: place,
                        grab: ui.ctx.input.press_origin.y - area.min.y,
                        zone: 0.0,
                        target: place,
                    });
                } else if super::song_click::play(ui, app, &response, track, false) {
                    self.send(app.play_queue_row(index));
                }
            }
            self.track_menu_at(ui, &response, track, app, Some(index));
        }
    }

    /// Cover, names and the grip that says the row can be moved.
    fn queue_row(&self, ui: &mut Ui, app: &App, area: Rect, track: &am_core::Track, id: Id) {
        let middle = area.center().y;
        let art = rect(area.min.x, middle - ART * 0.5, ART, ART);
        let image = self.listed_artwork(track.artwork.as_ref());
        widgets::cover(ui, art, image, 6.0, app.dark);
        let (ink, soft) = (colors::label(app.dark), colors::secondary(app.dark));
        let grip = area.max.x - 26.0;
        for line in [-5.0, 0.0, 5.0] {
            let line = rect(grip, middle + line - 0.75, 20.0, 1.5);
            ui.painter().fill(line, Corner::Capsule, soft.alpha(0.55));
        }
        let mut end = grip - 14.0;
        if area.width() >= 380.0 && track.duration_ms.is_some() {
            let time = am_platform::format_duration(track.duration_ms);
            let time = ui.layout_text(&time, &TextStyle::new(13.0));
            let at = vec2(end - time.size.x, middle - time.size.y * 0.5);
            ui.painter().text(at, &time, soft);
            end = at.x - 12.0;
        }
        let left = art.max.x + 14.0;
        let badge = if track.info.explicit { 17.0 } else { 0.0 };
        let title = widgets::fitted(&track.title, end - left - badge, 15.5);
        let title = ui.layout_text(&title, &TextStyle::new(15.5).weight(Weight::Medium));
        let at = vec2(left, middle - 20.0);
        ui.painter().text(at, &title, ink);
        if track.info.explicit {
            let at = at + vec2(title.size.x + 6.0, 4.5);
            crate::glyphs::EXPLICIT.draw(ui, at, 11.0, soft);
        }
        self.song_credits(
            ui,
            id,
            rect(left, middle + 2., end - left, 18.),
            track,
            13.,
            soft,
        );
    }

    /// Draws the row in the hand and moves it when it is let go.
    fn drop_queued(&mut self, ui: &mut Ui, app: &App) {
        let Some(drag) = self.track_drag.clone() else {
            return;
        };
        let (Some(pointer), Some(track)) = (ui.ctx.input.pointer, app.upcoming().get(drag.from))
        else {
            self.track_drag = None;
            return;
        };
        let land = queue_insertion(&self.drag_rows, drag.from, pointer, app.upcoming().len());
        if ui.ctx.input.released {
            self.track_drag = None;
            if let Some(to) = land.filter(|to| *to != drag.from) {
                let first = app.queue_index + 1;
                if let (Some(from), Some(to)) =
                    (app.queue_row(first + drag.from), app.queue_row(first + to))
                {
                    self.send(Message::MoveQueueRow { from, to });
                }
            }
            return;
        }
        // The carried row can have scrolled out of sight. Every queue row
        // shares the same horizontal bounds.
        let Some((_, place)) = self.drag_rows.first().copied() else {
            return;
        };
        // Above every row, on a plate of glass under the pointer.
        let at = rect(place.min.x, pointer.y - drag.grab, place.width(), ROW);
        let id = Id::new("carried queue row");
        let layer = ui.ctx.layer(id, Order::Tooltip);
        let mut material = ui.ctx.theme.regular;
        material.shadow *= 1.6;
        let plate = at.expand2(vec2(8.0, 0.0));
        let mut glass = Glass::new(plate, Corner::Radius(12.0), material).presence(1.0);
        let surface = ui
            .ctx
            .prepare_glass(id.with("plate"), &mut glass, true)
            .surface();
        let mut lifted = Ui::new(&mut *ui.ctx, layer, id.with("copy"), at);
        lifted.surface = surface;
        lifted.painter().glass(&glass);
        self.queue_row(&mut lifted, app, at, track, id.with("copy"));
        let target = land.unwrap_or(drag.from);
        let line = line_y(&self.drag_rows, drag.from, target).or_else(|| {
            let (first, top) = self.drag_rows.first()?;
            let (last, bottom) = self.drag_rows.last()?;
            if target == drag.from {
                None
            } else if target < *first {
                Some(top.min.y)
            } else if target > *last {
                Some(bottom.max.y)
            } else {
                None
            }
        });
        if let Some(y) = line {
            let accent = crate::song_tone::accent(colors::SYSTEM_BLUE);
            let line = rect(place.min.x, y - 1.5, place.width(), 3.0);
            // Over the plate, which would hide it.
            let clip = ui.clip;
            let mut painter = ui.ctx.painter(layer, clip);
            painter.fill(line, Corner::Capsule, accent);
        }
    }
}

/// Where the songs come from: the page they were started on, or their album
/// when they share one.
fn source(app: &App, songs: &[am_core::Track]) -> Option<String> {
    let album = &songs.first()?.album;
    app.queue_source.clone().or_else(|| {
        let shared = songs.len() > 1 && songs.iter().all(|song| song.album == *album);
        (shared && !album.is_empty()).then(|| album.clone())
    })
}

fn heading(ui: &mut Ui, title: &str, subtitle: Option<&str>, dark: bool, reserved: f32) {
    let width = ui.available_width();
    let area = ui.allocate(vec2(width, if subtitle.is_some() { 56.0 } else { 36.0 }));
    let ink = colors::label(dark);
    let style = TextStyle::new(18.0)
        .weight(Weight::Bold)
        .truncate((width - reserved).max(0.0));
    let title = ui.layout_text(title, &style);
    ui.painter().text(area.min, &title, ink);
    if let Some(subtitle) = subtitle {
        let subtitle = widgets::fitted(subtitle, width, 14.0);
        let at = area.min + vec2(0.0, 25.0);
        widgets::text(
            ui,
            at,
            &subtitle,
            14.0,
            Weight::Regular,
            colors::secondary(dark),
        );
    }
}

#[cfg(test)]
mod toggle_tests {
    use super::*;
    use crate::glass::preview_tests::{preview_app, services};

    #[tokio::test]
    async fn the_queue_button_closes_the_queue_it_opened() {
        let mut app = preview_app(services().await);
        let (sender, mut sent) = tokio::sync::mpsc::unbounded_channel();
        app.input = sender;
        let state = app.app.clone();
        let mut press = |app: &mut GlassApp| {
            app.toggle_queue(&state.lock());
            let message = sent.try_recv().expect("a message");
            drop(state.lock().dispatch(message));
            state.lock().screen.clone()
        };
        app.app.lock().screen = Screen::Songs;
        assert_eq!(press(&mut app), Screen::Queue);
        assert_eq!(press(&mut app), Screen::Songs);
        // Opened on the queue, with nothing before it.
        app.app.lock().screen = Screen::Queue;
        app.app.lock().history.clear();
        assert_eq!(press(&mut app), Screen::Home);
    }
}
