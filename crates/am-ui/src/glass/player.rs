//! The Liquid Glass player bar anchored to the bottom of the window.

use crate::lang::tr;
use rust_glass::geometry::lerp;
use rust_glass::prelude::*;

pub(super) mod controls;
mod golden;
pub(super) mod modes;
mod overflow;

use super::{icons, marquee, GlassApp};
use crate::theme::{self, colors, Metrics};
use crate::widgets;
use crate::Screen::Lyrics;
use crate::{App, Message, Repeat, Screen};
use am_config::PlayerButtons;
use modes::Mode;

/// Height of the controls inside the bar.
const CONTROL: f32 = 32.0;
/// Room for the elapsed time beside a scrubber.
const TIME: f32 = 36.0;
/// Rounding of the bar, a soft rectangle rather than a capsule.
const BAR_RADIUS: f32 = 16.0;

/// A narrow window has a capsule, like an iPhone.
fn bar_radius(area: Rect) -> f32 {
    if area.height() < 60.0 {
        area.height() * 0.5
    } else {
        BAR_RADIUS
    }
}

// Fine type sits over a second translucent inset inside the player.
fn caption(ui: &Ui) -> Color {
    ui.surface
        .secondary_color()
        .lerp(ui.surface.text_color(), 0.36)
}

/// "LIVE" on a line that has no end, in place of the timeline.
fn on_air(ui: &mut Ui, area: Rect) {
    let color = caption(ui);
    let style = TextStyle::new(10.0).weight(Weight::Semibold);
    let layout = ui.layout_text(tr("LIVE"), &style);
    let middle = area.center();
    let half = layout.size.x * 0.5 + 8.0;
    let at = vec2(
        middle.x - layout.size.x * 0.5,
        middle.y - layout.size.y * 0.5,
    );
    ui.painter().text(at, &layout, color);
    for (from, to) in [(area.min.x, middle.x - half), (middle.x + half, area.max.x)] {
        let line = rect(from, middle.y - 1.5, (to - from).max(0.0), 3.0);
        ui.painter().fill(line, Corner::Capsule, color.alpha(0.25));
    }
}

impl GlassApp {
    #[cfg(target_os = "macos")]
    pub(super) fn choose_airplay(&self, ui: &Ui, area: Rect) {
        let sender = self.input.clone();
        let screen = ui.ctx.screen;
        let center = area.center() - screen.min;
        let x = f64::from(center.x / screen.width());
        let y = f64::from(center.y / screen.height());
        am_output::airplay::choose(x, y, move |result| {
            let _ = sender.send(Message::AirPlayChoice(result));
        });
    }

    #[cfg(target_os = "macos")]
    fn airplay_button(&self, ui: &mut Ui, app: &App) {
        let (area, base, clicked) = bare_button(ui, "AirPlay", !app.is_remote_controlling());
        let color = if app.using_airplay() {
            colors::SYSTEM_BLUE
        } else {
            base
        };
        icons::AIRPLAY.draw(ui, area.center(), color);
        if clicked {
            self.choose_airplay(ui, area);
        }
    }

    pub(super) fn draw_player(&mut self, ctx: &mut Context, app: &App, metrics: Metrics) {
        let area = rect(
            metrics.player_x,
            metrics.player_y,
            metrics.player_width,
            metrics.player_height,
        );
        // The lyrics page is dark in either theme and has its own light, which
        // fades towards the bottom: there the glass only shows what is behind.
        let on_lyrics = matches!(app.screen, Lyrics);
        let tuning = Tuning::new(0.5, 1.0);
        let clear = ctx.animate_bool(Id::new("player-over-lyrics"), on_lyrics, tuning);
        Panel::new("glass-mini-player", area)
            .corner(Corner::Radius(bar_radius(area)))
            .material(bar_material(app.dark, clear))
            .padding(if metrics.compact { 8.0 } else { 10.0 })
            .adaptive()
            .show(ctx, |ui| {
                let control_height = ui.ctx.theme.control_height;
                ui.ctx.theme.control_height = CONTROL;
                ui.spacing = 4.0;
                self.cover_wash(ui, area, 1.0 - clear);
                let inner = ui.available();
                // The 54-point compact bar has no third line for the timeline,
                // even at its maximum width.
                if !metrics.compact && inner.width() >= controls::WIDE_MIN {
                    if theme::golden() {
                        self.player_golden(ui, app, area);
                    } else {
                        self.player_wide(ui, app, inner);
                    }
                } else {
                    self.player_narrow(ui, app, inner);
                }
                ui.ctx.theme.control_height = control_height;
            });
    }

