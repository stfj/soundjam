//! The Settings page and the audio diagnostics behind it.

pub(super) mod browser;
mod outputs;

use super::welcome::LANGUAGES;
use crate::lang::{fill, tr};
use crate::preferences::Page;
use crate::update::{Status, UpdateMessage};
use am_audio::{Limitation, PathReport, Transport};
use am_config::{
    Backdrop, Corners, DesignStyle, GlassClarity, ImmersiveConfig, InterfaceStyle, MiniLayout,
    MiniLyricsStyle, MiniPlayerConfig, MixLength, Transition, WindowButtons,
};
use am_core::AudioFormat;
use rust_glass::prelude::*;
use rust_glass::widgets::segmented::Segmented;
use rust_glass::widgets::toggle::Toggle;

use super::{form, GlassApp};
use crate::downloads::format_bytes;
use crate::library_lists::SyncStatus;
use crate::local_editor::EditorMessage;
use crate::theme::{colors, spacing, typography};
use crate::{widgets, App, Appearance, Message, Screen};

/// Widest the rows get: beyond it a control is too far from its name.
pub(super) const PAGE: f32 = 760.0;
/// Least room for the words beside a control; with less it goes below them.
const WORDS: f32 = 210.0;
const CONTROL: f32 = 34.0;
const PAD: Vec2 = vec2(18.0, 13.0);

const FORMATS: [(AudioFormat, &str, &str); 4] = [
    (
        AudioFormat::Normal,
        "Normal",
        "AAC at 256 kbps: uses less data.",
    ),
    (
        AudioFormat::Lossless,
        "Lossless",
        "Without loss, up to 48 kHz: like a CD or better.",
    ),
    (
        AudioFormat::HiRes,
        "Hi-Res",
        "Without loss, up to 192 kHz: the best of every song.",
    ),
    (
        AudioFormat::Dolby,
        "Dolby",
        "The Dolby Atmos mix that Apple prepares for headphones.",
    ),
];
/// Minutes between two updates of the library, 0 for none.
const SYNC_MINUTES: [u32; 5] = [0, 5, 15, 30, 60];
const STEPS: [f32; 4] = [0.01, 0.02, 0.05, 0.1];

/// Rows on one surface, under a name.
pub(super) fn group(ui: &mut Ui, title: &str, f: impl FnOnce(&mut Ui)) {
    let width = ui.available_width();
    let (ink, soft) = (ui.surface.text_color(), ui.surface.secondary_color());
    if !title.is_empty() {
        let line = ui.allocate(vec2(width, 20.0));
        browser::target(ui, title, line);
        let at = line.min + vec2(PAD.x, 0.0);
        widgets::text(ui, at, title, 13.0, Weight::Semibold, soft);
        ui.space(spacing::XS);
    }
    let start = ui.next_pos();
    // As tall as it was in the last frame: the rows are only known after it.
    let id = ui.make_id(("group", title));
    let known: f32 = ui.ctx.get(id);
    ui.painter()
        .fill(rect(start.x, start.y, width, known), 18.0, ink.alpha(0.06));
    let inside = Rect {
        min: start,
        max: vec2(start.x + width, ui.max_rect.max.y),
    };
    let (_, used) = ui.in_rect_sized(("group", title), inside, |ui| {
        ui.spacing = 0.0;
        f(ui);
    });
    if (known - used.y).abs() > 0.5 {
        ui.ctx.set(id, used.y);
        ui.ctx.request_repaint();
    }
    ui.allocate(vec2(width, used.y));
    ui.space(spacing::XL);
}

/// A name, what it does and its control, `control` wide.
pub(super) fn row<R>(
    ui: &mut Ui,
    title: &str,
    text: &str,
    control: f32,
    f: impl FnOnce(&mut Ui, f32) -> R,
) -> R {
    let width = ui.available_width();
    let start = ui.next_pos();
    let room = width - PAD.x * 2.0;
    let below = room < control + WORDS;
    let control = control.min(room);
    let words = if below { room } else { room - control - 20.0 };
    let (ink, soft) = (ui.surface.text_color(), ui.surface.secondary_color());
    // Between two rows, not above the first.
    if start.y - ui.max_rect.min.y > 1.0 {
        let line = rect(start.x + PAD.x, start.y, room, 1.0);
        ui.painter().fill(line, 0.0, ink.alpha(0.08));
    }
    let name = TextStyle::new(15.5).weight(Weight::Medium).wrap(words);
    let name = ui.layout_text(title, &name);
    let text = ui.layout_text(text, &TextStyle::new(12.5).wrap(words));
    let tall = name.size.y
        + if text.size.x > 0.0 {
            text.size.y + 3.0
        } else {
            0.0
        };
    let height = if below {
        tall + 10.0 + CONTROL
    } else {
        tall.max(CONTROL)
    } + PAD.y * 2.0;
    browser::target(ui, title, rect(start.x, start.y, width, height));
    let mut at = start + PAD;
    if !below {
        at.y = start.y + (height - tall) * 0.5;
    }
    ui.painter().text(at, &name, ink);
    if text.size.x > 0.0 {
        let at = at + vec2(0.0, name.size.y + 3.0);
        ui.painter().text(at, &text, soft);
    }
    let place = if below {
        vec2(start.x + PAD.x, start.y + height - PAD.y - CONTROL)
    } else {
        vec2(
            start.x + width - PAD.x - control,
            start.y + (height - CONTROL) * 0.5,
        )
    };
    let place = Rect::from_min_size(place, vec2(control, CONTROL));
    let out = ui.in_rect(("row", title), place, |ui| {
        let before = std::mem::replace(&mut ui.ctx.theme.control_height, CONTROL);
        let size = std::mem::replace(&mut ui.ctx.theme.body_size, 13.5);
        let first = ui.ctx.access_nodes().len();
        let out = f(ui, control);
        ui.ctx.access_label_since(first, title);
        ui.ctx.theme.control_height = before;
        ui.ctx.theme.body_size = size;
        out
    });
    ui.allocate(vec2(width, height));
    out
}

/// A row with one of a few choices; returns the one just made.
pub(super) fn choice(
    ui: &mut Ui,
    title: &str,
    text: &str,
    on: usize,
    labels: &[&str],
) -> Option<usize> {
    let wide = labels.len() as f32 * 100.0;
    row(ui, title, text, wide, |ui, width| {
        let mut selected = on;
        let control = Segmented::new(&mut selected, labels).width(width);
        ui.add(control);
        (selected != on).then_some(selected)
    })
}

