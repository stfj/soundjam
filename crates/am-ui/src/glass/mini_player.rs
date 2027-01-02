//! Apple Music–style floating Mini Player window: blurred album-art glow backdrop,
//! Card and ultra-compact Strip layouts, remembered position/size, smooth fluid
//! crossfading synced ↔ single-line lyrics, animated Queue / Playback / Settings
//! drawers, Volume + Shuffle + Repeat + Sleep Timer, layered window opacity,
//! click-through lock mode, and native Win32 global hotkeys (`Ctrl+Shift+M` /
//! `Ctrl+Shift+L`) without classic frame flashes.

use std::time::{Duration, Instant};

use am_applemusic::lyrics::{active_line, LyricLine};
use am_config::{MiniLayout, MiniLyricsStyle, MiniPlayerConfig};
use rust_glass::paint::Feather;
use rust_glass::prelude::*;
use rust_glass::widgets::segmented::Segmented;
use rust_glass::widgets::slider::Slider;
use rust_glass::widgets::toggle::Toggle;
use rust_glass::Painter;

use super::{icons, marquee, player, GlassApp};
use crate::chrome;
use crate::lang::tr;
use crate::preferences::Page;
use crate::theme::colors;
use crate::{widgets, App, Message, Repeat, Screen};

/// Where this mini player is offered. macOS keeps its own one (see `mini`),
/// and the phones have none.
pub(super) const OFFERED: bool = cfg!(any(windows, target_os = "linux"));

const BASE_SIZE: Vec2 = vec2(332.0, 446.0);
const BASE_MIN: Vec2 = vec2(304.0, 408.0);
const STRIP_SIZE: Vec2 = vec2(368.0, 76.0);
const STRIP_MIN: Vec2 = vec2(292.0, 68.0);

const LYRICS_SINGLE_HEIGHT: f32 = 46.0;
const LYRICS_FULL_HEIGHT: f32 = 176.0;
const LYRICS_FULL_MIN_EXTRA: f32 = 128.0;
const QUEUE_HEIGHT: f32 = 220.0;
const QUEUE_MIN_EXTRA: f32 = 148.0;
const PLAYBACK_HEIGHT: f32 = 148.0;
const PLAYBACK_MIN_EXTRA: f32 = 128.0;
const SETTINGS_HEIGHT: f32 = 368.0;
const SETTINGS_MIN_EXTRA: f32 = 300.0;

const HEADER_HEIGHT: f32 = 40.0;
const FOOTER_HEIGHT: f32 = 34.0;
const FOOTER_BOTTOM_PAD: f32 = 12.0;
const PAD: f32 = 18.0;
const MAX_CONTENT_WIDTH: f32 = 440.0;
const CONTROL: f32 = 34.0;
const PLAY_SIZE: f32 = 44.0;
const QUEUE_ROW: f32 = 50.0;

const PANEL_ANIM: Tuning = Tuning::new(0.24, 0.90);
const LYRICS_TRANSITION_ANIM: Tuning = Tuning::new(0.26, 0.92);
const LYRIC_SCROLL_ANIM: Tuning = Tuning::new(0.32, 0.92);
const GEOMETRY_DEBOUNCE: Duration = Duration::from_millis(400);

type PendingGeom = (Option<(i32, i32)>, Option<(f32, f32)>, Instant);

#[derive(Debug)]
pub(super) struct MiniPlayer {
    pub(super) open: bool,
    /// Persisted preferences from `config.ui.mini_player`.
    pub(super) config: MiniPlayerConfig,
    /// Live drawer state for the current Mini Player session (kept separate from
    /// `config.show_lyrics` / `config.show_queue` so peeking never mutates Settings).
    pub(super) show_lyrics: bool,
    pub(super) show_queue: bool,
    pub(super) show_playback: bool,
    pub(super) show_settings: bool,
    /// Click-through lock mode (`WS_EX_TRANSPARENT`); unlocked with `Ctrl+Shift+L`.
    pub(super) click_through: bool,
    /// Last volume before muting via the quick-playback speaker button.
    unmuted_volume: f32,
    applied_size: Option<Vec2>,
    applied_mode: Option<(bool, bool)>,
    applied_opacity: Option<u8>,
    applied_click_through: bool,
    last_app_config: Option<MiniPlayerConfig>,
    last_lyric_idx: Option<usize>,
    lyric_scroll_y: f32,
    /// Remembered card size extra offset above `target_size` when user resizes manually.
    pending_geom: Option<PendingGeom>,
    last_pos: Option<(i32, i32)>,
    last_card_size: Option<(f32, f32)>,
    /// Delay OS window shrinking until smooth interior spring finishes, eliminating
    /// Vulkan/wgpu swapchain blink when collapsing lyrics/drawers.
    pending_shrink: Option<(Vec2, Vec2)>,
    active_layout: MiniLayout,
    /// Asked for from a menu of a song; opened by the next frame.
    requested: bool,
    /// The page below: going to another one brings the whole window back.
    behind: Option<Screen>,
}

impl Default for MiniPlayer {
    fn default() -> Self {
        let cfg = MiniPlayerConfig::default();
        Self {
            open: false,
            config: cfg,
            show_lyrics: cfg.show_lyrics,
            show_queue: cfg.show_queue,
            show_playback: false,
            show_settings: false,
            click_through: false,
            unmuted_volume: 0.8,
            applied_size: None,
            applied_mode: None,
            applied_opacity: None,
            applied_click_through: false,
            last_app_config: None,
            last_lyric_idx: None,
            lyric_scroll_y: 0.0,
            pending_geom: None,
            last_pos: None,
            last_card_size: None,
            pending_shrink: None,
            active_layout: cfg.layout,
            requested: false,
            behind: None,
        }
    }
}

impl MiniPlayer {
    /// Syncs external changes made in Settings → Mini Player without reverting
    /// in-flight edits made inside the Mini Player before the async backend message
    /// updates `app.config().ui.mini_player`.
    pub(super) fn sync_config(&mut self, app_cfg: MiniPlayerConfig) {
        if self.last_app_config == Some(app_cfg) {
            return;
        }
        let prev = self.last_app_config;
        self.last_app_config = Some(app_cfg);
        // Ignore the echo of our own just-sent `SetMiniPlayer` message.
        if app_cfg == self.config {
            return;
        }
        if let Some(prev) = prev {
            if self.open {
                if app_cfg.show_lyrics != prev.show_lyrics {
                    self.show_lyrics = app_cfg.show_lyrics;
                }
                if app_cfg.show_queue != prev.show_queue {
                    self.show_queue = app_cfg.show_queue;
                }
            }
        }
        self.config = app_cfg;
    }

    pub(super) fn menu_item(&mut self, ui: &mut Ui, menu: Id) {
        let item = MenuItem::new(tr("Switch to Mini Player")).icon(Icon::Window);
        if ui.add(item).clicked() {
            self.requested = true;
            ui.ctx.set_popup(menu, false);
        }
    }

    pub(super) fn to_config(&self) -> MiniPlayerConfig {
        self.config
    }

    pub(super) fn target_size(&self, max_height: Option<f32>) -> (Vec2, Vec2) {
        let (mut size, mut min) = target_size(
            self.config.layout,
            self.show_lyrics,
            self.config.lyrics_style,
            self.show_queue,
            self.show_playback,
            self.show_settings,
            self.config.saved_width,
            self.config.saved_height,
        );
        if let Some(max_h) = max_height {
            let cap = max_h.max(BASE_MIN.y);
            size.y = size.y.min(cap);
            min.y = min.y.min(cap);
        }
        (size, min)
    }

    pub(super) fn enter(
        &mut self,
        ctx: &mut Context,
        cfg: MiniPlayerConfig,
        window: Option<chrome::WindowHandle>,
    ) {
        if self.open {
            return;
        }
        self.open = true;
        self.behind = None;
        self.config = cfg;
        self.last_app_config = Some(cfg);
        self.show_lyrics = cfg.show_lyrics;
        self.show_queue = cfg.show_queue;
        self.show_playback = false;
        self.show_settings = false;
        self.click_through = false;
        self.applied_size = None;
        self.applied_mode = None;
        self.applied_opacity = None;
        self.applied_click_through = false;
        self.pending_shrink = None;
        self.pending_geom = None;
        self.active_layout = cfg.layout;

        let max_h = window
            .and_then(|h| h.work_area_height_pts())
            .map(|h| (h - 16.0).max(BASE_MIN.y));
        let (size, min) = self.target_size(max_h);
        ctx.enter_mini_window(size, min);
        #[cfg(not(windows))]
        ctx.set_always_on_top(cfg.always_on_top);
        self.applied_size = Some(size);
        self.applied_mode = Some((cfg.always_on_top, cfg.stay_on_desktop));
        self.applied_opacity = Some((cfg.window_opacity.clamp(0.60, 1.0) * 255.0).round() as u8);
        self.last_pos = cfg.saved_x.zip(cfg.saved_y);
        self.last_card_size = cfg.saved_width.zip(cfg.saved_height);

        if let Some(handle) = window {
            handle.set_mini_mode(true, cfg.always_on_top, cfg.stay_on_desktop);
            handle.set_mini_opacity(cfg.window_opacity);
            handle.set_click_through(false);
            if let (Some(x), Some(y)) = (cfg.saved_x, cfg.saved_y) {
                handle.set_outer_position_clamped(x, y, size.x, size.y);
            }
        }
        apply_header_insets(cfg.layout);
    }

    pub(super) fn exit(
        &mut self,
        ctx: &mut Context,
        window: Option<chrome::WindowHandle>,
    ) -> Option<MiniPlayerConfig> {
        if !self.open {
            return None;
        }
        let mut updated = None;
        if let Some(handle) = window {
            let pos = handle.outer_position();
            let card_size = if self.config.layout == MiniLayout::Card {
                Some((ctx.screen.width(), ctx.screen.height()))
            } else {
                None
            };
            let mut changed = false;
            if let Some((x, y)) = pos {
                if self.config.saved_x != Some(x) || self.config.saved_y != Some(y) {
                    self.config.saved_x = Some(x);
                    self.config.saved_y = Some(y);
                    changed = true;
                }
            }
            if let Some((w, h)) = card_size {
                // Only remember card size when no panel is open or shrinking; otherwise
                // closing a drawer would mistake the expanded window height for a user resize.
                let no_panels = !self.show_lyrics
                    && !self.show_queue
                    && !self.show_playback
                    && !self.show_settings
                    && self.pending_shrink.is_none();
                if no_panels && w >= BASE_MIN.x && h >= BASE_MIN.y {
                    let rw = w.round();
                    let rh = h.round();
                    let (auto, _) = target_size(
                        MiniLayout::Card,
                        false,
                        self.config.lyrics_style,
                        false,
                        false,
                        false,
                        None,
                        None,
                    );
                    let w_diff = (rw - auto.x).abs() > 8.0;
                    let h_diff = (rh - auto.y).abs() > 8.0;
                    if (w_diff || h_diff)
                        && (self.config.saved_width != Some(rw)
                            || self.config.saved_height != Some(rh))
                    {
                        self.config.saved_width = Some(rw);
                        self.config.saved_height = Some(rh);
                        changed = true;
                    }
                }
            }
            if changed {
                updated = Some(self.config);
            }
            handle.set_click_through(false);
            handle.set_mini_opacity(1.0);
            handle.set_mini_mode(false, false, false);
        }

        self.open = false;
        self.click_through = false;
        self.show_settings = false;
        self.show_playback = false;
        self.applied_size = None;
        self.applied_mode = None;
        self.applied_opacity = None;
        self.applied_click_through = false;
        self.pending_shrink = None;
        self.pending_geom = None;
        #[cfg(not(windows))]
        ctx.set_always_on_top(false);
        ctx.exit_mini_window();
        updated
    }