    /// The blurred cover the window takes its colors from, across the bar, so
    /// that it carries those colors as they run over the artwork.
    fn cover_wash(&self, ui: &mut Ui, area: Rect, amount: f32) {
        let strength = amount * crate::song_tone::strength();
        if theme::solid() || strength <= 0.003 {
            return;
        }
        // The glass has already measured its backdrop and chosen its ink.
        // A second cover pass must respect that choice, including on lyrics.
        let dark = ui.surface.darkness();
        for (backdrop, share, light) in self.leading_backdrops() {
            let opacity = strength * lerp(light.light, light.dark, dark) * 0.55;
            // A band across the middle of the cover, as wide as the bar is.
            ui.painter().image(
                area,
                Corner::Radius(bar_radius(area)),
                backdrop,
                rect(0.0, 0.35, 1.0, 0.3),
                Color::white((opacity * share).clamp(0.0, 1.0)),
            );
        }
    }

    fn player_wide(&mut self, ui: &mut Ui, app: &App, inner: Rect) {
        let roomy = inner.width() >= 860.0;
        let show = super::connect::buttons(app);
        let left = controls::transport_width(show, true);
        // Where there is less room the keyboard opens the mini player.
        let mini = super::mini_player::OFFERED || (roomy && super::mini::OFFERED);
        let right = controls::trailing_width(show, roomy);
        let right = match (mini, right > 0.0) {
            (true, true) => right + CONTROL + 4.0,
            (true, false) => CONTROL,
            _ => right,
        };
        let middle = inner.center().y - CONTROL * 0.5;

        let transport = rect(inner.min.x + 6.0, middle, left, CONTROL);
        ui.row_in_rect("player-transport", transport, |ui| {
            if show.shuffle {
                self.shuffle_button(ui, app);
            }
            self.transport_buttons(ui, app, show.previous, show.next);
            if show.repeat {
                self.repeat_button(ui, app);
            }
        });

        let well = rect(
            transport.max.x + 14.0,
            inner.min.y,
            inner.width() - left - right - 40.0,
            inner.height(),
        );
        self.now_playing(ui, app, well, show);
        if right == 0.0 {
            return;
        }

        let trailing = rect(inner.max.x - right - 6.0, middle, right, CONTROL);
        ui.row_in_rect("player-trailing", trailing, |ui| {
            if show.volume {
                if roomy {
                    self.volume_bar(ui, app, 84.0);
                } else {
                    self.volume_button(ui, app);
                }
            }
            #[cfg(target_os = "macos")]
            self.airplay_button(ui, app);
            if show.effects {
                self.effects_button(ui, app, "bar");
            }
            if show.connect {
                self.connect_button(ui, app, "bar");
            }
            if show.queue && queue_toggle(ui, &mut self.queue_sidebar, app.screen == Screen::Queue)
            {
                self.toggle_queue(app);
                ui.ctx.request_repaint();
            }
            if show.lyrics {
                self.lyrics_button(ui, app);
            }
            if mini {
                if super::mini_player::OFFERED {
                    self.mini_player_button(ui, app);
                } else {
                    self.mini_button(ui);
                }
            }
        });
    }

    /// The inset panel with the cover, the titles and the timeline.
    pub(super) fn now_playing(&mut self, ui: &mut Ui, app: &App, well: Rect, show: PlayerButtons) {
        let fill = ui.surface.fill_color().fade(0.66);
        ui.painter().fill(well, Corner::Radius(10.0), fill);

        let side = well.height() - 8.0;
        let art = rect(well.min.x + 4.0, well.min.y + 4.0, side, side);
        let turn = self.follow_turn(ui.ctx, app);
        self.player_art(ui, app, art, turn);

        let left = art.max.x + 12.0;
        let right = well.max.x - 12.0;
        // Mirror the quality badge when both ends are in use. Otherwise
        // let long titles use the space of the hidden controls.
        let side = if right - left >= 400.0 { 86.0 } else { CONTROL };
        let start = left + if show.quality { side } else { 0.0 };
        let end = right
            - if !show.favourite {
                0.0
            } else if show.quality {
                side
            } else {
                CONTROL
            };
        let width = (end - start).max(40.0);
        let title = rect(start, well.min.y + 4.0, width, 16.0);
        let credits = rect(title.min.x, well.min.y + 21.0, width, 15.0);
        let lines = [(title, 13.5), (credits, 12.0)];
        self.turning_titles(ui, lines, true, turn, |me, ui, [title, credits]| {
            me.title_line(ui, app, title, 13.5, true);
            me.credits_line(ui, app, "player-credits", credits, 12.0, true);
        });
        let sound = rect(left, well.min.y + 4.0, side - 6.0, CONTROL);
        if show.quality {
            self.sound_badge(ui, app, sound);
        }

        let heart = rect(right - CONTROL + 4.0, well.min.y + 4.0, CONTROL, CONTROL);
        if show.favourite {
            self.favourite_button(ui, app, heart);
        }

        let timeline = rect(left, well.max.y - 16.0, right - left, 14.0);
        self.timeline(ui, app, timeline);
    }