/// Let longer labels borrow space from shorter ones in compact layouts.
fn transition_choice<T: Copy + PartialEq>(
    ui: &mut Ui,
    title: &str,
    text: &str,
    current: T,
    options: [(T, &str); 3],
) -> Option<T> {
    let index = options.iter().position(|(v, _)| *v == current)?;
    let labels = options.map(|(_, label)| label);
    row(ui, title, text, 300.0, |ui, width| {
        let mut selected = index;
        let control = Segmented::new(&mut selected, &labels).width(width);
        ui.add(if width < 300.0 {
            control.fit()
        } else {
            control
        });
        (selected != index).then_some(options[selected].0)
    })
}

pub(super) fn switch(ui: &mut Ui, title: &str, text: &str, on: bool) -> bool {
    switch_enabled(ui, title, text, on, true)
}

pub(super) fn switch_enabled(
    ui: &mut Ui,
    title: &str,
    text: &str,
    on: bool,
    enabled: bool,
) -> bool {
    let opacity = ui.opacity;
    if !enabled {
        ui.opacity = opacity * 0.45;
    }
    let changed = row(ui, title, text, 60.0, |ui, _| {
        let mut value = on;
        ui.add_enabled(enabled, |ui| ui.add(Toggle::new(&mut value)).changed())
    });
    ui.opacity = opacity;
    enabled && changed
}

pub(super) fn button(ui: &mut Ui, title: &str, text: &str, label: &str) -> bool {
    row(ui, title, text, 130.0, |ui, width| {
        ui.add(Button::new(label).width(width)).clicked()
    })
}

fn keep_history(ui: &mut Ui, current: crate::HistoryLimit) -> Option<crate::HistoryLimit> {
    use crate::HistoryLimit::{Days30, Days365, Days90, Forever};
    let limits = [Forever, Days365, Days90, Days30];
    let names = [tr("Forever"), tr("365 Days"), tr("90 Days"), tr("30 Days")];
    let mut selected = limits
        .iter()
        .position(|&limit| limit == current)
        .unwrap_or(0);
    let text = tr("How long to keep plays and listening statistics on this PC.");
    let title = tr("Keep History");
    let changed = row(ui, title, text, 150.0, |ui, width| {
        let first = ui.ctx.access_nodes().len();
        let value = names[selected];
        let changed = ComboBox::new(&mut selected, &names).width(width).show(ui);
        if let Some(id) = ui.ctx.access_nodes().get(first).map(|n| n.id) {
            ui.ctx.access_label(id, format!("{title}, {value}"));
        }
        changed
    });
    let limit = limits[selected];
    (changed && current != limit).then_some(limit)
}

/// Keep key combinations together and let translated actions wrap on the left.
fn keyboard_shortcuts(ui: &mut Ui) {
    fn shortcut(ui: &mut Ui, name: &str, keys: &str) {
        let width = ui.available_width();
        let room = width - PAD.x * 2.0;
        let combo = ui.layout_text(
            keys,
            &TextStyle::new(14.).weight(Weight::Medium).wrap(room * 0.62),
        );
        let label = ui.layout_text(
            name,
            &TextStyle::new(15.).wrap((room - combo.size.x - 14.).max(1.)),
        );
        let height: f32 = if ui.ctx.screen.height() < 800.0 {
            38.0
        } else {
            44.0
        };
        let area = ui.allocate(vec2(
            width,
            height.max(label.size.y.max(combo.size.y) + 16.0),
        ));
        let id = ui.make_id(("shortcut", name));
        if let Some(node) = ui.access(id, rust_glass::accessibility::Role::Label, area) {
            node.label(format!("{name}, {keys}"));
        }
        browser::target(ui, name, area);
        let ink = ui.surface.text_color();
        let soft = ui.surface.secondary_color();
        if area.min.y - ui.max_rect.min.y > 1.0 {
            let top = rect(area.min.x + PAD.x, area.min.y, room, 1.);
            ui.painter().fill(top, 0., ink.alpha(0.08));
        }
        let y = area.center().y;
        ui.painter().text(
            vec2(area.min.x + PAD.x, y - label.size.y * 0.5),
            &label,
            ink,
        );
        ui.painter().text(
            vec2(area.max.x - PAD.x - combo.size.x, y - combo.size.y * 0.5),
            &combo,
            soft,
        );
    }
    let command = if cfg!(target_os = "macos") {
        "⌘"
    } else {
        "Ctrl"
    };
    group(ui, tr("Keyboard Shortcuts"), |ui| {
        shortcut(
            ui,
            &format!("{} / {}", tr("Play"), tr("Pause")),
            tr("Space"),
        );
        shortcut(ui, tr("Previous"), "P");
        shortcut(ui, tr("Next"), "N");
        shortcut(ui, tr("Seek 5 Seconds"), "← / →");
        shortcut(ui, tr("Volume"), "+ / −");
        shortcut(ui, tr("Mute"), "M");
        #[cfg(windows)]
        shortcut(ui, tr("Switch to Mini Player"), "Ctrl + Shift + M");
        shortcut(ui, tr("Shuffle"), "S");
        shortcut(ui, tr("Repeat"), "R");
        shortcut(ui, tr("Undo Queue Edit"), &format!("{command} + Z"));
        shortcut(ui, tr("Redo Queue Edit"), &format!("{command} + Shift + Z"));
    });
    group(ui, tr("General"), |ui| {
        shortcut(ui, tr("Show Current Song"), &format!("{command} + L"));
        shortcut(ui, tr("Search"), &format!("{command} + F"));
        shortcut(ui, tr("Open Settings"), &format!("{command} + ,"));
        if cfg!(target_os = "macos") {
            shortcut(ui, tr("Full Screen"), "⌃ + ⌘ + F");
            shortcut(ui, tr("Mini Player"), "⇧ + ⌘ + M");
        }
        shortcut(ui, tr("Back"), "Esc");
    });
}