    pub(super) fn toggle(
        &mut self,
        ctx: &mut Context,
        cfg: MiniPlayerConfig,
        window: Option<chrome::WindowHandle>,
    ) -> Option<MiniPlayerConfig> {
        if self.open {
            self.exit(ctx, window)
        } else {
            self.enter(ctx, cfg, window);
            None
        }
    }

    pub(super) fn unlock_click_through(&mut self, window: Option<chrome::WindowHandle>) {
        if !self.click_through {
            return;
        }
        self.click_through = false;
        self.applied_click_through = false;
        if let Some(handle) = window {
            handle.set_click_through(false);
        }
    }

    fn sync_window(
        &mut self,
        ctx: &mut Context,
        window: Option<chrome::WindowHandle>,
        interior_settled: bool,
    ) {
        apply_header_insets(self.config.layout);

        let max_h = window
            .and_then(|h| h.work_area_height_pts())
            .map(|h| (h - 16.0).max(BASE_MIN.y));
        let (size, min) = self.target_size(max_h);
        let mut grew = false;
        // When layout switches (Card ↔ Strip), resize immediately.
        // When only drawers/lyrics resize inside Card mode, expand immediately so
        // nothing clips, and wait for the spring animation to settle before shrinking
        // so the Vulkan/wgpu swapchain never blinks mid-transition!
        let layout_changed = self.active_layout != self.config.layout;
        if layout_changed {
            self.active_layout = self.config.layout;
            self.pending_shrink = None;
            ctx.resize_mini_window(size, min);
            self.applied_size = Some(size);
            grew = true;
        } else if self.applied_size != Some(size) {
            let prev = self.applied_size.unwrap_or(size);
            if size.y >= prev.y && size.x >= prev.x {
                self.pending_shrink = None;
                ctx.resize_mini_window(size, min);
                self.applied_size = Some(size);
                grew = size.y > prev.y;
            } else {
                // Grow in whichever axis increased right away; defer shrink.
                let hold = vec2(prev.x.max(size.x), prev.y.max(size.y));
                if hold != prev {
                    ctx.resize_mini_window(hold, min);
                    self.applied_size = Some(hold);
                    grew = hold.y > prev.y;
                }
                self.pending_shrink = Some((size, min));
            }
        }
        if interior_settled {
            if let Some((shrink_size, shrink_min)) = self.pending_shrink.take() {
                ctx.resize_mini_window(shrink_size, shrink_min);
                self.applied_size = Some(shrink_size);
            }
        }
        // Keep the bottom edge (and footer buttons) strictly above the Windows taskbar
        // whenever expanding onto a compact laptop screen.
        if grew {
            if let Some(handle) = window {
                if let Some((x, y)) = handle.outer_position() {
                    handle.set_outer_position_clamped(x, y, size.x, size.y);
                }
            }
        }

        let mode = (self.config.always_on_top, self.config.stay_on_desktop);
        if self.applied_mode != Some(mode) {
            #[cfg(not(windows))]
            ctx.set_always_on_top(self.config.always_on_top);
            if let Some(handle) = window {
                handle.set_mini_mode(true, self.config.always_on_top, self.config.stay_on_desktop);
            }
            self.applied_mode = Some(mode);
        } else if let Some(handle) = window {
            handle.enforce_mini_topmost();
        }

        let alpha = (self.config.window_opacity.clamp(0.60, 1.0) * 255.0).round() as u8;
        if self.applied_opacity != Some(alpha) {
            if let Some(handle) = window {
                handle.set_mini_opacity(self.config.window_opacity);
            }
            self.applied_opacity = Some(alpha);
        }

        if self.applied_click_through != self.click_through {
            if let Some(handle) = window {
                handle.set_click_through(self.click_through);
            }
            self.applied_click_through = self.click_through;
        }

        // Track window dragging/resizing with a short debounce so `config.toml`
        // remembers where you parked Mini Player without hammering disk writes.
        // Never record code-driven panel expansion/shrink heights as user resizes.
        if let Some(handle) = window {
            let pos = handle.outer_position();
            let can_track_size = self.config.layout == MiniLayout::Card
                && interior_settled
                && self.pending_shrink.is_none()
                && !self.show_lyrics
                && !self.show_queue
                && !self.show_playback
                && !self.show_settings;
            let card_size =
                can_track_size.then(|| (ctx.screen.width().round(), ctx.screen.height().round()));
            let pos_changed = pos.is_some() && pos != self.last_pos;
            let size_changed = card_size.is_some()
                && card_size != self.last_card_size
                && card_size.is_none_or(|(w, h)| self.applied_size != Some(vec2(w, h)));
            if pos_changed || size_changed {
                if pos_changed {
                    self.last_pos = pos;
                }
                if size_changed {
                    self.last_card_size = card_size;
                }
                self.pending_geom = Some((pos, card_size.filter(|_| size_changed), Instant::now()));
            }
        }
    }

    fn flush_debounced_geometry(&mut self) -> bool {
        let Some((pos, card_size, since)) = self.pending_geom else {
            return false;
        };
        if since.elapsed() < GEOMETRY_DEBOUNCE {
            return false;
        }
        self.pending_geom = None;
        let mut changed = false;
        if let Some((x, y)) = pos {
            if self.config.saved_x != Some(x) || self.config.saved_y != Some(y) {
                self.config.saved_x = Some(x);
                self.config.saved_y = Some(y);
                changed = true;
            }
        }
        let no_panels = !self.show_lyrics
            && !self.show_queue
            && !self.show_playback
            && !self.show_settings
            && self.pending_shrink.is_none();
        if no_panels {
            if let Some((w, h)) = card_size {
                if w >= BASE_MIN.x && h >= BASE_MIN.y {
                    let (auto, _) = target_size(
                        MiniLayout::Card,
                        false,
                        self.config.lyrics_style,
                        false,
                        false,
                        false,
                        None,
                        None,
                    );
                    if ((w - auto.x).abs() > 8.0 || (h - auto.y).abs() > 8.0)
                        && (self.config.saved_width != Some(w)
                            || self.config.saved_height != Some(h))
                    {
                        self.config.saved_width = Some(w);
                        self.config.saved_height = Some(h);
                        changed = true;
                    }
                }
            }
        }
        changed
    }
}

fn apply_header_insets(layout: MiniLayout) {
    match layout {
        // Pin + Lock on left, Strip toggle + Restore + Close on right.
        MiniLayout::Card => chrome::set_title_bar_insets(74.0, 102.0),
        // Pin on left, Expand + Close on right.
        MiniLayout::Strip => chrome::set_title_bar_insets(38.0, 68.0),
    }
}

#[allow(clippy::too_many_arguments)]
fn target_size(
    layout: MiniLayout,
    show_lyrics: bool,
    lyrics_style: MiniLyricsStyle,
    show_queue: bool,
    show_playback: bool,
    show_settings: bool,
    saved_width: Option<f32>,
    saved_height: Option<f32>,
) -> (Vec2, Vec2) {
    if layout == MiniLayout::Strip {
        return (STRIP_SIZE, STRIP_MIN);
    }
    let mut size = BASE_SIZE;
    let mut min = BASE_MIN;
    if show_lyrics {
        match lyrics_style {
            MiniLyricsStyle::Full => {
                size.y += LYRICS_FULL_HEIGHT;
                min.y += LYRICS_FULL_MIN_EXTRA;
            }
            MiniLyricsStyle::Single => {
                size.y += LYRICS_SINGLE_HEIGHT;
                min.y += LYRICS_SINGLE_HEIGHT;
            }
        }
    }
    if show_settings {
        size.y += SETTINGS_HEIGHT;
        min.y += SETTINGS_MIN_EXTRA;
    } else if show_playback {
        size.y += PLAYBACK_HEIGHT;
        min.y += PLAYBACK_MIN_EXTRA;
    } else if show_queue {
        size.y += QUEUE_HEIGHT;
        min.y += QUEUE_MIN_EXTRA;
    }
    if let Some(w) = saved_width {
        size.x = size.x.max(w.clamp(BASE_MIN.x, 560.0));
    }
    if let Some(h) = saved_height {
        let max_extra = if show_lyrics || show_queue || show_playback || show_settings {
            h.clamp(min.y, 920.0)
        } else {
            // In bare Card mode, ignore bloated heights captured from open drawers
            // (e.g. `BASE_SIZE + QUEUE_HEIGHT = 666 pt`).
            let ceiling = BASE_SIZE.y + 120.0;
            h.clamp(min.y, ceiling)
        };
        size.y = size.y.max(max_extra);
    }
    (size, min)
}

fn current_lyric_line(lines: &[LyricLine], position_ms: u64) -> Option<&str> {
    let idx = active_line(lines, position_ms as f64 / 1000.0)?;
    let line = lines.get(idx)?.text.replace('\n', " ");
    let trimmed = line.trim();
    (!trimmed.is_empty()).then(|| lines[idx].text.as_str())
}

fn line_slot_height(style: MiniLyricsStyle) -> f32 {
    match style {
        MiniLyricsStyle::Full => LYRICS_FULL_HEIGHT,
        MiniLyricsStyle::Single => LYRICS_SINGLE_HEIGHT,
    }
}

/// Computes the interpolated lyric card height and crossfade blend (`0.0` = Single, `1.0` = Full).
fn lyrics_transition_settled(
    current_h: f32,
    target_h: f32,
    style_mix: f32,
    target_mix: f32,
) -> bool {
    (current_h - target_h).abs() < 1.5 && (style_mix - target_mix).abs() < 0.02
}

impl GlassApp {
    /// Player bar button that enters the floating Mini Player.
    pub(super) fn mini_player_button(&mut self, ui: &mut Ui, app: &App) {
        let label = tr("Mini Player");
        let (area, color, clicked) = player::bare_button(ui, label, true);
        draw_pip_icon(&mut ui.painter(), area.center(), color);
        if ui.ctx.input.pointer.is_some_and(|p| area.contains(p)) {
            ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
        }
        if clicked {
            let cfg = app.config().ui.mini_player;
            if let Some(saved) = self.mini_player.toggle(ui.ctx, cfg, self.window) {
                self.send(Message::SetMiniPlayer(saved));
            }
        }
    }

    /// Processes system-wide `Ctrl+Shift+M` / `Ctrl+Shift+L` events received via Win32 `WM_HOTKEY`.
    pub(super) fn poll_global_hotkeys(&mut self, ctx: &mut Context, app: &App) {
        if chrome::take_hotkey_unlock_click() {
            self.mini_player.unlock_click_through(self.window);
            ctx.request_repaint();
        }
        if chrome::take_hotkey_toggle_mini() {
            let cfg = app.config().ui.mini_player;
            if let Some(saved) = self.mini_player.toggle(ctx, cfg, self.window) {
                self.send(Message::SetMiniPlayer(saved));
            }
            ctx.request_repaint();
        }
    }