    fn player_narrow(&mut self, ui: &mut Ui, app: &App, inner: Rect) {
        let art = rect(inner.min.x + 6.0, inner.center().y - 19.0, 38.0, 38.0);
        let turn = self.follow_turn(ui.ctx, app);
        self.player_art(ui, app, art, turn);
        let phone = inner.width() < 430.0;
        let chosen = super::connect::buttons(app);
        // Leave room for a title, Play, Next, AirPlay and More even at
        // the minimum window width (334 points inside the compact bar).
        let minimum = controls::INSETS + 120.0 + 4.0 * (CONTROL + 4.0);
        let airplay = if cfg!(target_os = "macos") && inner.width() >= minimum {
            CONTROL + 4.0
        } else {
            0.0
        };
        let (show, mut controls) = controls::narrow(chosen, inner.width() - airplay);
        controls += airplay;
        if !phone && super::mini_player::OFFERED {
            controls += CONTROL + 4.0;
        }
        let text_width = (inner.width() - controls - controls::INSETS).max(40.0);
        let titles = vec2(art.max.x + 8.0, art.min.y + 2.0);
        self.player_titles(ui, app, titles, text_width, turn);
        let row = rect(
            inner.max.x - controls,
            inner.center().y - CONTROL * 0.5,
            controls,
            CONTROL,
        );
        ui.row_in_rect("player-compact", row, |ui| {
            if show.quality {
                let sound = ui.allocate(vec2(CONTROL, CONTROL));
                self.sound_badge(ui, app, sound);
            }
            if show.favourite {
                let heart = ui.allocate(vec2(CONTROL, CONTROL));
                self.favourite_button(ui, app, heart);
            }
            if show.shuffle {
                self.shuffle_button(ui, app);
            }
            self.transport_buttons(ui, app, show.previous, show.next);
            if show.repeat {
                self.repeat_button(ui, app);
            }
            if show.volume {
                self.volume_button(ui, app);
            }
            #[cfg(target_os = "macos")]
            if airplay > 0.0 {
                self.airplay_button(ui, app);
            }
            if show.effects {
                self.effects_button(ui, app, "bar");
            }
            if show.connect {
                self.connect_button(ui, app, "bar-narrow");
            }
            if show.queue && queue_toggle(ui, &mut self.queue_sidebar, app.screen == Screen::Queue)
            {
                self.toggle_queue(app);
                ui.ctx.request_repaint();
            }
            if show.lyrics {
                self.lyrics_button(ui, app);
            }
            if !phone && super::mini_player::OFFERED {
                self.mini_player_button(ui, app);
            }
            if chosen != show {
                overflow::menu(ui, chosen, show, |ui, id| {
                    self.other_buttons(ui, app, id, chosen, show)
                });
            }
        });
        let progress = rect(
            inner.min.x + 24.0,
            inner.max.y + 3.0,
            (inner.width() - 48.0).max(0.0),
            2.0,
        );
        if phone || app.on_air() {
            return;
        }
        let duration = app.duration_ms().unwrap_or(1).max(1) as f32;
        widgets::playback_progress(ui, progress, app.position_ms() as f32 / duration, app.dark);
    }

    fn player_art(&mut self, ui: &mut Ui, app: &App, area: Rect, turn: f32) {
        let artwork = app.now.as_ref().and_then(|track| track.artwork.as_ref());
        let still = self.artwork(artwork);
        let moving = app
            .now
            .as_ref()
            .and_then(motion_key)
            .and_then(|key| self.motion_cover(ui.ctx, &key, area.width()));
        self.turning_cover(ui, app, area, turn, moving.or(still));
        self.player_friend(ui, app, area);
        self.cover_arrow(ui, app, area);
    }

    fn player_titles(&mut self, ui: &mut Ui, app: &App, position: Vec2, width: f32, turn: f32) {
        let title = rect(position.x, position.y, width, 17.0);
        let credits = rect(position.x, position.y + 20.0, width, 16.0);
        let lines = [(title, 14.0), (credits, 13.0)];
        self.turning_titles(ui, lines, false, turn, |me, ui, [title, credits]| {
            me.title_line(ui, app, title, 14.0, false);
            me.credits_line(ui, app, "player-compact-credits", credits, 13.0, false);
        });
    }