/// Whether the song of now arrives as it is, and if not why, from what the engine
/// measured.
fn verdict(path: &PathReport, transport: Transport) -> (&'static str, String) {
    let source = path.source.filter(|_| path.caps.is_some());
    let Some(source) = source.filter(|_| transport == Transport::Playing) else {
        let text = tr("You see here whether the song arrives intact, while it plays.");
        return (tr("Waiting for a song"), text.to_string());
    };
    if path.is_bit_perfect() {
        let rate = f64::from(source.sample_rate) / 1000.0;
        let text = if source.is_lossless() {
            let bits = source.bit_depth().unwrap_or(32);
            fill(
                "{0} bit, {1} kHz: every sample reaches the device as it is.",
                &[&bits, &rate],
            )
        } else {
            tr(
                "Nothing changes it on the way, but this song is compressed. For the \
                 original samples choose Lossless or Hi-Res as Song Format.",
            )
            .to_string()
        };
        return (tr("Intact"), text);
    }
    let has = |limitation| path.limitations.contains(&limitation);
    let text = if has(Limitation::Bluetooth) {
        tr(
            "Bluetooth compresses the sound, so it can't arrive intact. Other apps can use \
             the device too.",
        )
    } else if has(Limitation::DeviceBusy) {
        tr("Another app is using the device: close it, then pause and play again.")
    } else if has(Limitation::ExclusiveForbidden) {
        tr(
            "Windows doesn't let apps use this device alone. In its properties, under \
             Advanced, allow exclusive control.",
        )
    } else if has(Limitation::FormatUnsupported) {
        tr("This device doesn't support the format of the song, so the system converts it.")
    } else if has(Limitation::BitDepth) {
        tr("The song has more bits than this device can receive.")
    } else if has(Limitation::Resample) {
        tr("This song was already converted when it was opened. The next one won't be.")
    } else if has(Limitation::Volume) {
        tr("Bring the volume of the app to 100%: any other changes the samples.")
    } else {
        tr("The device can't be used alone, so the system mixes the sound.")
    };
    (tr("Not intact"), text.to_string())
}

/// Draws `f` in a column that is never too wide.
pub(super) fn page(ui: &mut Ui, f: impl FnOnce(&mut Ui)) {
    let width = ui.available_width().min(PAGE);
    ui.vertical(width, f);
}

impl GlassApp {
    fn settings_content(&mut self, ui: &mut Ui, app: &App, page: Page) {
        // Do not enumerate devices, walk the cache, lay out the equalizer or
        // clone lists of presets for a page that isn't being viewed.
        match page {
            Page::General => {
                group(ui, "", |ui| {
                    let config = app.config();
                    self.language_setting(ui, &config);
                    let text = tr("At startup you find the queue and the song from before.");
                    if switch(
                        ui,
                        tr("Resume Where You Left Off"),
                        text,
                        config.audio.resume_last_queue,
                    ) {
                        self.send(Message::ToggleResume);
                    }
                    if crate::update::enabled() {
                        self.update_setting(ui, app);
                    }
                });
                self.tray_settings(ui, &app.config());
                #[cfg(windows)]
                group(ui, tr("Apple Music links"), |ui| {
                    let (text, label) = if crate::link_handler::chosen() {
                        (tr("Apple Music links open in this app."), tr("Change"))
                    } else {
                        (
                            tr("Choose “Soundjam” on the Windows page that opens: links \
                                 from other programs will come here instead of the original app."),
                            tr("Choose"),
                        )
                    };
                    if button(ui, tr("Open links in this app"), text, label) {
                        if let Err(error) = crate::link_handler::ask() {
                            tracing::warn!(%error, "links not registered");
                            ui.ctx.toast(None, tr("Windows didn’t accept the request."));
                        }
                    }
                });
            }
            Page::Appearance => self.look_settings(ui, app, &app.config()),
            Page::Playback => {
                let config = app.config();
                self.playback_settings(ui, app, &config);
                self.blocked_settings(ui, &config);
            }
            Page::Quality => {
                let config = app.config();
                group(ui, "", |ui| {
                    let format = config.apple_music.format;
                    let on = FORMATS.iter().position(|entry| entry.0 == format);
                    let on = on.unwrap_or(0);
                    let labels = FORMATS.map(|entry| tr(entry.1));
                    let text = fill(
                        "{0} If a song doesn't have it, it plays in the best one available. It \
                         applies right away; songs already downloaded keep their format.",
                        &[&tr(FORMATS[on].2)],
                    );
                    if let Some(index) = choice(ui, tr("Song Format"), &text, on, &labels) {
                        self.send(Message::SetFormat(FORMATS[index].0));
                    }
                    self.output_settings(ui, app, &config);
                });
            }
            Page::Effects => {
                self.sound_settings(ui, &app.config(), app.services.engine.held());
                group(ui, tr("Effects"), |ui| {
                    let start = ui.next_pos();
                    let width = (ui.available_width() - 36.0).max(1.0);
                    let area = rect(
                        start.x + 18.0,
                        start.y + 16.0,
                        width,
                        (ui.max_rect.max.y - start.y).max(1.0),
                    );
                    let (_, used) = ui.in_rect_sized("effects-in-settings", area, |ui| {
                        ui.spacing = spacing::SM;
                        self.effects_panel(ui, app);
                    });
                    ui.allocate(vec2(width + 36.0, used.y + 32.0));
                });
            }
            Page::Immersive => {
                let config = app.config();
                group(ui, "", |ui| {
                    self.choose_buttons(
                        ui,
                        true,
                        config.ui.immersive_buttons,
                        config.connect.enabled,
                    );
                    self.immersive_settings(ui, config.ui.immersive);
                });
            }
            Page::MiniPlayer => {
                let config = app.config();
                group(ui, "", |ui| {
                    self.mini_player_settings(ui, config.ui.mini_player);
                });
            }
            Page::Library => {
                self.local_settings(ui, app);
                self.sync_settings(ui, app);
                self.storage_settings(ui, app);
            }
            Page::Integrations => {
                let config = app.config();
                group(ui, "", |ui| {
                    if switch(
                        ui,
                        tr("Pause Sharing"),
                        tr("Pause Discord and Last.fm without clearing pending scrobbles."),
                        config.paused_sharing,
                    ) {
                        self.send(Message::PauseSharing(!config.paused_sharing));
                    }
                });
                self.connect_settings(ui, app);
                self.lastfm_settings(ui, app);
                self.discord_settings(ui, app, &config, app.discord_status);
            }
            Page::Shortcuts => {
                let (buttons, speed, double_click) = {
                    let config = app.services.config.lock();
                    (
                        config.ui.mouse_buttons,
                        config.ui.wheel_speed,
                        config.ui.double_click_songs,
                    )
                };
                self.mouse_settings(ui, buttons, speed, double_click);
                keyboard_shortcuts(ui);
            }
            Page::Advanced => group(ui, "", |ui| {
                let text = tr("What the audio engine is doing, in real time.");
                if button(ui, tr("Audio Diagnostics"), text, tr("Open")) {
                    self.send(Message::Navigate(Screen::Diagnostics));
                }
                let text = tr("The app’s log, useful if something goes wrong.");
                if button(ui, tr("Log File"), text, tr("Open Folder")) {
                    self.send(Message::OpenLogs);
                }
            }),
            Page::About => group(ui, "Soundjam", |ui| {
                row(ui, tr("Version"), "", 130.0, |ui, width| {
                    let soft = ui.surface.secondary_color();
                    let text = env!("CARGO_PKG_VERSION");
                    let layout = ui.layout_text(text, &TextStyle::new(14.0));
                    let place = ui.next_pos();
                    let at = place + vec2(width - layout.size.x, (CONTROL - layout.size.y) * 0.5);
                    ui.painter().text(at, &layout, soft);
                });
                if button(ui, "GitHub", "stfj/soundjam", tr("Open")) {
                    self.send(Message::OpenLink(env!("CARGO_PKG_REPOSITORY").into()));
                }
            }),
        }
        if page.resettable() && browser::action(ui, Button::new(tr("Reset Section"))).clicked() {
            self.confirm = Some(super::Confirm::ResetSettings(page));
        }
    }

