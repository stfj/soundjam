//! The mini player of the Mac: the window itself, made small and kept above the
//! other programs. It is a bar or a large cover, and a double click passes from one
//! to the other.

use std::time::{Duration, Instant};

use rust_glass::context::Cursor;
use rust_glass::input::Key;
use rust_glass::prelude::*;
use rust_glass::widgets::panel::region;

use super::player::bare_button;
use super::{icons, marquee, GlassApp};
use crate::lang::tr;
use crate::theme::colors;
use crate::widgets;
use crate::{App, Message};

/// Only the Mac keeps a window above the others, and where it was put, everywhere.
pub(super) const OFFERED: bool = cfg!(target_os = "macos");

/// Side of a button.
const BUTTON: f32 = 32.0;
/// A window narrower than this is still the mini player.
const NARROW: f32 = 380.0;
/// How long the window may take to grow back.
const GROWING: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Form {
    #[default]
    Bar,
    Cover,
}

impl Form {
    fn size(self) -> Vec2 {
        match self {
            Self::Bar => vec2(320.0, 72.0),
            Self::Cover => vec2(240.0, 340.0),
        }
    }

    fn other(self) -> Self {
        match self {
            Self::Bar => Self::Cover,
            Self::Cover => Self::Bar,
        }
    }
}

#[derive(Default)]
pub(super) struct Mini {
    on: bool,
    /// The one in use, or the last one.
    form: Form,
    /// The window was told to grow, and may not have done it yet.
    grows_since: Option<Instant>,
    /// It has to leave the full screen first.
    waits: Option<Instant>,
}

impl GlassApp {
    /// The window has, or still has, the size of the mini player.
    pub(super) fn is_mini(&self) -> bool {
        self.mini.on || self.mini.grows_since.is_some()
    }

    pub(super) fn open_mini(&mut self, ctx: &mut Context) {
        if !OFFERED || self.welcome.shown {
            return;
        }
        if self.fills_screen() {
            self.leave_full_screen(ctx);
            self.mini.waits = Some(Instant::now() + super::full_screen::LEAVING);
            return;
        }
        self.mini.waits = None;
        self.mini.on = true;
        self.mini.grows_since = None;
        // What was open over the page has no room here.
        self.big_player.open = false;
        ctx.mini_window(Some(self.mini.form.size()));
        ctx.request_repaint();
    }

    pub(super) fn close_mini(&mut self, ctx: &mut Context) {
        if self.mini.on {
            self.mini.on = false;
            self.mini.grows_since = Some(Instant::now());
            ctx.mini_window(None);
            ctx.request_repaint();
        }
    }

    /// Before anything is drawn: the keys, and what the window has done since.
    pub(super) fn follow_mini(&mut self, ctx: &mut Context) {
        if let Some(at) = self.mini.waits {
            let left = at.saturating_duration_since(Instant::now());
            if left.is_zero() {
                self.open_mini(ctx);
            } else {
                ctx.request_repaint_after(left);
            }
        }
        if let Some(since) = self.mini.grows_since {
            let grown = ctx.screen.width() * ctx.zoom >= NARROW;
            if grown || since.elapsed() > GROWING {
                self.mini.grows_since = None;
            } else {
                ctx.request_repaint();
            }
        }
        if !OFFERED {
            return;
        }
        let input = &mut ctx.input;
        let toggles = |(key, held): &(Key, rust_glass::input::Modifiers)| {
            *key == Key::Char('m') && held.command && held.shift && !held.alt && !held.ctrl
        };
        if input.keys.iter().any(toggles) {
            let fresh = input.key_once(Key::Char('m'));
            input.take_key(Key::Char('m'));
            match (fresh, self.mini.on) {
                (true, true) => self.close_mini(ctx),
                (true, false) => self.open_mini(ctx),
                _ => {}
            }
        } else if self.mini.on {
            // The search and the settings are pages: they need the whole window.
            let page = |(key, held): &(Key, rust_glass::input::Modifiers)| {
                held.command && matches!(key, Key::Char('f' | ','))
            };
            let leaves = input.keys.iter().any(page);
            if leaves || input.take_key(Key::Escape) {
                self.close_mini(ctx);
            }
        }
    }