    pub(super) fn title_line(
        &mut self,
        ui: &mut Ui,
        app: &App,
        area: Rect,
        size: f32,
        centred: bool,
    ) {
        let title = app
            .now
            .as_ref()
            .map_or("Soundjam", |track| track.title.as_str());
        let style = TextStyle::new(size).weight(Weight::Semibold);
        let color = crate::song_tone::text(ui.surface.text_color());
        let segments = [marquee::Segment::plain(title)];
        marquee::line(ui, "player-title", area, &segments, &style, color, centred);
        if let Some(track) = app.now.clone() {
            let response = ui.interact(ui.make_id("player-track-menu"), area, Sense::Click);
            if response.secondary_clicked || ui.ctx.popup_open(response.id.with("ctx")) {
                self.track_menu(ui, &response, &track, app);
            }
        }
    }

    /// Artists and album of the current track, each one opening its own page.
    pub(super) fn credits_line(
        &mut self,
        ui: &mut Ui,
        app: &App,
        key: &str,
        area: Rect,
        size: f32,
        centred: bool,
    ) {
        let style = TextStyle::new(size);
        // The compact bar has no second inset behind the artist. Keep the
        // glass's own ink over bright artwork, with less of it showing through.
        let color = if !centred && ui.surface.is_glass() {
            ui.surface.text_color().fade(0.9)
        } else {
            caption(ui)
        };
        let Some(track) = app.now.as_ref() else {
            let segments = [marquee::Segment::plain(tr("Choose a song to start"))];
            marquee::line(ui, key, area, &segments, &style, color, centred);
            return;
        };
        if app.is_mixing() {
            mixing(ui, area, size, centred, app.mix_bpm());
            return;
        }
        let links = app.links_for(track);
        self.request_links(app, track);

        // Until the catalog answers, the artist string is a single name.
        let artists: Vec<(String, Option<String>)> = match links {
            Some(links) if !links.artists.is_empty() && !app.artist_rewritten(track) => links
                .artists
                .iter()
                .map(|(id, name)| (name.clone(), Some(id.clone())))
                .collect(),
            _ => vec![(track.artist.clone(), None)],
        };
        if app.on_radio() {
            // What the show is about, which leads to no artist.
            let segments = [marquee::Segment::plain(&track.artist)];
            marquee::line(ui, key, area, &segments, &style, color, centred);
            return;
        }
        let mut segments = Vec::new();
        let mut targets = Vec::new();
        for (index, (name, id)) in artists.into_iter().enumerate() {
            if index > 0 {
                segments.push(marquee::Segment::plain(", "));
                targets.push(None);
            }
            targets.push(Some(match id {
                Some(id) => Message::OpenArtistPage {
                    id,
                    name: name.clone(),
                },
                None if app.artist_rewritten(track) => Message::OpenArtist(name.clone()),
                None => Message::OpenTrackArtist {
                    id: track.id.0.clone(),
                    name: name.clone(),
                },
            }));
            segments.push(marquee::Segment::link(name));
        }
        if !track.album.is_empty() {
            segments.push(marquee::Segment::plain(" \u{2014} "));
            targets.push(None);
            segments.push(marquee::Segment::link(track.album.clone()));
            targets.push(super::collections::open_album(track, links));
        }
        if let Some(index) = marquee::line(ui, key, area, &segments, &style, color, centred) {
            if let Some(message) = targets.swap_remove(index) {
                self.follow_credit(ui, message);
            }
        }
    }

    /// Reveal the page immediately, even from a player covering the window.
    pub(super) fn follow_credit(&mut self, ui: &mut Ui, message: Message) {
        self.big_player.open = false;
        self.close_mini(ui.ctx);
        if let Some(saved) = self.mini_player.exit(ui.ctx, self.window) {
            self.send(Message::SetMiniPlayer(saved));
        }
        self.send(message);
    }

    pub(super) fn favourite_button(&mut self, ui: &mut Ui, app: &App, area: Rect) {
        let (track, favourite, label) = favourite_action(app);
        let id = ui.make_id("player-favourite");
        let response = ui.interact(id, area, Sense::Click);
        controls::accessible(ui, &response, label, track.is_some());
        if track.is_some() {
            controls::hint(ui, &response, label);
        }
        let color = if favourite {
            colors::FAVOURITE
        } else if response.hovered && track.is_some() {
            crate::song_tone::text(ui.surface.text_color())
        } else {
            ui.surface.tertiary_color()
        };
        ui.painter().icon(area.center(), 17.0, Icon::Heart, color);
        ui.focus_ring(response.id, area, Corner::Capsule);
        if response.clicked {
            if let Some(track) = track {
                self.send(Message::ToggleFavourite(Box::new(track.clone())));
            }
        }
    }

    /// Opens the lyrics of the current song.
    fn lyrics_button(&mut self, ui: &mut Ui, app: &App) {
        let enabled = app.lyrics_available();
        if icon_button(ui, &icons::LYRICS, tr("Lyrics"), enabled) {
            self.toggle_lyrics(app);
        }
    }