    /// Draws the Mini Player when active. Returns `true` when it consumed the frame.
    pub(super) fn draw_mini_player(&mut self, ctx: &mut Context, app: &App) -> bool {
        if std::mem::take(&mut self.mini_player.requested) && !self.mini_player.open {
            let cfg = app.config().ui.mini_player;
            self.mini_player.enter(ctx, cfg, self.window);
        }
        if !self.mini_player.open {
            return false;
        }
        // A page asked for from here, a video or settings would open unseen.
        let behind = self.mini_player.behind.get_or_insert(app.screen.clone());
        if *behind != app.screen || app.video.open.is_some() {
            if let Some(saved) = self.mini_player.exit(ctx, self.window) {
                self.send(Message::SetMiniPlayer(saved));
            }
            ctx.request_repaint();
            return false;
        }
        // Keep preferences in sync with live edits made in Settings → Mini Player.
        let cfg = app.config().ui.mini_player;
        self.mini_player.sync_config(cfg);

        // Escape closes Settings / Playback / Queue drawers first without closing Mini Player.
        if ctx.input.take_key(rust_glass::input::Key::Escape) {
            if self.mini_player.show_settings {
                self.mini_player.show_settings = false;
            } else if self.mini_player.show_playback {
                self.mini_player.show_playback = false;
            } else if self.mini_player.show_queue {
                self.mini_player.show_queue = false;
            }
        }

        let prev_cfg = self.mini_player.to_config();

        // Pre-compute lyrics spring interpolation so OS shrink waits until settled.
        let target_lyrics_h = if self.mini_player.show_lyrics {
            line_slot_height(self.mini_player.config.lyrics_style)
        } else {
            0.0
        };
        let target_style_mix =
            f32::from(self.mini_player.config.lyrics_style == MiniLyricsStyle::Full);
        let lyrics_h = ctx.animate(
            Id::new("mini-lyrics-height"),
            target_lyrics_h,
            LYRICS_TRANSITION_ANIM,
        );
        let style_mix = ctx.animate(
            Id::new("mini-lyrics-style-mix"),
            target_style_mix,
            LYRICS_TRANSITION_ANIM,
        );
        let queue_anim = ctx.animate_bool(
            Id::new("mini-queue-open"),
            self.mini_player.show_queue
                && !self.mini_player.show_settings
                && !self.mini_player.show_playback,
            PANEL_ANIM,
        );
        let playback_anim = ctx.animate_bool(
            Id::new("mini-playback-open"),
            self.mini_player.show_playback && !self.mini_player.show_settings,
            PANEL_ANIM,
        );
        let settings_anim = ctx.animate_bool(
            Id::new("mini-settings-open"),
            self.mini_player.show_settings,
            PANEL_ANIM,
        );
        let drawers_settled = (queue_anim
            - f32::from(
                self.mini_player.show_queue
                    && !self.mini_player.show_settings
                    && !self.mini_player.show_playback,
            ))
        .abs()
            < 0.02
            && (playback_anim
                - f32::from(self.mini_player.show_playback && !self.mini_player.show_settings))
            .abs()
                < 0.02
            && (settings_anim - f32::from(self.mini_player.show_settings)).abs() < 0.02;
        let interior_settled =
            lyrics_transition_settled(lyrics_h, target_lyrics_h, style_mix, target_style_mix)
                && drawers_settled;

        self.mini_player
            .sync_window(ctx, self.window, interior_settled);
        if self.mini_player.pending_shrink.is_some() {
            ctx.request_repaint();
        }

        let width = ctx.screen.width();
        let height = ctx.screen.height();
        let full = rect(0.0, 0.0, width, height);
        region(ctx, "mini-player-root", full, |ui| {
            self.mini_player_backdrop(ui, app, full);
            if self.mini_player.config.layout == MiniLayout::Strip {
                self.mini_player_strip(ui, app, full);
            } else {
                self.mini_player_card(
                    ui,
                    app,
                    full,
                    lyrics_h,
                    style_mix,
                    queue_anim,
                    playback_anim,
                    settings_anim,
                );
            }
            if self.mini_player.click_through {
                self.mini_lock_banner(ui, app, full);
            }
        });

        let geom_changed = self.mini_player.flush_debounced_geometry();
        let new_cfg = self.mini_player.to_config();
        if (new_cfg != prev_cfg || geom_changed) && self.mini_player.open {
            self.send(Message::SetMiniPlayer(new_cfg));
        }
        true
    }

    fn mini_lock_banner(&self, ui: &mut Ui, app: &App, area: Rect) {
        let label = "Ctrl+Shift+L";
        let style = TextStyle::new(10.0).weight(Weight::Semibold);
        let layout = ui.layout_text(label, &style);
        let pill_w = layout.size.x + 22.0;
        let pill = rect(area.max.x - pill_w - 8.0, area.max.y - 24.0, pill_w, 18.0);
        ui.painter().fill(
            pill,
            Corner::Capsule,
            if app.dark {
                Color::black(0.68)
            } else {
                Color::white(0.84)
            },
        );
        let ink = colors::label(app.dark);
        draw_lock_icon(
            &mut ui.painter(),
            vec2(pill.min.x + 9.0, pill.center().y),
            9.0,
            ink,
        );
        ui.painter().text(
            vec2(pill.min.x + 16.0, pill.center().y - layout.size.y * 0.5),
            &layout,
            ink,
        );
    }

    fn mini_player_backdrop(&self, ui: &mut Ui, app: &App, area: Rect) {
        let base = if app.dark {
            Color::hex(0x141416)
        } else {
            Color::hex(0xF5F5F7)
        };
        ui.painter().fill(area, Corner::Radius(0.0), base);
        if !self.mini_player.config.artwork_backdrop {
            return;
        }
        let strength = self.mini_player.config.backdrop_opacity.clamp(0.25, 1.0);
        let dark = if app.dark { 1.0 } else { 0.0 };
        let mut drew_art = false;
        for (backdrop, share, light) in self.leading_backdrops() {
            drew_art = true;
            let opacity = strength * (light.light + (light.dark - light.light) * dark);
            let alpha = (opacity * share * 0.92).clamp(0.0, 0.92);
            ui.painter().image(
                area,
                Corner::Radius(0.0),
                backdrop,
                rect(0.0, 0.0, 1.0, 1.0),
                Color::white(alpha),
            );
        }
        let scrim = if app.dark {
            Color::black(if drew_art { 0.44 } else { 0.12 })
        } else {
            Color::white(if drew_art { 0.56 } else { 0.1 })
        };
        ui.painter().fill(area, Corner::Radius(0.0), scrim);
    }

    /// Ultra-compact horizontal Strip layout (`368 × 76 pt`).
    fn mini_player_strip(&mut self, ui: &mut Ui, app: &App, area: Rect) {
        let ink = colors::label(app.dark);
        let drag = ui.interact(ui.make_id("mini-strip-drag"), area, Sense::Drag);
        if drag.pressed {
            ui.ctx.drag_window();
        }

        let cy = area.center().y;
        let art = rect(area.min.x + 12.0, cy - 24.0, 48.0, 48.0);
        let artwork = app.now.as_ref().and_then(|track| track.artwork.as_ref());
        let still = self.large_artwork(artwork);
        let moving = app
            .now
            .as_ref()
            .and_then(player::motion_key)
            .and_then(|key| self.motion_cover(ui.ctx, &key, 48.0));
        widgets::cover(ui, art, moving.or(still), 9.0, app.dark);
        self.player_friend(ui, app, art);
        let art_resp = ui.interact(ui.make_id("mini-strip-art"), art, Sense::Click);
        if art_resp.double_clicked {
            self.mini_player.config.layout = MiniLayout::Card;
        } else if art_resp.held && art_resp.delta != Vec2::ZERO {
            ui.ctx.drag_window();
        }

        let close_rect = rect(area.max.x - 30.0, cy - 12.0, 24.0, 24.0);
        let expand_rect = rect(close_rect.min.x - 26.0, cy - 12.0, 24.0, 24.0);
        let next_rect = rect(expand_rect.min.x - 30.0, cy - 14.0, 28.0, 28.0);
        let play_rect = rect(next_rect.min.x - 34.0, cy - 16.0, 32.0, 32.0);
        let prev_rect = rect(play_rect.min.x - 30.0, cy - 14.0, 28.0, 28.0);

        let text_x = art.max.x + 10.0;
        let text_w = (prev_rect.min.x - text_x - 10.0).max(36.0);
        let text_feather = Feather {
            left: 0.0,
            top: 0.0,
            right: 12.0,
            bottom: 0.0,
        };
        let base_mask = ui.mask;
        let title_rect = rect(text_x, cy - 17.0, text_w, 18.0);
        ui.mask = ui.painter().add_mask(
            title_rect.expand(1.0),
            Corner::Radius(0.0),
            false,
            text_feather,
        );
        self.title_line(ui, app, title_rect, 13.0, false);
        ui.mask = base_mask;
        let credits_rect = rect(text_x, cy + 1.0, text_w, 16.0);
        ui.mask = ui.painter().add_mask(
            credits_rect.expand(1.0),
            Corner::Radius(0.0),
            false,
            text_feather,
        );
        self.credits_line(ui, app, "mini-strip-credits", credits_rect, 11.5, false);
        ui.mask = base_mask;

        let enabled = app.now.is_some();
        if mini_transport_btn(
            ui,
            "mini-strip-prev",
            prev_rect,
            tr("Previous"),
            enabled,
            false,
            app.dark,
            |ui, c, color| icons::PREVIOUS.draw(ui, c, color),
        ) {
            self.send(Message::Previous);
        }
        let playing = app.transport == am_audio::Transport::Playing;
        let (play_icon, play_label) = if playing {
            (&icons::PAUSE, tr("Pause"))
        } else {
            (&icons::PLAY, tr("Play"))
        };
        if mini_transport_btn(
            ui,
            "mini-strip-play",
            play_rect,
            play_label,
            enabled,
            true,
            app.dark,
            |ui, c, color| play_icon.draw(ui, c, color),
        ) {
            self.send(Message::TogglePlay);
        }
        if mini_transport_btn(
            ui,
            "mini-strip-next",
            next_rect,
            tr("Next"),
            enabled,
            false,
            app.dark,
            |ui, c, color| icons::NEXT.draw(ui, c, color),
        ) {
            self.send(Message::Next);
        }

        if mini_icon_action(
            ui,
            "mini-strip-expand",
            expand_rect,
            tr("Card"),
            app.dark,
            |ui, c, color| draw_expand_icon(&mut ui.painter(), c, color),
        ) {
            self.mini_player.config.layout = MiniLayout::Card;
        }
        if mini_icon_action(
            ui,
            "mini-strip-close",
            close_rect,
            tr("Exit Mini Player"),
            app.dark,
            |ui, c, color| ui.painter().icon(c, 12.5, Icon::Close, color),
        ) {
            if let Some(saved) = self.mini_player.exit(ui.ctx, self.window) {
                self.send(Message::SetMiniPlayer(saved));
            }
        }

        // Hairline playback progress along the bottom edge of the compact strip.
        let duration = app.duration_ms().unwrap_or(1).max(1) as f32;
        let progress = (app.position_ms() as f32 / duration).clamp(0.0, 1.0);
        let track = rect(area.min.x, area.max.y - 2.5, area.width(), 2.5);
        ui.painter()
            .fill(track, Corner::Radius(0.0), ink.alpha(0.10));
        let fill_bar = rect(area.min.x, area.max.y - 2.5, area.width() * progress, 2.5);
        ui.painter()
            .fill(fill_bar, Corner::Radius(0.0), ink.alpha(0.55));
    }