    /// Draws the mini player in place of everything else. False when it is closed.
    pub(super) fn draw_mini(&mut self, ctx: &mut Context, app: &App) -> bool {
        if !self.is_mini() {
            return false;
        }
        // While it grows only the colours of the song show.
        if self.mini.on {
            let form = self.mini.form;
            let size = form.size();
            let area = rect(0.0, 0.0, size.x, size.y);
            let taken = region(ctx, "mini-player", area, |ui| {
                ui.spacing = 4.0;
                match form {
                    Form::Bar => self.mini_bar(ui, app, area),
                    Form::Cover => self.mini_cover(ui, app, area),
                }
            });
            self.move_mini(ctx, &taken);
        }
        true
    }

    /// Everything but the controls moves the window, and a double click on it
    /// changes its form.
    fn move_mini(&mut self, ctx: &mut Context, taken: &[Rect]) {
        let Some(pointer) = ctx.input.pointer.filter(|_| ctx.input.pressed) else {
            return;
        };
        if taken.iter().any(|area| area.contains(pointer)) {
            return;
        }
        if ctx.input.double_clicked {
            self.mini.form = self.mini.form.other();
            ctx.mini_window(Some(self.mini.form.size()));
            ctx.request_repaint();
        } else {
            ctx.drag_window();
        }
    }

    /// Returns the areas that are not for moving the window.
    fn mini_bar(&mut self, ui: &mut Ui, app: &App, area: Rect) -> Vec<Rect> {
        let art = rect(10.0, 9.0, 52.0, 52.0);
        let image = self.artwork(app.now.as_ref().and_then(|t| t.artwork.as_ref()));
        widgets::cover(ui, art, image, 8.0, app.dark);
        let hovered = ui.ctx.input.pointer.is_some_and(|at| area.contains(at));
        // A button in a corner of the cover leaves the rest of it to be dragged.
        let grow = rect(art.min.x + 3.0, art.min.y + 3.0, 22.0, 22.0);
        self.mini_grow(ui, grow, hovered);

        let wide = BUTTON * 3.0 + 8.0;
        let controls = rect(area.max.x - wide - 8.0, 19.0, wide, BUTTON);
        let text = art.max.x + 10.0;
        let width = controls.min.x - text - 6.0;
        self.mini_titles(
            ui,
            app,
            [rect(text, 17.0, width, 17.0), rect(text, 36.0, width, 16.0)],
            false,
        );
        ui.row_in_rect("mini-controls", controls, |ui| {
            self.mini_heart(ui, app);
            self.transport_buttons(ui, app, false, true);
        });
        mini_progress(ui, app, rect(0.0, area.max.y - 3.0, area.width(), 3.0));
        vec![grow, controls]
    }

    fn mini_cover(&mut self, ui: &mut Ui, app: &App, area: Rect) -> Vec<Rect> {
        let art = rect(0.0, 0.0, area.width(), area.width());
        let image = self.artwork(app.now.as_ref().and_then(|t| t.artwork.as_ref()));
        widgets::cover(ui, art, image, 0.0, app.dark);
        let hovered = ui.ctx.input.pointer.is_some_and(|at| area.contains(at));
        let grow = rect(art.max.x - 38.0, 10.0, 28.0, 28.0);
        self.mini_grow(ui, grow, hovered);
        mini_progress(ui, app, rect(0.0, art.max.y, area.width(), 3.0));

        let width = area.width() - 28.0;
        let title = rect(14.0, art.max.y + 13.0, width, 17.0);
        let artist = rect(14.0, art.max.y + 32.0, width, 16.0);
        self.mini_titles(ui, app, [title, artist], true);
        let wide = BUTTON * 5.0 + 16.0;
        let left = (area.width() - wide) * 0.5;
        let controls = rect(left, area.max.y - BUTTON - 10.0, wide, BUTTON);
        ui.row_in_rect("mini-controls", controls, |ui| {
            // No tooltips: they would cover half of the window.
            let label = if app.shuffle {
                tr("Shuffle On")
            } else {
                tr("Shuffle")
            };
            let (place, _, clicked) = bare_button(ui, label, true);
            let color = if app.shuffle {
                crate::song_tone::accent(colors::SYSTEM_BLUE)
            } else {
                ui.surface.secondary_color()
            };
            icons::SHUFFLE.draw(ui, place.center(), color);
            if clicked {
                self.send(Message::ToggleShuffle);
            }
            self.transport_buttons(ui, app, true, true);
            self.mini_heart(ui, app);
        });
        vec![grow, controls]
    }