    fn toggle_lyrics(&mut self, app: &App) {
        if let Some(track) = app.now.as_ref() {
            if app.screen != Lyrics {
                self.send(Message::Navigate(Screen::Lyrics));
                self.send(Message::LoadLyrics(track.id.0.clone()));
            } else {
                self.send(Message::Back);
            }
        }
    }

    pub(super) fn transport_buttons(&mut self, ui: &mut Ui, app: &App, previous: bool, next: bool) {
        let enabled = app.now.is_some();
        if previous && icon_button(ui, &icons::PREVIOUS, tr("Previous"), enabled) {
            self.send(Message::Previous);
        }
        let playing = app.transport == am_audio::Transport::Playing;
        let (icon, name) = if playing {
            (&icons::PAUSE, tr("Pause"))
        } else {
            (&icons::PLAY, tr("Play"))
        };
        if icon_button(ui, icon, name, enabled) {
            self.send(Message::TogglePlay);
        }
        if next && icon_button(ui, &icons::NEXT, tr("Next"), enabled) {
            self.send(Message::Next);
        }
    }

    pub(super) fn shuffle_button(&mut self, ui: &mut Ui, app: &App) {
        let label = if app.shuffle {
            tr("Shuffle On")
        } else {
            tr("Shuffle")
        };
        if mode_button(ui, "mode-shuffle", label, Mode::Shuffle(app.shuffle)) {
            self.send(Message::ToggleShuffle);
        }
    }

    pub(super) fn repeat_button(&mut self, ui: &mut Ui, app: &App) {
        if mode_button(
            ui,
            "mode-repeat",
            app.repeat.label(),
            Mode::Repeat(app.repeat),
        ) {
            self.send(Message::CycleRepeat);
        }
    }

    /// Elapsed time, a thin scrubber and either the duration or the time left.
    pub(super) fn timeline(&mut self, ui: &mut Ui, app: &App, area: Rect) {
        if app.on_air() {
            self.seeking = false;
            on_air(ui, area);
            return;
        }
        let end = self.times(ui, app, area);
        let bar = rect(
            area.min.x + TIME,
            area.min.y,
            (area.width() - TIME - end).max(20.0),
            area.height(),
        );
        self.scrubber(ui, app, bar, 3.0);
    }

    /// Elapsed time at the start of `area`, and at its end the duration or the
    /// time left. Returns the room the latter takes.
    fn times(&mut self, ui: &mut Ui, app: &App, area: Rect) -> f32 {
        let total = app.duration_ms();
        let position = app.position_ms();
        let secondary = caption(ui);
        let elapsed = am_platform::format_duration(app.now.as_ref().map(|_| position));
        let style = TextStyle::new(10.5);
        let layout = ui.layout_text(&elapsed, &style);
        let top = area.center().y - layout.size.y * 0.5;
        ui.painter().text(vec2(area.min.x, top), &layout, secondary);

        // Leave room for the minus sign on long tracks in both modes, so the
        // scrubber stays put even as the time left loses a digit.
        let minutes = total.unwrap_or_default().div_ceil(1000) / 60;
        let end = TIME + 7.0 * minutes.checked_ilog10().unwrap_or_default() as f32;
        let target = rect(area.max.x - end, area.min.y, end, area.height());
        let (text, color) = if let Some(ms) = total.filter(|&ms| ms > 0 && app.now.is_some()) {
            self.duration_button(ui, app, target, ms, position)
        } else {
            (am_platform::format_duration(total), secondary)
        };
        let layout = ui.layout_text(&text, &style);
        ui.painter()
            .text(vec2(area.max.x - layout.size.x, top), &layout, color);
        end
    }