    #[allow(clippy::too_many_arguments)]
    fn mini_player_card(
        &mut self,
        ui: &mut Ui,
        app: &App,
        area: Rect,
        lyrics_h: f32,
        style_mix: f32,
        queue_anim: f32,
        playback_anim: f32,
        settings_anim: f32,
    ) {
        let mut exit_requested = false;
        let mut open_lyrics = false;
        let mut open_full_settings = false;

        let header = rect(area.min.x, area.min.y, area.width(), HEADER_HEIGHT);
        self.mini_header(ui, app, header, &mut exit_requested);

        let inner_w = (area.width() - PAD * 2.0).max(120.0);
        let content_w = inner_w.min(MAX_CONTENT_WIDTH);
        let content_x = area.center().x - content_w * 0.5;
        let footer_y = (area.max.y - FOOTER_HEIGHT - FOOTER_BOTTOM_PAD).max(header.max.y + 40.0);
        let footer = rect(content_x, footer_y, content_w, FOOTER_HEIGHT);

        let raw_drawer_h = (QUEUE_HEIGHT - 6.0) * queue_anim
            + (PLAYBACK_HEIGHT - 6.0) * playback_anim
            + (SETTINGS_HEIGHT - 6.0) * settings_anim;
        let vertical_span = (footer.min.y - header.max.y - 10.0).max(180.0);

        let controls_block_h = 46.0 + 26.0 + PLAY_SIZE + 22.0;
        let reserved_panels = (lyrics_h + raw_drawer_h).min((vertical_span - 200.0).max(0.0));
        let art_room = (vertical_span - reserved_panels - controls_block_h - 14.0).max(72.0);
        let side = content_w.min(art_room).min(280.0);

        let art = rect(area.center().x - side * 0.5, header.max.y + 4.0, side, side);
        let artwork = app.now.as_ref().and_then(|track| track.artwork.as_ref());
        let still = self.large_artwork(artwork);
        let moving = app
            .now
            .as_ref()
            .and_then(player::motion_key)
            .and_then(|key| self.motion_cover(ui.ctx, &key, side));
        ui.painter().shadow(
            art.translate(vec2(0.0, side * 0.045)),
            Corner::Radius(14.0),
            side * 0.07,
            Color::black(0.36),
        );
        widgets::cover(ui, art, moving.or(still), 14.0, app.dark);
        self.player_friend(ui, app, art);
        let art_resp = ui.interact(ui.make_id("mini-art"), art, Sense::Drag);
        if art_resp.double_clicked {
            self.mini_player.config.layout = MiniLayout::Strip;
        } else if art_resp.held && art_resp.delta != Vec2::ZERO {
            ui.ctx.drag_window();
        }
        if let Some(track) = app.now.clone() {
            if art_resp.secondary_clicked || ui.ctx.popup_open(art_resp.id.with("ctx")) {
                self.track_menu(ui, &art_resp, &track, app);
            }
        }

        let base_mask = ui.mask;
        let title_rect = rect(content_x, art.max.y + 12.0, content_w, 22.0);
        ui.mask = ui.painter().add_mask(
            title_rect.expand(2.0),
            Corner::Radius(0.0),
            false,
            Feather::default(),
        );
        self.title_line(ui, app, title_rect, 15.5, true);
        ui.mask = base_mask;
        let credits_rect = rect(content_x, title_rect.max.y + 2.0, content_w, 18.0);
        ui.mask = ui.painter().add_mask(
            credits_rect.expand(2.0),
            Corner::Radius(0.0),
            false,
            Feather::default(),
        );
        self.credits_line(ui, app, "mini-credits", credits_rect, 12.5, true);
        ui.mask = base_mask;

        let timeline_rect = rect(content_x, credits_rect.max.y + 10.0, content_w, 22.0);
        self.timeline(ui, app, timeline_rect);

        let transport_y = timeline_rect.max.y + 10.0;
        self.mini_transport(ui, app, rect(content_x, transport_y, content_w, PLAY_SIZE));

        let mut cursor_y = transport_y + PLAY_SIZE + 10.0;
        let remaining_h = (footer.min.y - cursor_y - 8.0).max(0.0);

        // Smooth fluid Single-Line ↔ Synced Lyrics crossfade inside ONE persistent card.
        if lyrics_h > 4.0 && remaining_h > 20.0 {
            let max_lyrics_h = (remaining_h - raw_drawer_h.min(remaining_h * 0.58)).max(24.0);
            let h = lyrics_h.min(max_lyrics_h);
            let lyrics_alpha = (lyrics_h / LYRICS_SINGLE_HEIGHT).clamp(0.0, 1.0);
            let card = rect(content_x, cursor_y, content_w, h);
            let radius = 14.0 + 4.0 * style_mix.clamp(0.0, 1.0);
            let ink = colors::label(app.dark);
            let fill = ui
                .surface
                .fill_color()
                .fade(if app.dark { 0.44 } else { 0.68 });
            ui.painter().fill(card, Corner::Radius(radius), fill);
            ui.painter().stroke(
                card,
                Corner::Radius(radius),
                1.0,
                ink.alpha(0.11 * lyrics_alpha),
            );

            let prev_mask = ui.mask;
            ui.mask =
                ui.painter()
                    .add_mask(card, Corner::Radius(radius), false, Feather::default());

            let mix = style_mix.clamp(0.0, 1.0);
            let full_alpha = lyrics_alpha * ((mix - 0.18) / 0.82).clamp(0.0, 1.0);
            if full_alpha > 0.02 {
                let offset_y = (1.0 - mix) * 6.0;
                let area_full = rect(
                    card.min.x,
                    card.min.y + offset_y,
                    card.width(),
                    card.height().max(LYRICS_SINGLE_HEIGHT),
                );
                self.mini_lyrics_apple(ui, app, area_full, full_alpha, &mut open_lyrics);
            }

            // Fade Single-Line out smoothly from the card's vertical center so it
            // merges seamlessly into the active centered Synced Lyric line (zero ghosting).
            let single_alpha = lyrics_alpha * (1.0 - mix * 2.1).clamp(0.0, 1.0);
            if single_alpha > 0.02 {
                let strip_h = h.min(LYRICS_SINGLE_HEIGHT);
                let strip_y = card.center().y - strip_h * 0.5;
                let area_single = rect(card.min.x, strip_y, card.width(), strip_h);
                self.mini_lyrics_strip(ui, app, area_single, single_alpha, &mut open_lyrics);
            }

            ui.mask = prev_mask;
            cursor_y += h + 8.0 * lyrics_alpha;
        }

        let drawer_room = (footer.min.y - cursor_y - 8.0).max(0.0);
        if settings_anim > 0.01 && drawer_room > 20.0 {
            let h = drawer_room.min(SETTINGS_HEIGHT * settings_anim);
            let slide_y = (1.0 - settings_anim) * 14.0;
            let drawer_area = rect(content_x, cursor_y + slide_y, content_w, h);
            let clip_area = rect(content_x, cursor_y, content_w, h);
            let old_mask = ui.mask;
            ui.mask =
                ui.painter()
                    .add_mask(clip_area, Corner::Radius(18.0), false, Feather::default());
            self.mini_settings_drawer(ui, app, drawer_area, settings_anim, &mut open_full_settings);
            ui.mask = old_mask;
        } else if playback_anim > 0.01 && drawer_room > 20.0 {
            let h = drawer_room.min(PLAYBACK_HEIGHT * playback_anim);
            let slide_y = (1.0 - playback_anim) * 14.0;
            let drawer_area = rect(content_x, cursor_y + slide_y, content_w, h);
            let clip_area = rect(content_x, cursor_y, content_w, h);
            let old_mask = ui.mask;
            ui.mask =
                ui.painter()
                    .add_mask(clip_area, Corner::Radius(18.0), false, Feather::default());
            self.mini_playback_drawer(ui, app, drawer_area, playback_anim);
            ui.mask = old_mask;
        } else if queue_anim > 0.01 && drawer_room > 20.0 {
            let h = drawer_room.min(QUEUE_HEIGHT * queue_anim);
            let slide_y = (1.0 - queue_anim) * 14.0;
            let drawer_area = rect(content_x, cursor_y + slide_y, content_w, h);
            let clip_area = rect(content_x, cursor_y, content_w, h);
            let old_mask = ui.mask;
            ui.mask =
                ui.painter()
                    .add_mask(clip_area, Corner::Radius(18.0), false, Feather::default());
            self.mini_queue_drawer(ui, app, drawer_area, queue_anim);
            ui.mask = old_mask;
        }

        self.mini_footer(ui, app, footer);

        if open_full_settings {
            if let Some(saved) = self.mini_player.exit(ui.ctx, self.window) {
                self.send(Message::SetMiniPlayer(saved));
            }
            self.send(Message::OpenSettings(Page::MiniPlayer, None));
        } else if open_lyrics {
            if let Some(saved) = self.mini_player.exit(ui.ctx, self.window) {
                self.send(Message::SetMiniPlayer(saved));
            }
            self.send(Message::Navigate(Screen::Lyrics));
            if let Some(track) = app.now.as_ref() {
                self.send(Message::LoadLyrics(track.id.0.clone()));
            }
        } else if exit_requested {
            if let Some(saved) = self.mini_player.exit(ui.ctx, self.window) {
                self.send(Message::SetMiniPlayer(saved));
            }
        }
    }

    fn mini_header(&mut self, ui: &mut Ui, app: &App, area: Rect, exit_requested: &mut bool) {
        let ink = colors::label(app.dark);
        let pin_rect = rect(area.min.x + 10.0, area.center().y - 13.0, 26.0, 26.0);
        let lock_rect = rect(pin_rect.max.x + 4.0, area.center().y - 13.0, 26.0, 26.0);
        let close_rect = rect(area.max.x - 36.0, area.center().y - 13.0, 26.0, 26.0);
        let restore_rect = rect(close_rect.min.x - 30.0, area.center().y - 13.0, 26.0, 26.0);
        let strip_rect = rect(
            restore_rect.min.x - 30.0,
            area.center().y - 13.0,
            26.0,
            26.0,
        );

        let drag_area = rect(
            lock_rect.max.x + 6.0,
            area.min.y,
            (strip_rect.min.x - lock_rect.max.x - 12.0).max(0.0),
            area.height(),
        );
        let drag = ui.interact(ui.make_id("mini-header-drag"), drag_area, Sense::Drag);
        if drag.pressed {
            ui.ctx.drag_window();
        }

        if mini_icon_toggle(
            ui,
            "mini-pin-top",
            pin_rect,
            tr("Always on Top"),
            self.mini_player.config.always_on_top,
            app.dark,
            |ui, c, color| draw_pin_icon(&mut ui.painter(), c, color),
        ) {
            self.mini_player.config.always_on_top = !self.mini_player.config.always_on_top;
        }

        // Only Windows can let the clicks through.
        if cfg!(windows)
            && mini_icon_toggle(
                ui,
                "mini-lock",
                lock_rect,
                tr("Click-Through Lock"),
                self.mini_player.click_through,
                app.dark,
                |ui, c, color| draw_lock_icon(&mut ui.painter(), c, 12.5, color),
            )
        {
            self.mini_player.click_through = !self.mini_player.click_through;
        }

        // Show subtle live Sleep Timer badge next to drag pill when active.
        if app.sleeps() {
            let badge_txt = match app.sleeps_in() {
                Some(m) => format!("{m}m"),
                None => tr("End").to_string(),
            };
            let style = TextStyle::new(10.5).weight(Weight::Semibold);
            let layout = ui.layout_text(&badge_txt, &style);
            let pill_w = layout.size.x + 22.0;
            let pill = rect(
                area.center().x - pill_w * 0.5,
                area.center().y - 10.0,
                pill_w,
                20.0,
            );
            let menu = Id::new("mini-header-sleep-menu");
            let resp = ui.interact(ui.make_id("mini-sleep-badge"), pill, Sense::Click);
            ui.painter().fill(
                pill,
                Corner::Capsule,
                ink.alpha(if resp.hovered { 0.16 } else { 0.10 }),
            );
            ui.painter().icon(
                vec2(pill.min.x + 10.0, pill.center().y),
                11.0,
                Icon::Clock,
                ink.alpha(0.85),
            );
            ui.painter().text(
                vec2(pill.min.x + 18.0, pill.center().y - layout.size.y * 0.5),
                &layout,
                ink.alpha(0.92),
            );
            if resp.hovered {
                ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
            }
            if resp.clicked {
                ui.ctx.toggle_popup(menu);
            }
            popup(ui.ctx, menu, pill, 220.0, |ui| {
                self.timer_menu(ui, app, menu);
            });
        } else {
            let pill = rect(area.center().x - 18.0, area.center().y - 2.0, 36.0, 4.0);
            ui.painter().fill(pill, Corner::Capsule, ink.alpha(0.22));
        }

        if mini_icon_action(
            ui,
            "mini-to-strip",
            strip_rect,
            tr("Compact Strip"),
            app.dark,
            |ui, c, color| draw_strip_icon(&mut ui.painter(), c, color),
        ) {
            self.mini_player.config.layout = MiniLayout::Strip;
        }
        if mini_icon_action(
            ui,
            "mini-restore",
            restore_rect,
            tr("Exit Mini Player"),
            app.dark,
            |ui, c, color| draw_expand_icon(&mut ui.painter(), c, color),
        ) {
            *exit_requested = true;
        }
        if mini_icon_action(
            ui,
            "mini-close",
            close_rect,
            tr("Close"),
            app.dark,
            |ui, c, color| {
                ui.painter().icon(c, 13.0, Icon::Close, color);
            },
        ) {
            ui.ctx.close_window();
        }
    }