    /// What is known about newer versions, and a button to ask or install.
    fn update_setting(&mut self, ui: &mut Ui, app: &App) {
        let (text, label, message) = match &app.updater.status {
            Status::Available(release) => (
                fill("Version {0} is available.", &[&release.version]),
                if release.installs_itself() {
                    tr("Install Now")
                } else {
                    tr("Download")
                },
                Some(UpdateMessage::Install),
            ),
            Status::Downloading(_, percent) => (
                fill("Downloading the update… {0}%", &[percent]),
                tr("Cancel"),
                Some(UpdateMessage::Cancel),
            ),
            other => {
                let text = match other {
                    Status::Checking => tr("Checking…").to_string(),
                    Status::Latest => "No newer release on stfj/soundjam.".to_string(),
                    Status::Failed(error) if !error.is_empty() => error.clone(),
                    _ => tr("Look for a new version of the app.").to_string(),
                };
                let check = UpdateMessage::Check { asked: true };
                (text, tr("Check"), Some(check))
            }
        };
        if button(ui, tr("Updates"), &text, label) {
            if let Some(message) = message {
                self.send(Message::Update(message));
            }
        }
    }

    fn look_settings(&mut self, ui: &mut Ui, app: &App, config: &am_config::Config) {
        group(ui, "", |ui| {
            let mut looks = vec![Appearance::Light, Appearance::Dark];
            let mut labels = vec![tr("Light"), tr("Dark")];
            // Not every system tells which one it uses.
            if crate::system_theme::KNOWN {
                looks.push(Appearance::System);
                labels.push(tr("Auto"));
            }
            let on = looks.iter().position(|look| *look == app.appearance());
            let text = if cfg!(windows) {
                tr("Auto follows Windows.")
            } else if crate::system_theme::KNOWN {
                tr("Auto follows your Mac.")
            } else {
                ""
            };
            if let Some(index) = choice(ui, tr("Theme"), text, on.unwrap_or(0), &labels) {
                self.send(Message::SetAppearance(looks[index]));
            }
            self.size_setting(ui, config);
            self.interface_settings(ui, config);
            self.choose_buttons(ui, false, config.ui.bar_buttons(), config.connect.enabled);
            self.style_settings(ui, config);
            let text = tr("Show artwork beside the album or playlist title in wide windows.");
            if switch(ui, tr("Square Covers"), text, config.ui.square_covers) {
                self.send(Message::SetSquareCovers(!config.ui.square_covers));
            }
            if switch(
                ui,
                tr("Queue in Sidebar"),
                tr("Open the queue beside the current page in wide windows."),
                config.ui.queue_sidebar,
            ) {
                self.send(Message::SetQueueSidebar(!config.ui.queue_sidebar));
            }
            self.font_settings(ui, config);
        });
        self.sidebar_settings(ui, config);
    }

    /// Which pages the sidebar lists.
    fn sidebar_settings(&mut self, ui: &mut Ui, config: &am_config::Config) {
        use super::shell::HIDEABLE;
        group(ui, tr("Sidebar"), |ui| {
            let width = ui.available_width();
            let inside = ui.allocate(vec2(width, 0.0));
            let inside = Rect {
                min: inside.min + PAD,
                max: vec2(inside.min.x + width - PAD.x, ui.max_rect.max.y),
            };
            let (pressed, used) = ui.in_rect_sized("sidebar-pages", inside, |ui| {
                let dark = ui.surface.text_color().r > 0.5;
                let soft = ui.surface.secondary_color();
                let text = tr("Press a page to hide it, or to bring it back.");
                let style = TextStyle::new(12.5).wrap(ui.available_width());
                let text = ui.layout_text(text, &style);
                let line = ui.allocate(text.size);
                ui.painter().text(line.min, &text, soft);
                ui.space(spacing::MD);
                let hidden = &config.ui.hidden_sidebar;
                let labels: Vec<_> = HIDEABLE
                    .iter()
                    .map(|(key, label, _)| (tr(label), !hidden.contains(*key)))
                    .collect();
                super::library_tools::chips(ui, dark, &labels, usize::MAX)
            });
            ui.allocate(vec2(width, used.y + PAD.y * 2.0));
            if let Some(index) = pressed {
                self.send(Message::ToggleSidebarPage(HIDEABLE[index].0));
            }
        });
    }

    /// The sidebar and the player bar: as they are, or as on macOS 27.
    fn interface_settings(&mut self, ui: &mut Ui, config: &am_config::Config) {
        let styles = [InterfaceStyle::Classic, InterfaceStyle::Golden];
        let on = styles
            .iter()
            .position(|style| *style == config.ui.interface);
        let text = tr("Of the sidebar and the player bar, in wide windows.");
        let labels = [tr("Classic|layout"), "macOS 27"];
        if let Some(index) = choice(ui, tr("Layout"), text, on.unwrap_or(0), &labels) {
            self.send(Message::SetInterface(styles[index]));
        }
    }