    /// The line that shows the position in the song and moves it, `rest` thick
    /// without the pointer. Returns whether the pointer is on it.
    fn scrubber(&mut self, ui: &mut Ui, app: &App, bar: Rect, rest: f32) -> bool {
        let duration = app.duration_ms().unwrap_or(1).max(1) as f32;
        let position = app.position_ms();
        let fraction = position as f32 / duration;
        let (held, value) = thin_bar(ui, "player-scrubber", bar, fraction, tr("Position"), rest);
        let active = ui
            .ctx
            .input
            .pointer
            .is_some_and(|pointer| bar.contains(pointer))
            || held;
        if app.now.is_none() {
            return false;
        }
        // A drag target has no implicit accessibility node. Describe its
        // position in seconds. The player already handles Left and Right.
        if duration > 1.0 {
            let id = ui.make_id("player-scrubber");
            if let Some(node) = ui.access(id, rust_glass::accessibility::Role::Slider, bar) {
                let total = f64::from(duration) / 1000.0;
                node.label(tr("Position"))
                    .value(am_platform::format_duration(Some(position)))
                    .numeric(
                        (app.position_ms() as f64 / 1000.0).min(total),
                        0.0,
                        total,
                        None,
                    );
            }
            ui.focusable(id);
            ui.focus_ring(id, bar, Corner::Capsule);
            if let Some(seconds) = ui.ctx.take_access_number(id).filter(|s| s.is_finite()) {
                let target = (seconds as f32 * 1000.0).clamp(0.0, duration - 1.0);
                self.send(Message::Seek(target));
            }
        }
        if let Some(begins) = app.mix_begins() {
            // Where AutoMix is going to pass to the next song.
            let at = bar.min.x + bar.width() * (begins as f32 / duration).min(1.0);
            let mark = Rect::from_center_size(vec2(at, bar.center().y), vec2(3.0, 9.0));
            let color = crate::song_tone::accent(colors::SYSTEM_BLUE);
            ui.painter().fill(mark, Corner::Capsule, color);
        }
        if let Some(value) = value {
            self.seeking = true;
            self.send(Message::ScrubberMoved(value * duration));
        } else if self.seeking && !held {
            self.seeking = false;
            self.send(Message::SeekReleased);
        }
        active
    }

    fn duration_button(
        &self,
        ui: &mut Ui,
        app: &App,
        area: Rect,
        duration: u64,
        position: u64,
    ) -> (String, Color) {
        let remaining = app.services.config.lock().ui.show_remaining_time;
        let (text, label) = if remaining {
            (time_left(duration, position), tr("Show Total Duration"))
        } else {
            (
                am_platform::format_duration(Some(duration)),
                tr("Show Remaining Time"),
            )
        };
        let id = ui.make_id("player-duration");
        let response = ui.interact(id, area, Sense::Click);
        ui.focusable(id);
        if let Some(node) = ui.access(id, rust_glass::accessibility::Role::Button, area) {
            node.label(label).value(&text);
        }
        ui.focus_ring(id, area, Corner::Capsule);
        if ui.ctx.shows_focus(id) {
            // Space here should not also pause the song.
            ui.ctx.input.take_key(rust_glass::input::Key::Space);
        }
        if response.clicked {
            self.send(Message::SetRemainingTime(!remaining));
        }
        let color = if response.hovered {
            ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
            tooltip(ui.ctx, id, area, label);
            crate::song_tone::text(ui.surface.text_color())
        } else {
            ui.surface.secondary_color()
        };
        (text, color)
    }

    pub(super) fn volume_bar(&mut self, ui: &mut Ui, app: &App, width: f32) {
        let icon = ui.allocate(vec2(20.0, CONTROL));
        let color = ui.surface.secondary_color();
        let playing = app.transport == am_audio::Transport::Playing;
        widgets::speaker(ui, icon.center(), 16.0, playing, app.volume, color);
        let area = ui.allocate(vec2(width, CONTROL));
        let (_, value) = thin_bar(ui, "player-volume-bar", area, app.volume, tr("Volume"), 3.0);
        if let Some(volume) = value.filter(|volume| (volume - app.volume).abs() > 0.001) {
            self.send(Message::SetVolume(volume));
        }
        let wheel = ui
            .scroll_wheel(ui.make_id("player-volume-wheel"), area, false, true)
            .y;
        if wheel != 0.0 {
            let step = app.services.config.lock().audio.volume_step;
            let volume = (app.volume + wheel.signum() * step).clamp(0.0, 1.0);
            if (volume - app.volume).abs() > 0.001 {
                self.send(Message::SetVolume(volume));
            }
        }
    }

    /// A speaker button that opens the volume slider in a glass popup.
    fn volume_button(&mut self, ui: &mut Ui, app: &App) {
        let id = Id::new("player-volume");
        let playing = app.transport == am_audio::Transport::Playing;
        let response = widgets::speaker_button(ui, playing, app.volume);
        if response.clicked() {
            ui.ctx.toggle_popup(id);
        }
        popup(ui.ctx, id, response.rect, 180.0, |ui| {
            self.volume_bar(ui, app, 130.0);
        });
    }
}

/// Keep the last second visible until playback actually ends.
fn time_left(duration: u64, position: u64) -> String {
    let seconds = duration.saturating_sub(position).div_ceil(1000);
    format!("−{}:{:02}", seconds / 60, seconds % 60)
}

#[test]
fn time_left_counts_down_to_zero_without_wrapping() {
    assert_eq!(time_left(224_000, 68_000), "−2:36");
    assert_eq!(time_left(224_000, 223_999), "−0:01");
    assert_eq!(time_left(224_000, 224_100), "−0:00");
}