    fn mini_transport(&mut self, ui: &mut Ui, app: &App, area: Rect) {
        let gap = 14.0;
        let cy = area.center().y;
        let cx = area.center().x;

        let play_area = rect(
            cx - PLAY_SIZE * 0.5,
            cy - PLAY_SIZE * 0.5,
            PLAY_SIZE,
            PLAY_SIZE,
        );
        let prev_area = rect(
            play_area.min.x - gap - CONTROL,
            cy - CONTROL * 0.5,
            CONTROL,
            CONTROL,
        );
        let fav_area = rect(
            prev_area.min.x - gap - CONTROL,
            cy - CONTROL * 0.5,
            CONTROL,
            CONTROL,
        );
        let next_area = rect(play_area.max.x + gap, cy - CONTROL * 0.5, CONTROL, CONTROL);
        let more_area = rect(next_area.max.x + gap, cy - CONTROL * 0.5, CONTROL, CONTROL);

        self.favourite_button(ui, app, fav_area);

        let enabled = app.now.is_some();
        if mini_transport_btn(
            ui,
            "mini-prev",
            prev_area,
            tr("Previous"),
            enabled,
            false,
            app.dark,
            |ui, c, color| icons::PREVIOUS.draw(ui, c, color),
        ) {
            self.send(Message::Previous);
        }

        let playing = app.transport == am_audio::Transport::Playing;
        let (play_icon, play_label) = if playing {
            (&icons::PAUSE, tr("Pause"))
        } else {
            (&icons::PLAY, tr("Play"))
        };
        if mini_transport_btn(
            ui,
            "mini-play",
            play_area,
            play_label,
            enabled,
            true,
            app.dark,
            |ui, c, color| play_icon.draw(ui, c, color),
        ) {
            self.send(Message::TogglePlay);
        }

        if mini_transport_btn(
            ui,
            "mini-next",
            next_area,
            tr("Next"),
            enabled,
            false,
            app.dark,
            |ui, c, color| icons::NEXT.draw(ui, c, color),
        ) {
            self.send(Message::Next);
        }

        let more_id = ui.make_id("mini-more");
        let mut more_resp = ui.interact(more_id, more_area, Sense::Click);
        ui.ctx.focusable(more_id);
        ui.ctx.access_label(more_id, tr("More Options"));
        let ink = colors::label(app.dark);
        if enabled && more_resp.hovered {
            ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
            tooltip(ui.ctx, more_id, more_area, tr("More Options"));
            ui.painter()
                .fill(more_area, Corner::Capsule, ink.alpha(0.14));
        }
        let more_color = if enabled {
            ink.alpha(if more_resp.hovered { 1.0 } else { 0.78 })
        } else {
            ui.surface.tertiary_color()
        };
        ui.painter()
            .icon(more_area.center(), 16.0, Icon::Ellipsis, more_color);
        ui.focus_ring(more_id, more_area, Corner::Capsule);
        if let Some(track) = app.now.clone() {
            more_resp.secondary_clicked |= more_resp.clicked;
            if more_resp.secondary_clicked || ui.ctx.popup_open(more_resp.id.with("ctx")) {
                self.track_menu(ui, &more_resp, &track, app);
            }
        }
    }

    /// Apple Music–style multi-line synced lyrics view (drawn inside the shared card).
    fn mini_lyrics_apple(
        &mut self,
        ui: &mut Ui,
        app: &App,
        area: Rect,
        alpha: f32,
        open_lyrics: &mut bool,
    ) {
        let ink = colors::label(app.dark);
        let lines = app.lyrics();
        if lines.is_empty() {
            let empty_style = TextStyle::new(13.0).weight(Weight::Medium);
            let empty = ui.layout_text(tr("No synced lyrics"), &empty_style);
            ui.painter()
                .text_centered(area, &empty, ink.alpha(0.48 * alpha), 1.0);
            return;
        }

        let pos_s = self.lyrics_position(app);
        let active_idx = active_line(lines, pos_s).unwrap_or(0);
        if self.mini_player.last_lyric_idx != Some(active_idx) {
            self.mini_player.last_lyric_idx = Some(active_idx);
        }

        let line_pitch = 38.0;
        let target_offset = active_idx as f32 * line_pitch;
        let scroll = ui.ctx.animate(
            Id::new("mini-lyrics-scroll"),
            target_offset,
            LYRIC_SCROLL_ANIM,
        );
        self.mini_player.lyric_scroll_y = scroll;

        let inner = area.shrink(12.0);
        let feather = Feather {
            left: 0.0,
            top: 20.0,
            right: 0.0,
            bottom: 22.0,
        };
        let list_mask = ui
            .painter()
            .add_mask(inner, Corner::Radius(10.0), false, feather);
        let prev_mask = ui.mask;
        ui.mask = list_mask;

        let center_y = inner.center().y;
        let start = active_idx.saturating_sub(3);
        let end = (active_idx + 4).min(lines.len());
        let mut seek_to: Option<f64> = None;

        for (idx, line) in lines.iter().enumerate().take(end).skip(start) {
            let y = center_y + (idx as f32 * line_pitch - scroll) - 14.0;
            if y < inner.min.y - line_pitch || y > inner.max.y + line_pitch {
                continue;
            }
            let dist = (idx as f32 - active_idx as f32).abs();
            let active = idx == active_idx;
            let row_rect = rect(inner.min.x, y, inner.width(), 32.0);
            let id = ui.make_id(("mini-lyric-row", idx));
            let resp = ui.interact(id, row_rect, Sense::Click);
            if alpha > 0.35 && resp.hovered {
                ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
                ui.painter().fill(
                    row_rect.expand(2.0),
                    Corner::Radius(8.0),
                    ink.alpha(0.08 * alpha),
                );
            }
            if alpha > 0.35 && resp.clicked {
                seek_to = Some(line.begin);
            }

            let font_size = if active { 16.0 } else { 13.5 };
            let weight = if active {
                Weight::Bold
            } else {
                Weight::Semibold
            };
            let base_alpha = if active {
                1.0
            } else if dist < 1.5 {
                0.46
            } else if dist < 2.5 {
                0.28
            } else {
                0.16
            } * alpha;

            let text = line.text.replace('\n', " ");
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }

            if active && !line.syllables.is_empty() {
                draw_mini_syllables(ui, &line.syllables, row_rect, font_size, pos_s, ink, alpha);
            } else {
                let style = TextStyle::new(font_size).weight(weight);
                let layout = ui.layout_text(
                    &widgets::fitted(trimmed, inner.width() - 8.0, font_size),
                    &style,
                );
                let text_pos = vec2(
                    row_rect.center().x - layout.size.x * 0.5,
                    row_rect.center().y - layout.size.y * 0.5,
                );
                if active {
                    ui.painter().text_soft(
                        text_pos,
                        &layout,
                        ink.alpha(0.28 * alpha),
                        1.0,
                        row_rect.center(),
                        4.0,
                    );
                }
                ui.painter().text(text_pos, &layout, ink.alpha(base_alpha));
            }
        }
        ui.mask = prev_mask;

        if alpha > 0.45 {
            let expand_rect = rect(area.max.x - 30.0, area.min.y + 6.0, 24.0, 24.0);
            if mini_icon_action(
                ui,
                "mini-lyrics-expand",
                expand_rect,
                tr("Lyrics"),
                app.dark,
                |ui, c, color| draw_expand_icon(&mut ui.painter(), c, color.alpha(alpha)),
            ) {
                *open_lyrics = true;
            }
        }