    /// The material of the bars and menus, and the frame of the window.
    fn style_settings(&mut self, ui: &mut Ui, config: &am_config::Config) {
        let designs = [
            DesignStyle::LiquidGlass,
            DesignStyle::Frosted,
            DesignStyle::Solid,
        ];
        let on = designs
            .iter()
            .position(|design| *design == config.ui.design);
        let text = tr("Of the player bar, menus and buttons.");
        let labels = ["Liquid Glass", tr("Frosted"), tr("Solid")];
        if let Some(index) = choice(ui, tr("Design"), text, on.unwrap_or(0), &labels) {
            self.send(Message::SetDesign(designs[index]));
        }
        if config.ui.design != DesignStyle::Solid {
            let clarities = [
                GlassClarity::Clear,
                GlassClarity::Standard,
                GlassClarity::Tinted,
            ];
            let on = clarities.iter().position(|glass| *glass == config.ui.glass);
            let text = tr("How much shows through the glass.");
            let labels = [tr("Clear|glass"), tr("Standard"), tr("Tinted")];
            if let Some(index) = choice(ui, tr("Transparency"), text, on.unwrap_or(1), &labels) {
                self.send(Message::SetGlassClarity(clarities[index]));
            }
        }
        if !cfg!(any(target_os = "android", target_os = "tvos")) {
            let mut styles = vec![WindowButtons::Mac, WindowButtons::Windows];
            let mut labels = vec!["macOS", "Windows"];
            // The Mac keeps its own frame under the content.
            if !cfg!(target_os = "macos") {
                styles.push(WindowButtons::System);
                labels.push(tr("System"));
            }
            let chosen = config.ui.window_buttons;
            let on = styles.iter().position(|style| *style == chosen);
            let text = tr("System uses the title bar and buttons of your computer.");
            let text = if cfg!(target_os = "macos") { "" } else { text };
            if let Some(index) = choice(ui, tr("Window Buttons"), text, on.unwrap_or(0), &labels) {
                self.send(Message::SetWindowButtons(styles[index]));
            }
            // Elsewhere, and with its own frame, the system shapes the window.
            if cfg!(windows) && chosen != WindowButtons::System {
                let all = [Corners::Round, Corners::Soft, Corners::Square];
                let on = all.iter().position(|corners| *corners == config.ui.corners);
                let labels = [tr("Round"), tr("Soft"), tr("Square")];
                if let Some(index) = choice(ui, tr("Window Corners"), "", on.unwrap_or(0), &labels)
                {
                    self.send(Message::SetCorners(all[index]));
                }
            }
        }
    }

    /// What the immersive player shows, here and in its own menu.
    pub(super) fn immersive_settings(&mut self, ui: &mut Ui, shown: ImmersiveConfig) {
        const WIDTH: f32 = 300.0;
        let mut new = shown;
        let mut selected = usize::from(shown.backdrop == Backdrop::Cover);
        let labels = [tr("Music Video"), tr("Animated Cover")];
        let text = tr("A song without a music video shows its cover.");
        row(ui, tr("Background"), text, WIDTH, |ui, width| {
            ui.add(Segmented::new(&mut selected, &labels).width(width));
        });
        new.backdrop = [Backdrop::Video, Backdrop::Cover][selected];
        for (name, on) in [
            (tr("Open in Full Screen"), &mut new.fullscreen),
            (tr("Clock"), &mut new.clock),
            (tr("Moving Light on the Edges"), &mut new.edge_light),
            (tr("Queue at the Side"), &mut new.queue),
            (tr("Queue in 3D"), &mut new.queue_depth),
            (tr("Covers in the Middle"), &mut new.covers),
            (tr("Lyrics in the Middle"), &mut new.lyrics),
        ] {
            if cfg!(target_os = "android") && name == tr("Open in Full Screen") {
                continue;
            }
            if switch(ui, name, "", *on) {
                *on = !*on;
            }
        }
        if new != shown {
            self.send(Message::SetImmersive(new));
        }
    }

    /// Settings for the floating Mini Player, shown in Settings and inside its quick menu.
    pub(super) fn mini_player_settings(&mut self, ui: &mut Ui, shown: MiniPlayerConfig) {
        const WIDTH: f32 = 300.0;
        let mut new = shown;
        for (name, help, on, here) in [
            (
                tr("Always on Top"),
                tr("Keep the Mini Player above other windows."),
                &mut new.always_on_top,
                true,
            ),
            (
                tr("Stay Visible on Show Desktop"),
                tr("Prevent Show Desktop (Win+D) from hiding the Mini Player."),
                &mut new.stay_on_desktop,
                cfg!(windows),
            ),
            (
                tr("Artwork Glow Backdrop"),
                tr("Fill the Mini Player with the blurred album cover colors."),
                &mut new.artwork_backdrop,
                true,
            ),
            (
                tr("Global Hotkey (Ctrl+Shift+M)"),
                tr("Toggle Mini Player anywhere; Ctrl+Shift+L unlocks click-through."),
                &mut new.global_hotkey,
                cfg!(windows),
            ),
            (tr("Show Lyrics by Default"), "", &mut new.show_lyrics, true),
            (tr("Show Queue by Default"), "", &mut new.show_queue, true),
        ] {
            if here && switch(ui, name, help, *on) {
                *on = !*on;
            }
        }
        let mut layout_idx = usize::from(shown.layout == MiniLayout::Strip);
        let layout_labels = [tr("Card"), tr("Compact Strip")];
        row(ui, tr("Layout"), "", WIDTH, |ui, width| {
            ui.add(Segmented::new(&mut layout_idx, &layout_labels).width(width));
        });
        new.layout = [MiniLayout::Card, MiniLayout::Strip][layout_idx];
        let mut style_idx = usize::from(shown.lyrics_style == MiniLyricsStyle::Single);
        let style_labels = [tr("Synced Lyrics"), tr("Single-Line Lyrics")];
        row(
            ui,
            tr("Lyrics Style"),
            tr("Choose between Apple Music scrolling lyrics and a compact strip."),
            WIDTH,
            |ui, width| {
                ui.add(Segmented::new(&mut style_idx, &style_labels).width(width));
            },
        );
        new.lyrics_style = [MiniLyricsStyle::Full, MiniLyricsStyle::Single][style_idx];
        let mut opacity = new.backdrop_opacity.clamp(0.25, 1.0);
        row(ui, tr("Backdrop Strength"), "", 200.0, |ui, width| {
            ui.add(rust_glass::widgets::slider::Slider::new(&mut opacity, 0.25..=1.0).width(width));
        });
        new.backdrop_opacity = (opacity * 100.0).round() / 100.0;
        if cfg!(windows) {
            let mut win_opacity = new.window_opacity.clamp(0.60, 1.0);
            row(ui, tr("Window Opacity"), "", 200.0, |ui, width| {
                ui.add(
                    rust_glass::widgets::slider::Slider::new(&mut win_opacity, 0.60..=1.0)
                        .width(width),
                );
            });
            new.window_opacity = (win_opacity * 100.0).round() / 100.0;
        }
        if new != shown {
            self.send(Message::SetMiniPlayer(new));
        }
    }