    /// The button that brings the window back, while the pointer is on the player.
    fn mini_grow(&mut self, ui: &mut Ui, area: Rect, shown: bool) {
        let id = ui.make_id("mini-grow");
        let response = ui.interact(id, area, Sense::Click);
        if let Some(node) = ui.access(id, rust_glass::accessibility::Role::Button, area) {
            node.label(tr("Show Window"));
        }
        ui.ctx.focusable(id);
        let shown = shown || ui.ctx.shows_focus(id);
        let alpha = ui.ctx.animate_bool(id.with("shown"), shown, Tuning::PRESS);
        let alpha = alpha.clamp(0.0, 1.0);
        if alpha > 0.01 {
            let fill = if response.hovered { 0.75 } else { 0.5 };
            ui.painter()
                .fill(area, Corner::Capsule, Color::BLACK.fade(fill * alpha));
            let size = area.width() * 0.56;
            ui.painter().icon(
                area.center(),
                size,
                Icon::ChevronsUpDown,
                Color::WHITE.fade(alpha),
            );
        }
        if response.hovered {
            ui.ctx.cursor = Cursor::Pointer;
        }
        ui.focus_ring(id, area, Corner::Capsule);
        if response.clicked {
            self.close_mini(ui.ctx);
        }
    }

    fn mini_titles(&self, ui: &mut Ui, app: &App, lines: [Rect; 2], centred: bool) {
        let (title, artist) = match &app.now {
            Some(track) => (track.title.as_str(), track.artist.as_str()),
            None => ("Soundjam", tr("Choose a song to start")),
        };
        let bright = crate::song_tone::text(ui.surface.text_color());
        let soft = ui.surface.secondary_color();
        let strong = TextStyle::new(14.0).weight(Weight::Semibold);
        let plain = TextStyle::new(12.5);
        for (key, area, text, style, color) in [
            ("mini-title", lines[0], title, strong, bright),
            ("mini-artist", lines[1], artist, plain, soft),
        ] {
            let segments = [marquee::Segment::plain(text)];
            marquee::line(ui, key, area, &segments, &style, color, centred);
        }
    }

    fn mini_heart(&mut self, ui: &mut Ui, app: &App) {
        // The radio is not a song to keep.
        let track = app.now.as_ref().filter(|_| !app.on_radio());
        let favourite = track.is_some_and(|track| app.favourite_ids.contains(&track.id.0));
        let label = if favourite {
            tr("Remove from Favourites")
        } else {
            tr("Add to Favourites")
        };
        let (area, _, clicked) = bare_button(ui, label, track.is_some());
        let color = if favourite {
            colors::FAVOURITE
        } else {
            ui.surface.tertiary_color()
        };
        ui.painter().icon(area.center(), 17.0, Icon::Heart, color);
        if let Some(track) = track.filter(|_| clicked) {
            self.send(Message::ToggleFavourite(Box::new(track.clone())));
        }
    }

    /// The button of the player bar that opens it.
    pub(super) fn mini_button(&mut self, ui: &mut Ui) {
        let label = tr("Mini Player");
        let (area, color, clicked) = bare_button(ui, label, true);
        // A window with a small one in its corner.
        let window = Rect::from_center_size(area.center(), vec2(18.0, 14.0));
        ui.painter().stroke(window, 3.5, 1.6, color);
        let small = rect(window.max.x - 9.5, window.max.y - 7.5, 7.0, 5.0);
        ui.painter().fill(small, 1.5, color);
        if ui.ctx.input.pointer.is_some_and(|at| area.contains(at)) {
            let id = ui.make_id("mini-hint");
            tooltip(ui.ctx, id, area, label);
        }
        if clicked {
            self.open_mini(ui.ctx);
        }
    }
}

fn mini_progress(ui: &mut Ui, app: &App, area: Rect) {
    if app.on_air() || app.now.is_none() {
        return;
    }
    let duration = app.duration_ms().unwrap_or(1).max(1) as f32;
    widgets::playback_progress(ui, area, app.position_ms() as f32 / duration, app.dark);
}