        if let Some(secs) = seek_to {
            self.send(Message::Seek((secs * 1000.0).max(0.0) as f32));
        }
    }

    /// Compact single-line lyric strip (drawn inside the shared card during crossfade).
    fn mini_lyrics_strip(
        &mut self,
        ui: &mut Ui,
        app: &App,
        area: Rect,
        alpha: f32,
        open_lyrics: &mut bool,
    ) {
        let ink = colors::label(app.dark);
        let pos_ms = (self.lyrics_position(app) * 1000.0).max(0.0) as u64;
        let line_opt = current_lyric_line(app.lyrics(), pos_ms);
        let text = line_opt
            .map(|line| line.replace('\n', " "))
            .unwrap_or_else(|| tr("No synced lyrics").to_string());
        let has_line = line_opt.is_some();
        let style = TextStyle::new(12.5).weight(if has_line {
            Weight::Semibold
        } else {
            Weight::Regular
        });
        let color = if has_line {
            ink.alpha(0.95 * alpha)
        } else {
            ink.alpha(0.48 * alpha)
        };
        let text_area = area.shrink(10.0);
        let segments = [marquee::Segment::plain(&text)];
        marquee::line(
            ui,
            "mini-lyric-line",
            text_area,
            &segments,
            &style,
            color,
            true,
        );
        if alpha > 0.55 {
            let resp = ui.interact(ui.make_id("mini-lyric-open"), area, Sense::Click);
            ui.ctx.access_label(resp.id, tr("Lyrics"));
            if resp.hovered {
                ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
            }
            if resp.clicked {
                *open_lyrics = true;
            }
        }
    }

    /// Quick Volume + Shuffle + Repeat + Sleep Timer drawer inside Mini Player.
    fn mini_playback_drawer(&mut self, ui: &mut Ui, app: &App, area: Rect, alpha: f32) {
        let old_opacity = ui.opacity;
        ui.opacity = alpha;
        let ink = colors::label(app.dark);
        let fill = ui
            .surface
            .fill_color()
            .fade(if app.dark { 0.44 } else { 0.68 });
        ui.painter().fill(area, Corner::Radius(18.0), fill);
        ui.painter()
            .stroke(area, Corner::Radius(18.0), 1.0, ink.alpha(0.11 * alpha));

        let inner = area.shrink(14.0);
        let playing = app.transport == am_audio::Transport::Playing;

        // Row 1: Speaker/Mute button + Volume slider + percentage.
        let vol_y = inner.min.y + 4.0;
        let spk_rect = rect(inner.min.x, vol_y, 28.0, 28.0);
        let spk_resp = ui.interact(ui.make_id("mini-vol-mute"), spk_rect, Sense::Click);
        if spk_resp.hovered {
            ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
            ui.painter()
                .fill(spk_rect, Corner::Capsule, ink.alpha(0.10));
        }
        widgets::speaker(
            ui,
            spk_rect.center(),
            15.0,
            playing,
            app.volume,
            ink.alpha(0.90),
        );
        if spk_resp.clicked {
            if app.volume > 0.01 {
                self.mini_player.unmuted_volume = app.volume;
                self.send(Message::SetVolume(0.0));
            } else {
                let restore = self.mini_player.unmuted_volume.clamp(0.1, 1.0);
                self.send(Message::SetVolume(restore));
            }
        }

        let pct = format!("{}%", (app.volume * 100.0).round() as u32);
        let pct_layout = ui.layout_text(&pct, &TextStyle::new(11.5).weight(Weight::Medium));
        ui.painter().text(
            vec2(
                inner.max.x - pct_layout.size.x - 2.0,
                vol_y + 14.0 - pct_layout.size.y * 0.5,
            ),
            &pct_layout,
            ink.alpha(0.60),
        );

        let slider_x = spk_rect.max.x + 8.0;
        let slider_w = (inner.max.x - slider_x - pct_layout.size.x - 10.0).max(60.0);
        let slider_area = rect(slider_x, vol_y, slider_w, 28.0);
        let mut vol = app.volume;
        ui.in_rect("mini-vol-slider", slider_area, |ui| {
            ui.add(Slider::new(&mut vol, 0.0..=1.0).width(slider_w).scale(0.88));
        });
        if (vol - app.volume).abs() > 0.002 {
            self.send(Message::SetVolume(vol));
        }
        let wheel = ui
            .scroll_wheel(ui.make_id("mini-vol-wheel"), slider_area, false, true)
            .y;
        if wheel != 0.0 {
            let step = app.services.config.lock().audio.volume_step;
            let next = (app.volume + wheel.signum() * step).clamp(0.0, 1.0);
            if (next - app.volume).abs() > 0.001 {
                self.send(Message::SetVolume(next));
            }
        }

        // Row 2: Shuffle + Repeat neutral pill buttons.
        let btn_y = vol_y + 40.0;
        let gap = 8.0;
        let half_w = (inner.width() - gap) * 0.5;
        let shuf_rect = rect(inner.min.x, btn_y, half_w, 32.0);
        let rep_rect = rect(shuf_rect.max.x + gap, btn_y, half_w, 32.0);
        let shuf_label = if app.shuffle {
            tr("Shuffle On")
        } else {
            tr("Shuffle")
        };
        if mini_pill_toggle(
            ui,
            "mini-shuffle",
            shuf_rect,
            shuf_label,
            app.shuffle,
            app.dark,
            |ui, c, color| icons::SHUFFLE.draw(ui, c, color),
        ) {
            self.send(Message::ToggleShuffle);
        }
        let rep_icon = if app.repeat == Repeat::One {
            &icons::REPEAT_ONE
        } else {
            &icons::REPEAT
        };
        if mini_pill_toggle(
            ui,
            "mini-repeat",
            rep_rect,
            app.repeat.label(),
            app.repeat != Repeat::Off,
            app.dark,
            |ui, c, color| rep_icon.draw(ui, c, color),
        ) {
            self.send(Message::CycleRepeat);
        }

        // Row 3: Sleep Timer pill button reusing upstream's fade-out `timer_menu`.
        let sleep_y = btn_y + 40.0;
        let sleep_rect = rect(inner.min.x, sleep_y, inner.width(), 32.0);
        let sleep_label = match app.sleeps_in() {
            Some(minutes) => crate::lang::fill("Music stops in {0} minutes", &[&minutes]),
            None if app.sleeps() => tr("Music stops at the end of this song").into(),
            None => tr("Sleep Timer").to_string(),
        };
        let sleep_menu = Id::new("mini-playback-sleep-menu");
        if mini_pill_toggle(
            ui,
            "mini-sleep-btn",
            sleep_rect,
            &sleep_label,
            app.sleeps(),
            app.dark,
            |ui, c, color| ui.painter().icon(c, 13.5, Icon::Clock, color),
        ) {
            ui.ctx.toggle_popup(sleep_menu);
        }
        popup(ui.ctx, sleep_menu, sleep_rect, 236.0, |ui| {
            self.timer_menu(ui, app, sleep_menu);
        });

        ui.opacity = old_opacity;
    }

    fn mini_queue_drawer(&mut self, ui: &mut Ui, app: &App, area: Rect, alpha: f32) {
        let ink = colors::label(app.dark);
        let fill = ui
            .surface
            .fill_color()
            .fade(if app.dark { 0.44 } else { 0.68 });
        ui.painter().fill(area, Corner::Radius(18.0), fill);
        ui.painter()
            .stroke(area, Corner::Radius(18.0), 1.0, ink.alpha(0.11 * alpha));
        let inner = area.shrink(10.0);
        let heading_style = TextStyle::new(11.5).weight(Weight::Semibold);
        let heading_color = ink.alpha(0.66 * alpha);
        let heading_layout = ui.layout_text(tr("Up Next"), &heading_style);
        ui.painter().text(
            vec2(inner.min.x + 4.0, inner.min.y),
            &heading_layout,
            heading_color,
        );
        let list_area = rect(
            inner.min.x,
            inner.min.y + 20.0,
            inner.width(),
            (inner.height() - 20.0).max(20.0),
        );
        let upcoming = app.upcoming();
        if upcoming.is_empty() {
            let empty_style = TextStyle::new(12.0);
            let empty = ui.layout_text(tr("No upcoming songs"), &empty_style);
            ui.painter()
                .text_centered(list_area, &empty, ink.alpha(0.45 * alpha), 1.0);
            return;
        }
        ui.in_rect("mini-queue-list", list_area, |ui| {
            ScrollArea::new()
                .id("mini-queue-scroll")
                .max_height(list_area.height())
                .show(ui, |ui| {
                    ui.spacing = 2.0;
                    for (place, track) in upcoming.iter().take(40).enumerate() {
                        let row_rect = ui.allocate(vec2(ui.available_width(), QUEUE_ROW));
                        let id = ui.make_id(("mini-queue-row", place, &track.id.0));
                        let resp = ui.interact(id, row_rect, Sense::Click);
                        if resp.hovered {
                            ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
                            ui.painter().fill(
                                row_rect,
                                Corner::Radius(9.0),
                                ink.alpha(0.09 * alpha),
                            );
                        }
                        let art = rect(row_rect.min.x + 4.0, row_rect.min.y + 7.0, 36.0, 36.0);
                        let cover = self.artwork(track.artwork.as_ref());
                        widgets::cover(ui, art, cover, 6.0, app.dark);
                        let text_x = art.max.x + 10.0;
                        let text_w = (row_rect.max.x - text_x - 8.0).max(24.0);
                        let title = widgets::fitted(&track.title, text_w, 12.5);
                        widgets::text(
                            ui,
                            vec2(text_x, row_rect.min.y + 9.0),
                            &title,
                            12.5,
                            Weight::Medium,
                            ink.alpha(0.95 * alpha),
                        );
                        let area = rect(text_x, row_rect.min.y + 26., text_w, 17.);
                        if self.song_credits(ui, id, area, track, 11.5, ink.alpha(0.65 * alpha)) {
                            if let Some(saved) = self.mini_player.exit(ui.ctx, self.window) {
                                self.send(Message::SetMiniPlayer(saved));
                            }
                        } else if resp.clicked {
                            self.send(Message::PlayQueued(app.queue_index + 1 + place));
                        }
                    }
                });
        });
    }

    fn mini_settings_drawer(
        &mut self,
        ui: &mut Ui,
        app: &App,
        area: Rect,
        alpha: f32,
        open_full_settings: &mut bool,
    ) {
        let mut new = self.mini_player.config;
        let old_opacity = ui.opacity;
        ui.opacity = alpha;

        let ink = colors::label(app.dark);
        let fill = ui
            .surface
            .fill_color()
            .fade(if app.dark { 0.44 } else { 0.68 });
        ui.painter().fill(area, Corner::Radius(18.0), fill);
        ui.painter()
            .stroke(area, Corner::Radius(18.0), 1.0, ink.alpha(0.11 * alpha));

        let inner = area.shrink(14.0);
        let old_body_size = ui.ctx.theme.body_size;
        let old_ctrl_h = ui.ctx.theme.control_height;
        ui.ctx.theme.body_size = 12.5;
        ui.ctx.theme.control_height = 28.0;

        ui.in_rect("mini-settings-native", inner, |ui| {
            ScrollArea::new()
                .id("mini-settings-scroll")
                .max_height(inner.height().max(40.0))
                .show(ui, |ui| {
                    ui.spacing = 3.0;
                    let heading = ui.layout_text(
                        tr("Mini Player"),
                        &TextStyle::new(11.5).weight(Weight::Semibold),
                    );
                    let h_rect = ui.allocate(vec2(ui.available_width(), heading.size.y + 3.0));
                    ui.painter().text(
                        h_rect.min + vec2(2.0, 0.0),
                        &heading,
                        ink.alpha(0.58 * alpha),
                    );

                    for (label, on, here) in [
                        (tr("Always on Top"), &mut new.always_on_top, true),
                        (
                            tr("Stay Visible on Show Desktop"),
                            &mut new.stay_on_desktop,
                            cfg!(windows),
                        ),
                        (tr("Artwork Glow Backdrop"), &mut new.artwork_backdrop, true),
                        (
                            tr("Global Hotkey (Ctrl+Shift+M)"),
                            &mut new.global_hotkey,
                            cfg!(windows),
                        ),
                    ] {
                        if here {
                            ui.add(Toggle::new(on).label(label).scale(0.78));
                        }
                    }

                    ui.space(3.0);
                    let mut style_idx = usize::from(new.lyrics_style == MiniLyricsStyle::Single);
                    let style_labels = [tr("Synced Lyrics"), tr("Single-Line Lyrics")];
                    let seg_w = ui.available_width();
                    ui.add(
                        Segmented::new(&mut style_idx, &style_labels)
                            .width(seg_w)
                            .scale(0.84),
                    );
                    new.lyrics_style = [MiniLyricsStyle::Full, MiniLyricsStyle::Single][style_idx];

                    ui.space(3.0);
                    let slider_label = ui.layout_text(
                        tr("Backdrop Strength"),
                        &TextStyle::new(11.5).weight(Weight::Medium),
                    );
                    let sl_rect =
                        ui.allocate(vec2(ui.available_width(), slider_label.size.y + 1.0));
                    ui.painter().text(
                        sl_rect.min + vec2(2.0, 0.0),
                        &slider_label,
                        ink.alpha(0.66 * alpha),
                    );
                    let val_str = format!("{}%", (new.backdrop_opacity * 100.0).round() as u32);
                    let val_layout =
                        ui.layout_text(&val_str, &TextStyle::new(11.0).weight(Weight::Medium));
                    ui.painter().text(
                        vec2(sl_rect.max.x - val_layout.size.x - 2.0, sl_rect.min.y),
                        &val_layout,
                        ink.alpha(0.55 * alpha),
                    );
                    let mut opacity = new.backdrop_opacity.clamp(0.25, 1.0);
                    let sl_w = ui.available_width();
                    ui.add(
                        Slider::new(&mut opacity, 0.25..=1.0)
                            .width(sl_w)
                            .scale(0.84),
                    );
                    new.backdrop_opacity = (opacity * 100.0).round() / 100.0;

                    if cfg!(windows) {
                        let win_label = ui.layout_text(
                            tr("Window Opacity"),
                            &TextStyle::new(11.5).weight(Weight::Medium),
                        );
                        let wl_rect =
                            ui.allocate(vec2(ui.available_width(), win_label.size.y + 1.0));
                        ui.painter().text(
                            wl_rect.min + vec2(2.0, 0.0),
                            &win_label,
                            ink.alpha(0.66 * alpha),
                        );
                        let wval_str = format!("{}%", (new.window_opacity * 100.0).round() as u32);
                        let wval_layout =
                            ui.layout_text(&wval_str, &TextStyle::new(11.0).weight(Weight::Medium));
                        ui.painter().text(
                            vec2(wl_rect.max.x - wval_layout.size.x - 2.0, wl_rect.min.y),
                            &wval_layout,
                            ink.alpha(0.55 * alpha),
                        );
                        let mut w_opacity = new.window_opacity.clamp(0.60, 1.0);
                        ui.add(
                            Slider::new(&mut w_opacity, 0.60..=1.0)
                                .width(sl_w)
                                .scale(0.84),
                        );
                        new.window_opacity = (w_opacity * 100.0).round() / 100.0;
                    }

                    ui.space(3.0);
                    let btn_w = ui.available_width();
                    let button = ui.add(
                        Button::new(tr("Settings"))
                            .size(ButtonSize::Small)
                            .width(btn_w),
                    );
                    let at = vec2(button.rect.min.x + 18.0, button.rect.center().y);
                    super::logo::icon(ui, at, 16.0, alpha);
                    if button.clicked() {
                        *open_full_settings = true;
                    }
                });
        });

        ui.ctx.theme.body_size = old_body_size;
        ui.ctx.theme.control_height = old_ctrl_h;
        ui.opacity = old_opacity;

        self.mini_player.config = new;
    }

    fn mini_footer(&mut self, ui: &mut Ui, app: &App, area: Rect) {
        let btn = 30.0;
        let gap = 18.0;
        let total = btn * 4.0 + gap * 3.0;
        let x0 = area.center().x - total * 0.5;
        let y = area.center().y - btn * 0.5;

        let lyrics_rect = rect(x0, y, btn, btn);
        if mini_icon_toggle(
            ui,
            "mini-toggle-lyrics",
            lyrics_rect,
            tr("Lyrics"),
            self.mini_player.show_lyrics,
            app.dark,
            |ui, c, color| icons::LYRICS.draw(ui, c, color),
        ) {
            self.mini_player.show_lyrics = !self.mini_player.show_lyrics;
        }

        let queue_rect = rect(lyrics_rect.max.x + gap, y, btn, btn);
        if mini_icon_toggle(
            ui,
            "mini-toggle-queue",
            queue_rect,
            tr("Queue"),
            self.mini_player.show_queue
                && !self.mini_player.show_settings
                && !self.mini_player.show_playback,
            app.dark,
            |ui, c, color| ui.painter().icon(c, 15.5, Icon::Layers, color),
        ) {
            self.mini_player.show_queue = !self.mini_player.show_queue;
            if self.mini_player.show_queue {
                self.mini_player.show_settings = false;
                self.mini_player.show_playback = false;
            }
        }

        let playback_rect = rect(queue_rect.max.x + gap, y, btn, btn);
        if mini_icon_toggle(
            ui,
            "mini-toggle-playback",
            playback_rect,
            tr("Volume"),
            self.mini_player.show_playback && !self.mini_player.show_settings,
            app.dark,
            |ui, c, color| ui.painter().icon(c, 15.0, Icon::Sliders, color),
        ) {
            self.mini_player.show_playback = !self.mini_player.show_playback;
            if self.mini_player.show_playback {
                self.mini_player.show_queue = false;
                self.mini_player.show_settings = false;
            }
        }

        let settings_rect = rect(playback_rect.max.x + gap, y, btn, btn);
        if mini_icon_toggle(
            ui,
            "mini-toggle-settings",
            settings_rect,
            tr("Settings"),
            self.mini_player.show_settings,
            app.dark,
            |ui, c, color| super::logo::icon(ui, c, 19.0, color.a),
        ) {
            self.mini_player.show_settings = !self.mini_player.show_settings;
            if self.mini_player.show_settings {
                self.mini_player.show_queue = false;
                self.mini_player.show_playback = false;
            }
        }
    }
}