    /// The size of everything, in the same steps as Windows.
    fn size_setting(&mut self, ui: &mut Ui, config: &am_config::Config) {
        const WIDTH: f32 = 110.0;
        const STEPS: [u8; 9] = [80, 90, 100, 110, 125, 150, 175, 200, 225];
        let names = STEPS.map(|step| format!("{step}%"));
        let names = names.each_ref().map(String::as_str);
        let away = |step: u8| (f32::from(step) / 100.0 - config.ui.scale).abs();
        let on = (0..STEPS.len()).min_by(|a, b| away(STEPS[*a]).total_cmp(&away(STEPS[*b])));
        let mut selected = on.unwrap_or(2);
        let text = tr("Makes text, buttons and covers larger or smaller.");
        let changed = row(ui, tr("App Size"), text, WIDTH, |ui, width| {
            ComboBox::new(&mut selected, &names).width(width).show(ui)
        });
        if changed {
            self.send(Message::SetScale(f32::from(STEPS[selected]) / 100.0));
        }
    }

    /// The fonts of the text and of the emoji: the usual one, those of the computer
    /// and one from a file.
    fn font_settings(&mut self, ui: &mut Ui, config: &am_config::Config) {
        const WIDTH: f32 = 190.0;
        let families = |found: &[String], chosen: &Option<String>| {
            // A long list wouldn't fit in the window; the one in use is always there.
            let mut families: Vec<String> = found.iter().take(12).cloned().collect();
            if let Some(chosen) = chosen.as_ref().filter(|name| found.contains(name)) {
                if !families.contains(chosen) {
                    families.push(chosen.clone());
                }
            }
            families
        };
        let text = tr("The text of the whole app.");
        let found = families(&self.fonts.families, &config.ui.font);
        match font_choice(
            ui,
            tr("Font"),
            text,
            "San Francisco",
            &found,
            &config.ui.font,
        ) {
            Some(FontChoice::Family(family)) => self.send(Message::SetFont(family)),
            Some(FontChoice::File) => self.send(Message::PickFont { emoji: false }),
            None => {}
        }
        let text = tr(
            "Auto uses Apple's if this computer has them, also as AppleColorEmoji.ttf \
             among your downloads, otherwise those of the system.",
        );
        let found = families(&self.fonts.emoji, &config.ui.emoji);
        match font_choice(ui, tr("Emoji"), text, tr("Auto"), &found, &config.ui.emoji) {
            Some(FontChoice::Family(family)) => self.send(Message::SetEmoji(family)),
            Some(FontChoice::File) => self.send(Message::PickFont { emoji: true }),
            None => {}
        }

        enum FontChoice {
            Family(Option<String>),
            File,
        }

        fn font_choice(
            ui: &mut Ui,
            title: &str,
            text: &str,
            usual: &str,
            families: &[String],
            chosen: &Option<String>,
        ) -> Option<FontChoice> {
            let mut names = vec![usual];
            names.extend(families.iter().map(String::as_str));
            names.push(tr("Choose a File…"));
            let on = families
                .iter()
                .position(|family| Some(family) == chosen.as_ref());
            let mut selected = on.map_or(0, |on| on + 1);
            let changed = row(ui, title, text, WIDTH, |ui, width| {
                ComboBox::new(&mut selected, &names).width(width).show(ui)
            });
            changed.then(|| match selected {
                0 => FontChoice::Family(None),
                index => families.get(index - 1).map_or(FontChoice::File, |family| {
                    FontChoice::Family(Some(family.clone()))
                }),
            })
        }
    }

    /// The languages of the sign-in screen.
    fn language_setting(&mut self, ui: &mut Ui, config: &am_config::Config) {
        const WIDTH: f32 = 190.0;
        let names: Vec<&str> = LANGUAGES.iter().map(|language| language.name).collect();
        let tag = crate::lang::selected(config.ui.language.as_deref());
        let on = LANGUAGES.iter().position(|language| language.tag == tag);
        let mut selected = on.unwrap_or(0);
        let text = tr("It applies to the app and, where Apple Music offers it, to its titles too.");
        let changed = row(ui, tr("Language"), text, WIDTH, |ui, width| {
            ComboBox::new(&mut selected, &names).width(width).show(ui)
        });
        if changed {
            self.send(Message::SetLanguage(LANGUAGES[selected].tag.into()));
        }
    }

    fn playback_settings(&mut self, ui: &mut Ui, app: &App, config: &am_config::Config) {
        group(ui, "", |ui| {
            let chosen = config.audio.transition;
            let direct = !app.using_airplay() && config.audio.output_mode.is_exclusive();
            let text = match chosen {
                Transition::None => tr("Songs follow one another with no transition."),
                _ if direct => {
                    tr("Bit-perfect playback bypasses transitions. Your choice is saved.")
                }
                Transition::Fade => tr("Fades out one song as the next begins."),
                Transition::AutoMix => {
                    tr("Blends to the beat when possible, except on albums played in order.")
                }
            };
            let options = [
                (Transition::None, tr("Off")),
                (Transition::Fade, tr("Crossfade")),
                (Transition::AutoMix, "AutoMix"),
            ];
            if let Some(mode) = transition_choice(ui, tr("Song Transitions"), text, chosen, options)
            {
                self.send(Message::SetTransition(mode));
            }
            match chosen {
                Transition::None => {}
                Transition::Fade => self.fade_length(ui, config.audio.fade_secs),
                Transition::AutoMix => self.mix_length(ui, config.audio.mix_length),
            }
            let gapless_enabled = direct || chosen == Transition::None;
            let text = tr("No extra pause when transitions are off.");
            if switch_enabled(
                ui,
                tr("Gapless Playback"),
                text,
                config.audio.gapless,
                gapless_enabled,
            ) {
                self.send(Message::ToggleGapless);
            }
            let buttons = [
                am_config::SongButton::Play,
                am_config::SongButton::Next,
                am_config::SongButton::Last,
            ];
            let index = buttons
                .iter()
                .position(|b| *b == config.ui.song_button)
                .unwrap_or(0);
            let text = tr(
                "Choose what the button beside a song does during playback. Click the song itself to play it.",
            );
            let labels = [tr("Play"), tr("Play Next"), tr("Play Last")];
            if let Some(picked) = choice(ui, tr("Song Row Button"), text, index, &labels) {
                self.send(Message::SetSongButton(buttons[picked]));
            }
            let text =
                tr("Next time you shuffle, keep songs by the same artist apart when possible.");
            if switch(ui, tr("Avoid Artist Repeats"), text, app.space_artists) {
                self.send(Message::SetArtistSpacing(!app.space_artists));
            }
            let text = tr("When the queue ends, it goes on with songs that resemble it.");
            if switch(ui, tr("Similar Songs"), text, config.audio.autoplay) {
                self.send(Message::ToggleAutoplay);
            }
            let text = tr(
                "After 3 seconds, press Previous to restart the song. Press again to go back a song.",
            );
            if switch(
                ui,
                tr("Restart with Previous"),
                text,
                config.audio.restart_on_previous,
            ) {
                self.send(Message::ToggleRestartOnPrevious);
            }
            let text =
                tr("Keeps the song in memory, so moving back and forth doesn’t download it again.");
            let on = config.apple_music.cache_track_in_ram;
            if switch(ui, tr("Slow Connection"), text, on) {
                self.send(Message::ToggleSlowNetwork);
            }
            let preload_labels = [tr("Off"), "1", "2", "3", "4", "5"];
            let preload_on = usize::from(config.apple_music.preload_count.min(5));
            let text = tr(
                "Preloads upcoming tracks in memory to eliminate gaps on Lossless and Dolby Atmos.",
            );
            let picked = row(ui, tr("Preload Next Songs"), text, 280.0, |ui, width| {
                let mut selected = preload_on;
                let control = Segmented::new(&mut selected, &preload_labels).width(width);
                ui.add(control);
                (selected != preload_on).then_some(selected)
            });
            if let Some(index) = picked {
                self.send(Message::SetPreloadCount(index as u8));
            }
            let timer = match app.sleeps_in() {
                Some(left) => fill("Music stops in {0} minutes", &[&left]),
                None if app.sleeps() => tr("End of the song").to_owned(),
                None => tr("Off").to_owned(),
            };
            row(ui, tr("Sleep Timer"), "", 220.0, |ui, width| {
                let menu = ui.make_id("preferences-sleep");
                let response = ui.add(Button::new(&timer).width(width));
                if response.clicked() {
                    ui.ctx.toggle_popup(menu);
                }
                popup(ui.ctx, menu, response.rect, 240.0, |ui| {
                    self.timer_menu(ui, app, menu)
                });
            });
        });
    }

