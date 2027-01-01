//! The bar of the macOS 27 look in a wide window: the transport, the song over a
//! hairline of progress, and the buttons of the song. From the pull request of
//! LinuxAPerte.

use super::*;

const COVER: f32 = 34.0;
/// Between the groups, and around them at the ends of the capsule.
const GAP: f32 = 12.0;

fn transport(area: Rect, show: PlayerButtons) -> Rect {
    let width = controls::transport_width(show, true);
    rect(
        area.min.x + GAP,
        area.center().y - CONTROL * 0.5,
        width,
        CONTROL,
    )
}

/// Room for the buttons after the song, 4 points apart.
fn trailing(area: Rect, show: PlayerButtons) -> Rect {
    let buttons = [
        show.quality,
        show.favourite,
        show.effects,
        show.connect,
        show.lyrics,
        show.queue,
        show.volume,
    ];
    // One mini player button at most, plus the macOS route picker.
    let count = buttons.into_iter().filter(|shown| *shown).count()
        + usize::from(super::super::mini_player::OFFERED || super::super::mini::OFFERED)
        + usize::from(cfg!(target_os = "macos"));
    let width = ((CONTROL + 4.0) * count as f32 - 4.0).max(0.0);
    let top = area.center().y - CONTROL * 0.5;
    rect(area.max.x - GAP - width, top, width, CONTROL)
}

/// The part of the bar between the transport and the buttons after the song.
fn song_area(area: Rect, show: PlayerButtons) -> Rect {
    Rect {
        min: vec2(transport(area, show).max.x + GAP, area.min.y),
        max: vec2(trailing(area, show).min.x - GAP, area.max.y),
    }
}

impl GlassApp {
    pub(super) fn player_golden(&mut self, ui: &mut Ui, app: &App, area: Rect) {
        let show = crate::glass::connect::buttons(app);
        ui.row_in_rect("player-transport", transport(area, show), |ui| {
            if show.shuffle {
                self.shuffle_button(ui, app);
            }
            self.transport_buttons(ui, app, show.previous, show.next);
            if show.repeat {
                self.repeat_button(ui, app);
            }
        });
        self.golden_song(ui, app, song_area(area, show));
        ui.row_in_rect("player-trailing", trailing(area, show), |ui| {
            if show.quality {
                let sound = ui.allocate(vec2(CONTROL, CONTROL));
                self.sound_badge(ui, app, sound);
            }
            if show.favourite {
                let heart = ui.allocate(vec2(CONTROL, CONTROL));
                self.favourite_button(ui, app, heart);
            }
            #[cfg(target_os = "macos")]
            self.airplay_button(ui, app);
            if show.effects {
                self.effects_button(ui, app, "bar");
            }
            if show.connect {
                self.connect_button(ui, app, "bar");
            }
            if show.lyrics {
                self.lyrics_button(ui, app);
            }
            if show.queue && queue_toggle(ui, &mut self.queue_sidebar, app.screen == Screen::Queue)
            {
                self.toggle_queue(app);
                ui.ctx.request_repaint();
            }
            if show.volume {
                self.volume_button(ui, app);
            }
            if super::super::mini_player::OFFERED {
                self.mini_player_button(ui, app);
            } else if super::super::mini::OFFERED {
                self.mini_button(ui);
            }
        });
    }

    fn golden_song(&mut self, ui: &mut Ui, app: &App, area: Rect) {
        let turn = self.follow_turn(ui.ctx, app);
        let middle = area.center().y - 2.0;
        let art = rect(area.min.x, middle - COVER * 0.5, COVER, COVER);
        self.player_art(ui, app, art, turn);
        // Nothing a song offers can be done with the radio.
        let song = app.now.is_some() && !app.on_radio();
        let dots = if song { 40.0 } else { 0.0 };
        let left = art.max.x + 8.0;
        let width = (area.max.x - dots - left).max(40.0);
        let title = rect(left, middle - 16.0, width, 17.0);
        let credits = rect(left, middle, width, 16.0);
        if song {
            self.golden_options(ui, app, vec2(area.max.x - 20.0, middle));
        }
        // The times take the place of the credits while the pointer is on the line.
        let line = rect(area.min.x, area.max.y - 12.0, area.width(), 12.0);
        let times = if app.now.is_none() {
            0.0
        } else if app.on_air() {
            self.seeking = false;
            on_air(ui, line);
            0.0
        } else {
            let id = ui.make_id("player-times");
            let open: bool = ui.ctx.get(id);
            // The duration is a button: the way to it does not close the times.
            let button = Rect {
                min: vec2(credits.max.x - TIME - 8.0, credits.min.y),
                max: vec2(credits.max.x, line.max.y),
            };
            let pointer = ui.ctx.input.pointer;
            let kept = open && pointer.is_some_and(|pointer| button.contains(pointer));
            let open = self.scrubber(ui, app, line, 2.0) || kept;
            ui.ctx.set(id, open);
            let shown = ui.ctx.animate_bool(id.with("shown"), open, Tuning::SNAP);
            if shown > 0.01 {
                let opacity = ui.opacity;
                ui.opacity = opacity * shown;
                self.times(ui, app, credits);
                ui.opacity = opacity;
            }
            shown
        };
        let lines = [(title, 13.5), (credits, 13.0)];
        self.turning_titles(ui, lines, false, turn, |me, ui, [title, credits]| {
            me.title_line(ui, app, title, 13.5, false);
            if times < 0.99 {
                let opacity = ui.opacity;
                ui.opacity = opacity * (1.0 - times);
                me.credits_line(ui, app, "player-credits", credits, 13.0, false);
                ui.opacity = opacity;
            }
        });
    }

    /// The dots that open the menu of the song.
    fn golden_options(&mut self, ui: &mut Ui, app: &App, center: Vec2) {
        let area = Rect::from_center_size(center, Vec2::splat(CONTROL));
        let name = tr("More Options");
        let mut response = ui.interact(ui.make_id("player-options"), area, Sense::Click);
        controls::accessible(ui, &response, name, true);
        if response.hovered {
            let fill = ui.surface.fill_color();
            ui.painter().fill(area, Corner::Capsule, fill);
        }
        let color = crate::song_tone::text(ui.surface.text_color());
        ui.painter().icon(center, 20.0, Icon::Ellipsis, color);
        ui.focus_ring(response.id, area, Corner::Capsule);
        let Some(track) = app.now.clone() else {
            return;
        };
        response.secondary_clicked |= response.clicked;
        if response.secondary_clicked || ui.ctx.popup_open(response.id.with("ctx")) {
            self.track_menu(ui, &response, &track, app);
        }
    }
}