fn draw_mini_syllables(
    ui: &mut Ui,
    syllables: &[am_applemusic::lyrics::Syllable],
    row_rect: Rect,
    font_size: f32,
    position_s: f64,
    ink: Color,
    alpha: f32,
) {
    let max_w = (row_rect.width() - 8.0).max(40.0);
    let measure = |ui: &mut Ui, size: f32| {
        let style = TextStyle::new(size).weight(Weight::Bold);
        let mut parts = Vec::with_capacity(syllables.len());
        let mut total_w = 0.0_f32;
        for s in syllables {
            let txt = if s.space_after {
                format!("{} ", s.text)
            } else {
                s.text.clone()
            };
            let layout = ui.layout_text(&txt, &style);
            total_w += layout.size.x;
            parts.push((layout, s.begin, s.end));
        }
        (parts, total_w)
    };
    let (mut parts, mut total_w) = measure(ui, font_size);
    if total_w > max_w {
        let fit = (font_size * (max_w / total_w)).clamp(12.0, font_size);
        let (scaled_parts, scaled_w) = measure(ui, fit);
        parts = scaled_parts;
        total_w = scaled_w;
    }
    let mut rows: Vec<(Vec<_>, f32)> = Vec::new();
    if total_w > max_w && parts.len() > 1 {
        let mut current = Vec::new();
        let mut row_w = 0.0_f32;
        for part in parts {
            let pw = part.0.size.x;
            if !current.is_empty() && row_w + pw > max_w {
                rows.push((current, row_w));
                current = Vec::new();
                row_w = 0.0;
            }
            row_w += pw;
            current.push(part);
        }
        if !current.is_empty() {
            rows.push((current, row_w));
        }
    } else {
        rows.push((parts, total_w));
    }
    let line_h = rows
        .first()
        .and_then(|(r, _)| r.first())
        .map_or(font_size * 1.25, |(l, _, _)| l.size.y * 1.05);
    let block_h = line_h * rows.len() as f32;
    let mut y = row_rect.center().y - block_h * 0.5 + line_h * 0.5;
    for (row_parts, row_w) in rows {
        let mut x = row_rect.center().x - row_w * 0.5;
        for (layout, begin, end) in row_parts {
            let pos = vec2(x, y - layout.size.y * 0.5);
            let prog = ((position_s - begin) / (end - begin).max(0.06)).clamp(0.0, 1.0) as f32;
            let lift = -1.4 * prog;
            let drawn_at = pos + vec2(0.0, lift);
            if prog > 0.01 {
                ui.painter().text_soft(
                    drawn_at,
                    &layout,
                    ink.alpha(0.32 * prog * alpha),
                    1.0,
                    drawn_at + layout.size * 0.5,
                    3.5,
                );
            }
            let word_alpha = (0.38 + 0.62 * prog) * alpha;
            ui.painter().text(drawn_at, &layout, ink.alpha(word_alpha));
            x += layout.size.x;
        }
        y += line_h;
    }
}

fn mini_icon_action(
    ui: &mut Ui,
    key: &'static str,
    area: Rect,
    label: &'static str,
    dark: bool,
    draw: impl FnOnce(&mut Ui, Vec2, Color),
) -> bool {
    let id = ui.make_id(key);
    let resp = ui.interact(id, area, Sense::Click);
    ui.ctx.focusable(id);
    ui.ctx.access_label(id, label);
    let ink = colors::label(dark);
    if resp.hovered {
        ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
        tooltip(ui.ctx, id, area, label);
        ui.painter().fill(area, Corner::Capsule, ink.alpha(0.14));
    }
    let color = if resp.hovered { ink } else { ink.alpha(0.76) };
    draw(ui, area.center(), color);
    ui.focus_ring(id, area, Corner::Capsule);
    resp.clicked
}

fn mini_icon_toggle(
    ui: &mut Ui,
    key: &'static str,
    area: Rect,
    label: &'static str,
    active: bool,
    dark: bool,
    draw: impl FnOnce(&mut Ui, Vec2, Color),
) -> bool {
    let id = ui.make_id(key);
    let resp = ui.interact(id, area, Sense::Click);
    ui.ctx.focusable(id);
    ui.ctx.access_label(id, label);
    let ink = colors::label(dark);
    let press = ui
        .ctx
        .animate_bool(id.with("press"), resp.held, Tuning::SNAP);
    let drawn = area.shrink(press * 1.5);
    if resp.held {
        let glass = ui.surface.fill_color().fade(0.75);
        ui.painter().fill(drawn, Corner::Capsule, glass);
    } else if resp.hovered {
        let glass = ui.surface.fill_color().fade(0.45);
        ui.painter().fill(drawn, Corner::Capsule, glass);
    } else if active {
        ui.painter().fill(drawn, Corner::Capsule, ink.alpha(0.10));
    }
    if resp.hovered {
        ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
        tooltip(ui.ctx, id, area, label);
    }
    let color = if active || resp.held {
        ink
    } else if resp.hovered {
        ink.alpha(0.90)
    } else {
        ink.alpha(0.56)
    };
    draw(ui, drawn.center(), color);
    ui.focus_ring(id, area, Corner::Capsule);
    resp.clicked
}

fn mini_pill_toggle(
    ui: &mut Ui,
    key: &'static str,
    area: Rect,
    label: &str,
    active: bool,
    dark: bool,
    draw_icon: impl FnOnce(&mut Ui, Vec2, Color),
) -> bool {
    let id = ui.make_id(key);
    let resp = ui.interact(id, area, Sense::Click);
    ui.ctx.focusable(id);
    ui.ctx.access_label(id, label);
    let ink = colors::label(dark);
    let press = ui
        .ctx
        .animate_bool(id.with("press"), resp.held, Tuning::SNAP);
    let drawn = area.shrink(press * 1.0);
    let bg = if resp.held {
        ui.surface.fill_color().fade(0.80)
    } else if resp.hovered {
        ui.surface.fill_color().fade(0.55)
    } else if active {
        ink.alpha(0.15)
    } else {
        ink.alpha(0.06)
    };
    ui.painter().fill(drawn, Corner::Radius(10.0), bg);
    ui.painter().stroke(
        drawn,
        Corner::Radius(10.0),
        1.0,
        ink.alpha(if active { 0.18 } else { 0.08 }),
    );
    if resp.hovered {
        ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
    }
    let color = if active || resp.held {
        ink
    } else {
        ink.alpha(0.76)
    };
    let fitted = widgets::fitted(label, (drawn.width() - 34.0).max(24.0), 11.5);
    let layout = ui.layout_text(&fitted, &TextStyle::new(11.5).weight(Weight::Medium));
    let total_w = 18.0 + layout.size.x;
    let start_x = drawn.center().x - total_w * 0.5;
    draw_icon(ui, vec2(start_x + 7.0, drawn.center().y), color);
    ui.painter().text(
        vec2(start_x + 18.0, drawn.center().y - layout.size.y * 0.5),
        &layout,
        color,
    );
    ui.focus_ring(id, area, Corner::Radius(10.0));
    resp.clicked
}