    /// How long two songs overlap.
    fn fade_length(&mut self, ui: &mut Ui, seconds: f32) {
        const VALUE: f32 = 52.0;
        let (least, most) = am_config::AudioConfig::FADES;
        let text = tr(
            "How long the two songs play together. It applies when a song ends by itself, \
             not when you skip it.",
        );
        row(ui, tr("Fade Length"), text, 240.0, |ui, width| {
            let mut value = seconds;
            let start = ui.next_pos();
            let place = rect(start.x, start.y, width - VALUE, CONTROL);
            let moved = ui.in_rect("fade", place, |ui| {
                let slider = Slider::new(&mut value, least..=most).width(width - VALUE);
                ui.add(slider).changed()
            });
            let value = value.round();
            if moved && value != seconds {
                self.send(Message::SetFade(value));
            }
            let ink = ui.surface.text_color();
            let layout = ui.layout_text(&format!("{value:.0} s"), &TextStyle::new(14.0));
            let at = vec2(
                start.x + width - layout.size.x,
                start.y + (CONTROL - layout.size.y) * 0.5,
            );
            ui.painter().text(at, &layout, ink);
        });
    }

    /// How long the passages of AutoMix are.
    fn mix_length(&mut self, ui: &mut Ui, chosen: MixLength) {
        let text = match chosen {
            MixLength::Short => tr("Keeps the overlap brief."),
            MixLength::Medium => tr("Adjusts the length to suit both songs."),
            MixLength::Long => tr("Lets both songs play together longer."),
        };
        // Medium is the saved default. The planner picks the duration for each pair.
        let options = [
            (MixLength::Short, tr("Short")),
            (MixLength::Medium, tr("Automatic")),
            (MixLength::Long, tr("Long")),
        ];
        if let Some(length) = transition_choice(ui, tr("Mix Length"), text, chosen, options) {
            self.send(Message::SetMixLength(length));
        }
    }

    fn output_settings(&mut self, ui: &mut Ui, app: &App, config: &am_config::Config) {
        #[cfg(target_os = "macos")]
        {
            let (text, label) = match app.airplay {
                Some(am_output::airplay::Route::Mac) => (
                    "Using the Mac’s connected AirPlay output. Bit-perfect playback is suspended.",
                    "Change…",
                ),
                Some(am_output::airplay::Route::Player) => (
                    "Using the Soundjam picker. If silent, try Use Mac Route.",
                    "Change…",
                ),
                None => ("Play on an AirPlay speaker or TV.", "Choose…"),
            };
            if button(ui, "AirPlay", tr(text), tr(label)) {
                self.choose_airplay(app);
            }
        }
        if !app.using_airplay() {
            self.choose_output(ui, &app.devices, &config.audio);
            let direct = config.audio.output_mode.is_exclusive();
            let text = tr(
                "The sound card receives the exact samples of the song, at its own rate. \
             Equalizer, effects, even volume and transitions are skipped, the volume of \
             the system may not count and the other apps are silent while music plays.",
            );
            if switch(ui, "Bit-perfect", text, direct) {
                self.send(Message::ToggleBitPerfect);
            }
            if direct {
                let (title, text) = verdict(app.path(), app.transport);
                row(ui, title, &text, 0.0, |_, _| ());
            }
        }
        if !cfg!(target_os = "android") {
            let step = config.audio.volume_step;
            let on = (0..STEPS.len())
                .min_by(|a, b| {
                    let far = |index: &usize| (STEPS[*index] - step).abs();
                    far(a).total_cmp(&far(b))
                })
                .unwrap_or(0);
            let text = tr("How much it changes with the wheel and with the + and − keys.");
            if let Some(index) = choice(ui, tr("Volume Step"), text, on, &["1%", "2%", "5%", "10%"])
            {
                self.send(Message::SetVolumeStep(STEPS[index]));
            }
        }
    }

    fn local_settings(&mut self, ui: &mut Ui, app: &App) {
        group(ui, tr("Music on This PC"), |ui| {
            if cfg!(windows) {
                let text = tr("Adds the songs it contains to the library.");
                if button(ui, tr("Music Folders"), text, tr("Add")) {
                    self.send(Message::PickFolder);
                }
            } else {
                let mut folder = app.folder_input.clone();
                let text = tr("Type the path and press Enter.");
                let field = row(ui, tr("Music Folders"), text, 320.0, |ui, width| {
                    ui.add(TextEdit::new(&mut folder).hint(tr("Path")).width(width))
                });
                self.text_editing |= field.focused;
                if field.changed() {
                    self.send(Message::FolderChanged(folder));
                }
                if field.focused && ui.ctx.input.take_key(rust_glass::input::Key::Enter) {
                    self.send(Message::ImportFolder);
                }
            }
            let folders = &app.library.local_folders;
            if !folders.is_empty() {
                let text = folders.join("\n");
                if button(ui, tr("Look for New Songs"), &text, tr("Search")) {
                    self.send(Message::RescanFolders);
                }
            }
            let text = tr("The choice already made when you add a song.");
            let on = usize::from(app.add_only_here);
            let labels = [tr("Everywhere"), tr("Only Here")];
            if let Some(index) = choice(ui, tr("Added Songs"), text, on, &labels) {
                let only_here = EditorMessage::OnlyHere(index == 1);
                self.send(Message::Editor(only_here));
            }
        });
    }