/// Two circles that pass through each other, as long as two songs are mixed.
fn mixing(ui: &mut Ui, area: Rect, size: f32, centred: bool, bpm: Option<u32>) {
    let color = crate::song_tone::accent(colors::SYSTEM_BLUE);
    let text = match bpm {
        Some(bpm) => format!("{} · {bpm} BPM", tr("Mixing")),
        None => tr("Mixing").to_owned(),
    };
    let layout = ui.layout_text(&text, &TextStyle::new(size).weight(Weight::Semibold));
    let radius = size * 0.42;
    let mark = radius * 4.0 + 8.0;
    let wide = mark + layout.size.x;
    let left = if centred {
        area.center().x - wide * 0.5
    } else {
        area.min.x
    };
    let middle = area.center().y;
    let turn = (ui.ctx.time as f32 * std::f32::consts::TAU / 2.4).sin();
    let center = left + radius * 2.0;
    for (side, alpha) in [(turn, 0.95), (-turn, 0.45)] {
        let at = vec2(center + side * radius, middle);
        let place = rect(at.x - radius, at.y - radius, radius * 2.0, radius * 2.0);
        ui.painter()
            .fill(place, Corner::Capsule, color.alpha(alpha));
    }
    let top = middle - layout.size.y * 0.5;
    ui.painter().text(vec2(left + mark, top), &layout, color);
    ui.ctx.request_repaint();
}

/// Where the animated cover of a song is asked for. By its album when that is
/// known, so the next song of the same album goes on without starting again.
pub(super) fn motion_key(track: &am_core::Track) -> Option<String> {
    // A picture chosen by the user is not covered by Apple's animation.
    let chosen = |art: &am_core::Artwork| art.url_template.starts_with("file:");
    if track.artwork.as_ref().is_some_and(chosen) {
        return None;
    }
    let catalog = |id: &str| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit());
    let album = track.album_id.as_ref().map(|id| id.0.as_str());
    if let Some(album) = album.filter(|id| catalog(id)) {
        return Some(format!("albums/{album}"));
    }
    catalog(&track.id.0).then(|| format!("songs/{}", track.id.0))
}

fn favourite_action(app: &App) -> (Option<&am_core::Track>, bool, &'static str) {
    let track = app.now.as_ref().filter(|_| !app.on_radio());
    let favourite = track.is_some_and(|track| app.favourite_ids.contains(&track.id.0));
    let label = if favourite {
        tr("Remove from Favourites")
    } else {
        tr("Add to Favourites")
    };
    (track, favourite, label)
}

fn mode_button(ui: &mut Ui, key: &str, name: &str, mode: Mode) -> bool {
    let area = ui.allocate(vec2(CONTROL, CONTROL));
    let id = ui.make_id(key);
    let response = ui.interact(id, area, Sense::Click);
    controls::accessible(ui, &response, name, true);
    if response.hovered {
        tooltip(ui.ctx, response.id, area, name);
    }
    mode.draw(ui, id, area.shrink(2.0), 31.0);
    ui.focus_ring(response.id, area, Corner::Capsule);
    response.clicked
}

/// A bare icon that lights up under the pointer. Returns whether it was clicked.
fn icon_button(ui: &mut Ui, icon: &icons::Icon, name: &str, enabled: bool) -> bool {
    let (area, color, clicked) = bare_button(ui, name, enabled);
    icon.draw(ui, area.center(), color);
    clicked
}

fn queue_toggle(ui: &mut Ui, sidebar: &mut super::queue::Sidebar, page: bool) -> bool {
    let open = sidebar.visible() || page;
    let response = disclosure(ui, tr("Queue"), Icon::Layers, open);
    sidebar.button_clicked(ui.ctx, &response)
}

fn disclosure(ui: &mut Ui, name: &str, icon: Icon, open: bool) -> Response {
    use rust_glass::widgets::press::PressEffect;
    let area = ui.allocate(vec2(CONTROL, CONTROL));
    let id = ui.make_id(("player-button", name));
    let response = ui.interact(id, area, Sense::Click);
    ui.focusable(id);
    if ui.ctx.shows_focus(id) {
        ui.ctx.input.take_key(rust_glass::input::Key::Space);
    }
    if let Some(node) = ui.access(id, rust_glass::accessibility::Role::Button, area) {
        node.label(name).expanded(open);
    }
    if response.hovered {
        ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
        controls::hint(ui, &response, name);
    }
    let press = PressEffect::update(ui.ctx, &response, 1.0);
    let (bounds, scale) = if ui.ctx.theme.reduce_motion {
        (area, 1.0)
    } else {
        (press.rect, press.scale)
    };
    let (fill, ink) = if open {
        if ui.surface.darkness() >= 0.5 {
            (Color::WHITE, Color::BLACK)
        } else {
            (Color::BLACK, Color::WHITE)
        }
    } else {
        (
            ui.surface.text_color().alpha(0.1 * press.hover),
            crate::song_tone::text(ui.surface.text_color()),
        )
    };
    ui.painter().fill(bounds.shrink(2.0), 8.0, fill);
    ui.painter().icon(bounds.center(), 17.0 * scale, icon, ink);
    ui.focus_ring(id, area, Corner::Capsule);
    response
}