#[allow(clippy::too_many_arguments)]
fn mini_transport_btn(
    ui: &mut Ui,
    key: &'static str,
    area: Rect,
    label: &'static str,
    enabled: bool,
    primary: bool,
    dark: bool,
    draw: impl FnOnce(&mut Ui, Vec2, Color),
) -> bool {
    let id = ui.make_id(key);
    let resp = ui.interact(id, area, Sense::Click);
    ui.ctx.focusable(id);
    ui.ctx.access_label(id, label);
    let ink = colors::label(dark);
    let press = ui
        .ctx
        .animate_bool(id.with("press"), resp.held && enabled, Tuning::SNAP);
    let drawn = area.shrink(press * 1.5);
    if primary {
        let glass = ui.surface.fill_color().fade(if resp.held {
            0.95
        } else if resp.hovered {
            0.85
        } else {
            0.68
        });
        ui.painter().fill(drawn, Corner::Capsule, glass);
        ui.painter().stroke(
            drawn,
            Corner::Capsule,
            1.0,
            if dark {
                Color::white(0.16)
            } else {
                Color::black(0.08)
            },
        );
    } else if resp.hovered && enabled {
        let glass = ui.surface.fill_color().fade(0.65);
        ui.painter().fill(drawn, Corner::Capsule, glass);
    }
    if enabled && resp.hovered {
        ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
        tooltip(ui.ctx, id, area, label);
    }
    let color = if enabled {
        ink
    } else {
        ui.surface.tertiary_color()
    };
    draw(ui, drawn.center(), color);
    ui.focus_ring(id, area, Corner::Capsule);
    enabled && resp.clicked
}

/// Picture-in-picture style rectangle glyph for the Mini Player button.
fn draw_pip_icon(painter: &mut Painter, center: Vec2, color: Color) {
    let outer = Rect::from_center_size(center, vec2(16.0, 12.0));
    painter.stroke(outer, Corner::Radius(2.5), 1.4, color);
    let inset = rect(outer.max.x - 7.5, outer.max.y - 6.0, 5.5, 4.0);
    painter.fill(inset, Corner::Radius(1.0), color);
}

/// Compact horizontal bar glyph indicating "Compact Strip" layout.
fn draw_strip_icon(painter: &mut Painter, center: Vec2, color: Color) {
    let bar = Rect::from_center_size(center, vec2(13.0, 5.0));
    painter.stroke(bar, Corner::Radius(1.6), 1.3, color);
}

/// Diagonal expand glyph indicating "Exit Mini Player" / "Expand to Card".
fn draw_expand_icon(painter: &mut Painter, center: Vec2, color: Color) {
    let outer = Rect::from_center_size(center, vec2(13.0, 11.0));
    painter.stroke(outer, Corner::Radius(2.0), 1.3, color);
    let dot = rect(outer.min.x + 2.5, outer.min.y + 2.5, 4.0, 3.0);
    painter.fill(dot, Corner::Radius(0.8), color);
}

/// Minimal pushpin glyph for Always on Top.
fn draw_pin_icon(painter: &mut Painter, center: Vec2, color: Color) {
    let head = rect(center.x - 4.5, center.y - 5.5, 9.0, 2.2);
    painter.fill(head, Corner::Capsule, color);
    let body = rect(center.x - 2.7, center.y - 3.6, 5.4, 4.5);
    painter.fill(body, Corner::Radius(1.0), color);
    let brim = rect(center.x - 5.2, center.y + 0.6, 10.4, 1.9);
    painter.fill(brim, Corner::Capsule, color);
    let needle = rect(center.x - 0.8, center.y + 2.3, 1.6, 4.2);
    painter.fill(needle, Corner::Capsule, color);
}

/// Minimal padlock glyph for Click-Through Lock.
fn draw_lock_icon(painter: &mut Painter, center: Vec2, size: f32, color: Color) {
    let scale = size / 13.0;
    let shackle = Rect::from_center_size(
        vec2(center.x, center.y - 2.6 * scale),
        vec2(6.2 * scale, 6.2 * scale),
    );
    painter.stroke(shackle, Corner::Capsule, (1.25 * scale).max(1.0), color);
    let body = Rect::from_center_size(
        vec2(center.x, center.y + 2.3 * scale),
        vec2(9.4 * scale, 6.8 * scale),
    );
    painter.fill(body, Corner::Radius(1.9 * scale), color);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_size_tracks_layout_panels_and_saved_dimensions() {
        let (base, base_min) = target_size(
            MiniLayout::Card,
            false,
            MiniLyricsStyle::Full,
            false,
            false,
            false,
            None,
            None,
        );
        let (strip, _) = target_size(
            MiniLayout::Strip,
            true,
            MiniLyricsStyle::Full,
            true,
            true,
            true,
            Some(500.0),
            Some(800.0),
        );
        assert_eq!(strip, STRIP_SIZE);

        let (single, single_min) = target_size(
            MiniLayout::Card,
            true,
            MiniLyricsStyle::Single,
            false,
            false,
            false,
            None,
            None,
        );
        let (full, full_min) = target_size(
            MiniLayout::Card,
            true,
            MiniLyricsStyle::Full,
            false,
            false,
            false,
            None,
            None,
        );
        let (queue, queue_min) = target_size(
            MiniLayout::Card,
            false,
            MiniLyricsStyle::Full,
            true,
            false,
            false,
            None,
            None,
        );
        let (playback, playback_min) = target_size(
            MiniLayout::Card,
            false,
            MiniLyricsStyle::Full,
            true,
            true,
            false,
            None,
            None,
        );
        let (settings, settings_min) = target_size(
            MiniLayout::Card,
            false,
            MiniLyricsStyle::Full,
            true,
            true,
            true,
            None,
            None,
        );
        assert_eq!(single.y, base.y + LYRICS_SINGLE_HEIGHT);
        assert_eq!(single_min.y, base_min.y + LYRICS_SINGLE_HEIGHT);
        assert_eq!(full.y, base.y + LYRICS_FULL_HEIGHT);
        assert_eq!(full_min.y, base_min.y + LYRICS_FULL_MIN_EXTRA);
        assert_eq!(queue.y, base.y + QUEUE_HEIGHT);
        assert_eq!(queue_min.y, base_min.y + QUEUE_MIN_EXTRA);
        assert_eq!(playback.y, base.y + PLAYBACK_HEIGHT);
        assert_eq!(playback_min.y, base_min.y + PLAYBACK_MIN_EXTRA);
        assert_eq!(settings.y, base.y + SETTINGS_HEIGHT);
        assert_eq!(settings_min.y, base_min.y + SETTINGS_MIN_EXTRA);

        let (custom, _) = target_size(
            MiniLayout::Card,
            false,
            MiniLyricsStyle::Full,
            false,
            false,
            false,
            Some(420.0),
            Some(540.0),
        );
        assert_eq!(custom, vec2(420.0, 540.0));
        // Closing Queue with a previously poisoned height (BASE_SIZE + QUEUE_HEIGHT)
        // must never keep a giant empty gap in bare Card mode.
        let (bare_after_queue, _) = target_size(
            MiniLayout::Card,
            false,
            MiniLyricsStyle::Full,
            false,
            false,
            false,
            None,
            Some(BASE_SIZE.y + QUEUE_HEIGHT),
        );
        assert!(bare_after_queue.y <= BASE_SIZE.y + 120.0);
    }

    #[test]
    fn closing_queue_shrinks_back_without_saving_expanded_height() {
        let mut mini = MiniPlayer::default();
        let mut ctx = Context::new();
        mini.enter(&mut ctx, MiniPlayerConfig::default(), None);
        mini.show_queue = true;
        mini.sync_window(&mut ctx, None, true);
        let expanded = mini.applied_size.unwrap();
        assert_eq!(expanded.y, BASE_SIZE.y + QUEUE_HEIGHT);

        // Close Queue: shrink is deferred until animation settles, then snaps back cleanly.
        mini.show_queue = false;
        mini.sync_window(&mut ctx, None, false);
        assert!(mini.pending_shrink.is_some());
        mini.sync_window(&mut ctx, None, true);
        assert!(mini.pending_shrink.is_none());
        assert_eq!(mini.applied_size.unwrap().y, BASE_SIZE.y);
        assert_eq!(mini.config.saved_height, None);
    }

    #[test]
    fn target_size_respects_monitor_work_area_height() {
        let mut mini = MiniPlayer {
            show_lyrics: true,
            show_settings: true,
            ..MiniPlayer::default()
        };
        mini.config.lyrics_style = MiniLyricsStyle::Full;
        let (size, min) = mini.target_size(Some(740.0));
        assert_eq!(size.y, 740.0);
        assert!(min.y <= 740.0);
    }

    #[test]
    fn settings_updates_reapply_after_first_open_without_mutating_defaults() {
        let mut mini = MiniPlayer::default();
        let mut ctx = Context::new();
        let cfg1 = MiniPlayerConfig {
            always_on_top: true,
            show_lyrics: false,
            lyrics_style: MiniLyricsStyle::Full,
            window_opacity: 1.0,
            ..MiniPlayerConfig::default()
        };
        mini.enter(&mut ctx, cfg1, None);
        assert!(mini.open);
        assert!(!mini.show_lyrics);

        // Peeking at lyrics during the session must NOT alter config.show_lyrics.
        mini.show_lyrics = true;
        assert!(!mini.to_config().show_lyrics);

        mini.exit(&mut ctx, None);

        // Changing Settings → Mini Player after closing MUST apply on the next enter.
        let cfg2 = MiniPlayerConfig {
            always_on_top: false,
            show_lyrics: true,
            lyrics_style: MiniLyricsStyle::Single,
            window_opacity: 0.78,
            layout: MiniLayout::Strip,
            ..cfg1
        };
        mini.enter(&mut ctx, cfg2, None);
        assert!(!mini.config.always_on_top);
        assert!(mini.show_lyrics);
        assert_eq!(mini.config.lyrics_style, MiniLyricsStyle::Single);
        assert!((mini.config.window_opacity - 0.78).abs() < 1e-6);
        assert_eq!(mini.config.layout, MiniLayout::Strip);

        // An in-flight edit inside Mini Player must NOT be reverted by the stale
        // `app_cfg` before the async `SetMiniPlayer` message lands.
        mini.config.layout = MiniLayout::Card;
        mini.sync_config(cfg2);
        assert_eq!(mini.config.layout, MiniLayout::Card);
    }

    #[test]
    fn lyrics_transition_waits_for_both_height_and_crossfade() {
        assert!(!lyrics_transition_settled(100.0, 176.0, 1.0, 1.0));
        assert!(!lyrics_transition_settled(176.0, 176.0, 0.5, 1.0));
        assert!(lyrics_transition_settled(175.4, 176.0, 0.99, 1.0));
        assert!(lyrics_transition_settled(46.0, 46.0, 0.01, 0.0));
    }

    #[test]
    fn current_lyric_line_follows_playback_position() {
        let lines = vec![
            LyricLine {
                begin: 1.0,
                end: Some(4.0),
                text: "First line".into(),
                ..Default::default()
            },
            LyricLine {
                begin: 5.0,
                end: Some(9.0),
                text: "Second line".into(),
                ..Default::default()
            },
        ];
        assert_eq!(current_lyric_line(&lines, 500), None);
        assert_eq!(current_lyric_line(&lines, 1_500), Some("First line"));
        assert_eq!(current_lyric_line(&lines, 6_000), Some("Second line"));
        assert_eq!(current_lyric_line(&[], 1_500), None);
    }
}