    fn sync_settings(&mut self, ui: &mut Ui, app: &App) {
        if app.services.apple.read().is_none() {
            return;
        }
        group(ui, tr("Sync"), |ui| {
            let status = app.sync_status();
            let text = match status {
                SyncStatus::Updating => tr("Updating…").to_string(),
                SyncStatus::Failing => {
                    tr("Apple Music isn’t answering. Trying again shortly.").to_string()
                }
                SyncStatus::Waiting => tr("Waiting for the first update.").to_string(),
                SyncStatus::Updated(elapsed) => super::account::ago(elapsed),
            };
            let idle = status != SyncStatus::Updating;
            if ui.add_enabled(idle, |ui| {
                button(ui, tr("Apple Music Library"), &text, tr("Update"))
            }) {
                self.send(Message::SyncNow);
            }
            let minutes = app.services.config.lock().library.sync_minutes;
            // A time written by hand shows as the next one offered.
            let on = SYNC_MINUTES.iter().position(|&each| minutes <= each);
            let on = on.unwrap_or(SYNC_MINUTES.len() - 1);
            let labels = SYNC_MINUTES.map(|minutes| match minutes {
                0 => tr("Off").to_string(),
                minutes => fill("{0} min", &[&minutes]),
            });
            let labels = labels.each_ref().map(String::as_str);
            let text = tr("How often to look for songs, albums and favourites changed on other devices. They are also read when the app starts and after a change.");
            if let Some(index) = choice(ui, tr("Update Automatically"), text, on, &labels) {
                self.send(Message::SetSyncMinutes(SYNC_MINUTES[index]));
            }
        });
    }

    fn storage_settings(&mut self, ui: &mut Ui, app: &App) {
        group(ui, tr("Storage and Data"), |ui| {
            let enabled = !app.services.config.lock().library.disable_snapshots;
            let text = tr("Show saved playlists and songs while Apple Music checks for changes. Turning this off clears saved details and keeps downloads.");
            if switch(ui, tr("Remember Library"), text, enabled) {
                self.send(Message::SetLibraryCache(!enabled));
            }
            let covers = app.storage.map(|storage| storage.covers);
            let text = match covers {
                Some(size) => fill(
                    "{0} on disk. They are downloaded again when needed.",
                    &[&format_bytes(size)],
                ),
                None => tr("Measuring the space…").to_string(),
            };
            let can_empty = covers.is_some_and(|size| size > 0);
            if ui.add_enabled(can_empty, |ui| {
                button(ui, tr("Saved Covers"), &text, tr("Empty"))
            }) {
                self.send(Message::ClearCovers);
            }
            let records = app.download_records();
            let size = records.iter().map(|record| record.size_bytes).sum();
            let text = match records.len() {
                0 => tr("No songs downloaded.").to_string(),
                1 => fill("1 song, {0}.", &[&format_bytes(size)]),
                many => fill("{1} songs, {0}.", &[&format_bytes(size), &many]),
            };
            if button(ui, tr("Downloaded Songs"), &text, tr("Open")) {
                self.send(Message::Navigate(Screen::Downloaded));
            }
            use crate::HistoryMode::{Detailed, Off, Plays};
            let modes = [Off, Plays, Detailed];
            let selected = modes
                .iter()
                .position(|m| *m == app.history_mode)
                .unwrap_or(1);
            let text = if app.history_mode == Off {
                tr("New plays won’t be saved here. Sharing settings are unchanged.")
            } else {
                tr("Detailed also saves listening time, songs finished and skips with Next on this PC.")
            };
            let labels = [tr("Off"), tr("Plays"), tr("Detailed")];
            if let Some(index) = choice(ui, tr("Listening History"), text, selected, &labels) {
                self.send(Message::SetHistoryMode(modes[index]));
            }
            if let Some(limit) = keep_history(ui, app.recent.limit()) {
                if limit == crate::HistoryLimit::Forever {
                    self.send(Message::SetHistoryLimit(limit));
                } else {
                    self.confirm = Some(super::Confirm::KeepHistory(limit));
                }
            }
            let text = tr("The plays counted on this PC.");
            if button(ui, tr("History"), text, tr("Clear")) {
                self.confirm = Some(super::Confirm::ClearHistory);
            }
        });
    }

    pub(super) fn draw_diagnostics(&mut self, ui: &mut Ui, app: &App) {
        widgets::page_title(
            ui,
            tr("Audio Diagnostics"),
            Some(tr("Details updated by the playback engine.")),
            app.dark,
        );
        if form::link(ui, tr("Back to Settings")) {
            self.send(Message::Back);
        }
        ui.space(spacing::MD);
        ui.card(|ui| {
            ui.strong(tr("Audio Path"));
            ui.label(&format!("{:#?}", app.path));
            if let Some(stats) = &app.stats {
                ui.separator();
                ui.strong(tr("Live Statistics"));
                ui.label(&format!("{stats:#?}"));
            }
        });
    }
}

/// A figure over its name, in a row of equal ones.
pub(super) fn figures(ui: &mut Ui, values: &[(String, &str)]) {
    let width = ui.available_width();
    let columns = if width < 480.0 { 2 } else { values.len() };
    let gap = 12.0;
    let each = (width - gap * (columns as f32 - 1.0)) / columns as f32;
    let (ink, soft) = (
        colors::label(ui.ctx.theme.dark),
        ui.surface.secondary_color(),
    );
    for line in values.chunks(columns) {
        let area = ui.allocate(vec2(width, 84.0));
        for (index, (value, name)) in line.iter().enumerate() {
            let x = area.min.x + index as f32 * (each + gap);
            let tile = rect(x, area.min.y, each, area.height());
            ui.painter().fill(tile, 18.0, ink.alpha(0.06));
            let at = tile.min + vec2(16.0, 14.0);
            widgets::text(ui, at, value, typography::SUBTITLE + 2.0, Weight::Bold, ink);
            let at = tile.min + vec2(16.0, 52.0);
            widgets::text(ui, at, name, 13.0, Weight::Regular, soft);
        }
    }
}