/// The clickable area of a button, the color of its icon and whether it was
/// clicked.
pub(super) fn bare_button(ui: &mut Ui, name: &str, enabled: bool) -> (Rect, Color, bool) {
    let area = ui.allocate(vec2(CONTROL, CONTROL));
    let id = ui.make_id(("player-button", name));
    let response = ui.interact(id, area, Sense::Click);
    controls::accessible(ui, &response, name, enabled);
    if enabled && response.hovered {
        let fill = ui.surface.fill_color();
        ui.painter().fill(area, Corner::Capsule, fill);
    }
    let color = if enabled {
        crate::song_tone::text(ui.surface.text_color())
    } else {
        ui.surface.tertiary_color()
    };
    ui.focus_ring(response.id, area, Corner::Capsule);
    (area, color, enabled && response.clicked)
}

/// The glass of the bar, tinted with the color of the song. As `clear` grows
/// it gives way to a faint dark glass that keeps the light of the page.
pub(super) fn bar_material(dark: bool, clear: f32) -> Material {
    let mut material = theme::regular(dark);
    // An opaque bar stays so: there is no blur to see through it with.
    let clear = if theme::solid() { 0.0 } else { clear };
    material.tint = material
        .tint
        .map(|tint| crate::song_tone::glass(tint, dark).lerp(Color::black(0.1), clear));
    let range = |from: (f32, f32)| (lerp(from.0, 0.03, clear), lerp(from.1, 0.85, clear));
    material.light_range = range((0.74, material.light_range.1));
    material.dark_range = range((material.dark_range.0, 0.36));
    material.saturation = lerp(material.saturation, 1.3, clear);
    material
}

/// A hairline that thickens and grows a knob under the pointer. Returns whether
/// it is being held and, while it is, the fraction under the pointer.
fn thin_bar(
    ui: &mut Ui,
    key: &str,
    area: Rect,
    fraction: f32,
    name: &str,
    rest: f32,
) -> (bool, Option<f32>) {
    let id = ui.make_id(key);
    let response = ui.interact(id, area, Sense::Drag);
    ui.ctx.access_label(response.id, name);
    let value = response
        .pointer
        .filter(|_| response.held)
        .map(|pointer| ((pointer.x - area.min.x) / area.width().max(1.0)).clamp(0.0, 1.0));
    let active = response.hovered || response.held;
    let grow = ui.ctx.animate_bool(response.id, active, Tuning::SNAP);
    let height = lerp(rest, 5.0, grow);
    let track = rect(
        area.min.x,
        area.center().y - height * 0.5,
        area.width(),
        height,
    );
    let filled = area.width() * value.unwrap_or(fraction).clamp(0.0, 1.0);
    let base = ui.surface.strong_fill_color();
    let ink = if active {
        crate::song_tone::text(ui.surface.text_color())
    } else {
        ui.surface.secondary_color()
    };
    ui.painter().fill(track, Corner::Capsule, base);
    if filled > 0.5 {
        ui.painter().fill(
            rect(track.min.x, track.min.y, filled, height),
            Corner::Capsule,
            ink,
        );
    }
    if grow > 0.05 {
        let knob = Rect::from_center_size(
            vec2(area.min.x + filled, area.center().y),
            vec2(10.0, 10.0) * grow,
        );
        ui.painter().fill(knob, Corner::Capsule, ink);
    }
    (response.held, value)
}

#[cfg(test)]
mod motion_tests {
    use super::motion_key;
    use am_core::{Id, Track};

    fn track(id: &str) -> Track {
        Track {
            id: am_core::Id::new(id),
            title: id.into(),
            artist: "a".into(),
            album: "b".into(),
            album_id: None,
            artist_id: None,
            artwork: None,
            duration_ms: Some(1),
            disc_number: None,
            track_number: None,
            qualities: Vec::new(),
            has_lyrics: false,
            is_favourite: false,
            info: Default::default(),
        }
    }

    #[test]
    fn a_song_moves_with_its_album_when_that_is_known() {
        let mut track = track("42");
        track.album_id = Some(Id("7".into()));
        assert_eq!(motion_key(&track).as_deref(), Some("albums/7"));
        track.album_id = Some(Id("l.abc".into()));
        assert_eq!(motion_key(&track).as_deref(), Some("songs/42"));
        track.id = Id("local:3".into());
        assert_eq!(motion_key(&track), None);
    }
}
