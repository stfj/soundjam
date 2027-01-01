//! A short index in the page, never another app sidebar. Narrow windows
//! show just the index or the selected section. The two panes scroll separately.
use super::{group, GlassApp, Page, PAGE};
use crate::lang::{search_fold, tr};
use crate::theme::{colors, spacing};
use crate::{widgets, App, Message};
use rust_glass::input::Key;
use rust_glass::prelude::*;
use rust_glass::widgets::scroll::set_scroll_offset;

const SPLIT: f32 = 840.0;
const GAP: f32 = 28.0;
const NAV: f32 = 270.0;
const TOP: f32 = 76.0;
const INDEX: &str = "settings-index";
const DETAIL: &str = "settings-detail";

impl Page {
    fn symbol(self) -> Icon {
        match self {
            Self::General => Icon::Gear,
            Self::Appearance => Icon::Palette,
            Self::Playback => Icon::Play,
            Self::Quality => Icon::Speaker,
            Self::Effects => Icon::Sliders,
            Self::Immersive => Icon::Layers,
            Self::MiniPlayer => Icon::Window,
            Self::Library => Icon::Download,
            Self::Integrations => Icon::Link,
            Self::Shortcuts => Icon::Keyboard,
            Self::Advanced => Icon::Compose,
            Self::About => Icon::Info,
        }
    }
}

#[derive(Clone, Copy)]
struct Hit {
    page: Page,
    key: Option<&'static str>,
}

impl Hit {
    fn title(self) -> &'static str {
        self.key.map_or_else(|| self.page.title(), tr)
    }
}

// A query is usually unchanged for many frames. Keep just its matches and
// filter the optional controls live, as settings can change in the other pane.
struct Results {
    query: String,
    language: Option<String>,
    matches: Vec<Hit>,
}

fn results(ui: &mut Ui, query: &str, app: &App) -> Vec<Hit> {
    use std::sync::Arc;
    let key = Id::new("preferences-matches");
    let config = app.services.config.lock();
    let cache = ui.ctx.get::<Option<Arc<Results>>>(key);
    let cached = cache
        .filter(|r| r.language == config.ui.language && r.query == query)
        .unwrap_or_else(|| {
            let r = Arc::new(Results {
                query: query.to_owned(),
                language: config.ui.language.clone(),
                matches: find(query),
            });
            ui.ctx.set(key, Some(r.clone()));
            r
        });
    cached
        .matches
        .iter()
        .copied()
        .filter(|hit| hit.available(app, &config))
        .collect()
}

impl Hit {
    fn available(self, app: &App, config: &am_config::Config) -> bool {
        if cfg!(target_os = "android")
            && (self.page == Page::Shortcuts
                || matches!(self.key, Some("Volume Step" | "Open in Full Screen")))
        {
            return false;
        }
        let Some(key) = self.key else { return true };
        match key {
            "Open links in this app" => cfg!(windows),
            "Window Buttons" => !cfg!(any(target_os = "android", target_os = "tvos")),
            "Window Corners" => {
                cfg!(windows) && config.ui.window_buttons != am_config::WindowButtons::System
            }
            "Transparency" => config.ui.design != am_config::DesignStyle::Solid,
            "Fade Length" => config.audio.transition == am_config::Transition::Fade,
            "Mix Length" => config.audio.transition == am_config::Transition::AutoMix,
            "Preamp" | "Equalizer type" | "Make room for peaks" => config.audio.equalizer_on,
            "Preset" => config.audio.equalizer_on && !config.audio.equalizer_expert,
            "Profiles" => config.audio.equalizer_on && config.audio.equalizer_expert,
            "Look for New Songs" => !app.library.local_folders.is_empty(),
            "Only for this song" => app.now.is_some() && !app.on_radio(),
            "Speed and pitch" => !app.on_radio(),
            _ => true,
        }
    }
}

// Rows use the same translation keys as their controls. Search accepts
// translated names as well as the English terms used in help pages.
/// macOS and the phones have no page for a mini player they don't open.
fn offered(page: Page) -> bool {
    page != Page::MiniPlayer || super::super::mini_player::OFFERED
}

fn find(query: &str) -> Vec<Hit> {
    use Page::*;
    let text = search_fold(query.trim());
    if text.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for page in Page::CATEGORIES {
        if !offered(page) {
            continue;
        }
        let title = search_fold(page.title());
        if title.contains(&text) {
            out.push(Hit { page, key: None });
            continue;
        }
        let fields: &[&str] = match page {
            General => &[
                "Language",
                "Resume Where You Left Off",
                "Updates",
                "Keep Running When Closed",
                "Hide When Minimised",
                "Open links in this app",
            ],
            Appearance => &[
                "Theme",
                "App Size",
                "Layout",
                "Player Controls",
                "Design",
                "Transparency",
                "Window Buttons",
                "Window Corners",
                "Square Covers",
                "Queue in Sidebar",
                "Sidebar",
                "Font",
                "Emoji",
            ],
            Playback => &[
                "Song Transitions",
                "Gapless Playback",
                "Fade Length",
                "Mix Length",
                "Song Row Button",
                "Avoid Artist Repeats",
                "Similar Songs",
                "Restart with Previous",
                "Slow Connection",
                "Preload Next Songs",
                "Sleep Timer",
                "Blocked from Stations",
            ],
            Quality => &[
                "Song Format",
                "Audio Output",
                #[cfg(target_os = "macos")]
                "AirPlay",
                "Bit-perfect",
                "Volume Step",
            ],
            Effects => &[
                "Even volume",
                "Equalizer by Genre",
                "Equalizer",
                "Equalizer type",
                "Preamp",
                "Make room for peaks",
                "Preset",
                "Profiles",
                "Effects",
                "Speed and pitch",
                "Reverb",
                "Only for this song",
            ],
            Immersive => &[
                "Player Controls",
                "Open in Full Screen",
                "Background",
                "Clock",
                "Moving Light on the Edges",
                "Queue at the Side",
                "Queue in 3D",
                "Covers in the Middle",
                "Lyrics in the Middle",
            ],
            MiniPlayer => &[
                "Always on Top",
                "Stay Visible on Show Desktop",
                "Artwork Glow Backdrop",
                "Global Hotkey (Ctrl+Shift+M)",
                "Show Lyrics by Default",
                "Show Queue by Default",
                "Layout",
                "Lyrics Style",
                "Backdrop Strength",
                "Window Opacity",
            ],
            Library => &[
                "Music Folders",
                "Look for New Songs",
                "Added Songs",
                "Apple Music Library",
                "Update Automatically",
                "Remember Library",
                "Saved Covers",
                "Downloaded Songs",
                "Listening History",
                "Keep History",
                "History",
            ],
            Integrations => &["Pause Sharing", "Other Devices", "Last.fm", "Discord"],
            Shortcuts => &[
                "Mouse Side Buttons",
                "Mouse Wheel Speed",
                "Double-Click to Play Songs",
                "Keyboard Shortcuts",
                "Previous",
                "Next",
                "Seek 5 Seconds",
                "Volume",
                "Mute",
                #[cfg(windows)]
                "Switch to Mini Player",
                "Shuffle",
                "Repeat",
                "Undo Queue Edit",
                "Redo Queue Edit",
                "Show Current Song",
                "Search",
                "Open Settings",
                "Back",
            ],
            Advanced => &["Audio Diagnostics", "Log File"],
            About => &["Version", "GitHub"],
        };
        for &key in fields {
            if key == "Updates" && !crate::update::enabled() {
                continue;
            }
            let synonyms = match key {
                "Song Format" => "lossless hi-res alac aac dolby atmos format",
                "Audio Output" => "speakers devices dac headphones",
                "Bit-perfect" => "exclusive wasapi",
                "Song Transitions" => "automix crossfade fade transition between songs",
                "Fade Length" => "crossfade duration",
                "Mix Length" => "automix duration medium automatic",
                "Gapless Playback" => "gapless seamless transition silence",
                "Preload Next Songs" => "preload prefetch buffer cache next memory",
                "Equalizer" => "eq bass equaliser filters late night dynamic range compression drc",
                "Preset" => "late night drc",
                "Language" => "english",
                "Remember Library" => "startup cache playlists songs",
                "Apple Music Library" => "sync refresh cloud favorites favourites albums",
                "Update Automatically" => "sync interval refresh minutes favorites favourites albums",
                "Saved Covers" => "storage cache artwork",
                "Listening History" => "privacy plays time count detailed statistics pause local history",
                "Keep History" => "privacy retention delete older plays 30 90 365 days forever",
                "Song Row Button" => "queue play next last track add",
                "Avoid Artist Repeats" => "smart shuffle artist spacing separate albums",
                "Similar Songs" => "autoplay recommendations",
                "Other Devices" => "connect remote control handoff pair phone",
                "Pause Sharing" => "private privacy stop sharing",
                "Open Settings" => "keyboard shortcuts ctrl command",
                "App Size" => "scale zoom dpi",
                "Layout" => "sidebar player bar macos golden interface look",
                "Design" => "glass frosted solid",
                "Square Covers" => "album playlist artwork cover art wide header",
                "Queue in Sidebar" => "up next playing next history side panel dock right",
                "Player Controls" => "player bar buttons icons show hide heart favorite favourite volume effects audio quality next previous shuffle repeat lyrics queue",
                "Sleep Timer" => "sleep stop bedtime",
                "Speed and pitch" => "slowed sped up",
                "Theme" => "auto dark light",
                "Sidebar" => "hide pages tabs menu",
                "Blocked from Stations" => "block hide artist song radio autoplay",
                "Mouse Side Buttons" => "back forward thumb navigation",
                "Undo Queue Edit" => "playing next restore removal move ctrl z cmd z",
                "Redo Queue Edit" => "playing next reapply ctrl shift z cmd shift z",
                "Switch to Mini Player" => "miniplayer small window ctrl shift m",
                "Mouse Wheel Speed" => "scroll scrolling speed sensitivity wheel",
                "Double-Click to Play Songs" => "mouse single double click song track row select playback",
                "Open in Full Screen" => "fullscreen window monitor",
                "Keep Running When Closed" => "system tray close background quit",
                "Hide When Minimised" => "system tray minimize background",
                _ => "",
            };
            let option = match key {
                "Song Transitions" => tr("Crossfade"),
                "Mix Length" => tr("Automatic"),
                _ => "",
            };
            let words = search_fold(&format!("{title} {key} {} {synonyms} {option}", tr(key)));
            if text.split_whitespace().all(|word| words.contains(word)) {
                out.push(Hit {
                    page,
                    key: Some(key),
                });
            }
        }
    }
    out
}

#[derive(Default, Clone, Copy)]
struct Jump {
    label: Option<&'static str>,
    y: Option<f32>,
    until: f64,
}

/// Capture the real row position after wrapping, using the same coordinates
/// as the widget. No height guesses for translated or conditional controls.
pub(in crate::glass) fn target(ui: &mut Ui, label: &str, area: Rect) {
    let id = Id::new("preferences-target");
    let mut jump: Jump = ui.ctx.get(id);
    if jump.label != Some(label) || ui.ctx.time >= jump.until {
        return;
    }
    if jump.y.is_none() {
        jump.y = Some(area.min.y);
        ui.ctx.set(id, jump);
    }
    let tint = ui
        .surface
        .text_color()
        .lerp(crate::song_tone::accent(colors::SYSTEM_BLUE), 0.62);
    let fade = ((jump.until - ui.ctx.time) * 3.).clamp(0., 1.) as f32;
    if fade < 1. {
        ui.ctx.request_repaint();
    } else {
        let delay = (jump.until - ui.ctx.time - 1. / 3.).max(0.);
        ui.ctx
            .request_repaint_after(std::time::Duration::from_secs_f64(delay));
    }
    ui.painter()
        .fill(area.shrink(3.), 14., tint.alpha(0.17 * fade));
}

fn nav_row(ui: &mut Ui, hit: Hit, subtitle: Option<&str>, selected: bool) -> bool {
    let title = hit.title();
    let id = ui.make_id(("setting", hit.page, hit.key));
    let height = if subtitle.is_some() {
        60.0
    } else if ui.ctx.screen.height() < 800.0 && ui.ctx.screen.width() >= 1100.0 {
        36.0
    } else {
        43.0
    };
    let area = ui.allocate(vec2(ui.available_width(), height));
    let r = ui.interact(id, area, Sense::Click);
    if r.focused && r.clicked() {
        // Space activates the row without also toggling playback.
        ui.ctx.input.take_key(Key::Space);
    }
    if let Some(node) = ui.access(id, rust_glass::accessibility::Role::Button, area) {
        match subtitle {
            Some(s) => node.label(format!("{title}, {s}")),
            None => node.label(title),
        };
        if selected {
            node.selected(true);
        }
    }
    ui.focusable(id);
    let ink = ui.surface.text_color();
    let muted = ui.surface.secondary_color();
    // The tint of a filled control can be exactly the same grey as the
    // cover behind this row. Mix in label contrast and give the open page
    // its own checkmark. Hover must never look like a second selection.
    let accent = crate::song_tone::accent(colors::SYSTEM_BLUE);
    if r.hovered {
        ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
    }
    let hover = ui
        .ctx
        .animate_bool(id.with("hover"), r.hovered, Tuning::SNAP);
    let press = ui.ctx.animate_bool(id.with("press"), r.held, Tuning::SNAP);
    let amount = ui.ctx.animate_bool(id.with("on"), selected, Tuning::SNAP);
    let reduce = ui.ctx.theme.reduce_motion;
    let inset = if reduce { 4. } else { 4. + 1.5 * press };
    if selected {
        let wash = ink.lerp(accent, 0.52).alpha(0.13 + 0.08 * amount);
        ui.painter().fill(area.shrink(inset), 13., wash);
    } else if hover > 0. || press > 0. {
        let wash = ink.alpha(0.035 * hover + 0.05 * press);
        ui.painter().fill(area.shrink(inset), 13., wash);
    }
    let middle = area.center().y;
    let left = area.min.x + 46.0;
    let room = (area.width() - 78.0).max(28.0);
    let size = if reduce {
        18.
    } else {
        18. + amount - 1.5 * press
    };
    ui.painter().icon(
        vec2(area.min.x + 24., middle),
        size,
        hit.page.symbol(),
        ink.alpha(0.78 + 0.22 * amount.max(hover)),
    );
    let layout = ui.layout_text(
        title,
        &TextStyle::new(14.5)
            .weight(if selected {
                Weight::Semibold
            } else {
                Weight::Medium
            })
            .truncate(room),
    );
    let top = middle - layout.size.y * 0.5 - if subtitle.is_some() { 8.0 } else { 0.0 };
    ui.painter().text(vec2(left, top), &layout, ink);
    if let Some(hint) = subtitle {
        let note = ui.layout_text(hint, &TextStyle::new(12.5).truncate(room));
        ui.painter().text(vec2(left, middle + 2.), &note, muted);
    }
    let trailing = area.max.x - 18.;
    if selected {
        let size = if reduce { 15. } else { 12. + 3. * amount };
        ui.painter()
            .icon(vec2(trailing, middle), size, Icon::Check, ink);
    } else {
        let x = if reduce {
            trailing
        } else {
            trailing + 1.5 * hover
        };
        ui.painter().icon(
            vec2(x, middle),
            13.,
            Icon::ChevronRight,
            muted.lerp(ink, hover * 0.5),
        );
    }
    ui.focus_ring(id, area.shrink(4.0), 13.0);
    r.clicked()
}

/// A text action needs the foreground tint. The theme's default accent is
/// the background colour for buttons with a white title.
pub(super) fn action(ui: &mut Ui, button: Button<'_>) -> rust_glass::context::Response {
    let saved = ui.ctx.theme.accent;
    let label = ui.surface.text_color();
    let accent = crate::song_tone::accent(colors::SYSTEM_BLUE);
    ui.ctx.theme.accent = label.lerp(accent, 0.64);
    let response = ui.add(button.plain());
    ui.ctx.theme.accent = saved;
    response
}

impl GlassApp {
    pub(in crate::glass) fn settings_page(&mut self, ui: &mut Ui, app: &App, bottom: f32) {
        let route = app.preferences;
        let available = ui.available();
        let split = available.width() >= SPLIT;
        let page = route.page.or(split.then_some(Page::General));
        let index_visible = split || page.is_none();
        let width = available
            .width()
            .min(if split { NAV + GAP + PAGE } else { PAGE });
        let left = available.center().x - width * 0.5;
        let top = available.min.y + spacing::SM;
        // The last line of text and the scrollbar both stop above the player.
        let clearance = (bottom - 20.).max(0.);
        let height = (available.height() - spacing::SM - clearance).max(1.0);
        let nav = if split { NAV.min(width * 0.31) } else { width };
        let key = Id::new("preferences-revision");
        let change = ui.ctx.get::<Option<u64>>(key) != Some(route.revision);
        let query_id = Id::new("preferences-query");
        let mut query = ui.ctx.get::<String>(query_id);
        // Back returns to the previous search. Entering Settings from
        // elsewhere starts with the complete index.
        let focus_search = Id::new("preferences-focus-search");
        if change && (route.fresh || ui.ctx.get::<bool>(focus_search)) {
            query.clear();
            ui.ctx.set(query_id, String::new());
        }
        if change {
            ui.ctx.set(key, Some(route.revision));
            ui.ctx.set_focus(None);
            let label = route.target.map(tr);
            let until = ui.ctx.time + 1.6;
            ui.ctx.set(
                Id::new("preferences-target"),
                Jump {
                    label,
                    until,
                    y: None,
                },
            );
        }
        let depth = if route.page.is_some() { 1.0 } else { 0.0 };
        let shift = if split || ui.ctx.theme.reduce_motion {
            0.0
        } else {
            let progress = ui
                .ctx
                .animate(Id::new("settings-step"), depth, Tuning::SMOOTH);
            (depth - progress).clamp(-1.0, 1.0) * width * 0.32
        };
        let find_key = super::super::take_command(&mut ui.ctx.input, Key::Char('f'));
        if find_key && !index_visible {
            ui.ctx.set(focus_search, true);
            self.send(Message::Navigate(crate::Screen::Settings));
        }
        if index_visible {
            ui.in_rect(
                "settings-index-pane",
                rect(left + shift, top, nav, height),
                |ui| {
                    ui.spacing = 0.;
                    widgets::page_title(ui, tr("Settings"), None, app.dark);
                    let fill = colors::label(app.dark).alpha(0.1);
                    let previous = ui.ctx.get::<bool>(Id::new("settings-typing"));
                    let field = ui.add(
                        TextEdit::new(&mut query)
                            .search()
                            .hint(tr("Search Settings"))
                            .flat(Corner::Capsule, fill)
                            .width(nav),
                    );
                    ui.ctx.access_label(field.id, tr("Search Settings"));
                    if find_key || ui.ctx.get::<bool>(focus_search) {
                        ui.ctx.set_focus(Some(field.id));
                        ui.ctx.set(focus_search, false);
                    }
                    self.text_editing |= field.focused;
                    if field.changed() {
                        ui.ctx.set(query_id, query.clone());
                        set_scroll_offset(ui, INDEX, Vec2::ZERO);
                    }
                    if !query.is_empty()
                        && ui.ctx.input.preedit.is_none()
                        && ui.ctx.input.take_key(Key::Escape)
                    {
                        query.clear();
                        ui.ctx.set(query_id, String::new());
                        set_scroll_offset(ui, INDEX, Vec2::ZERO);
                    }
                    ui.space(spacing::LG);
                    let submitted = (previous || field.focused)
                        && ui.ctx.input.preedit.is_none()
                        && ui.ctx.input.take_key(Key::Enter);
                    ui.ctx.set(Id::new("settings-typing"), field.focused);
                    ScrollArea::new()
                        .id(INDEX)
                        .insets(0., spacing::SM)
                        .fade(14., 18.)
                        .show(ui, |ui| {
                            ui.spacing = 0.;
                            if !query.trim().is_empty() {
                                let hits = results(ui, &query, app);
                                if hits.is_empty() {
                                    ui.secondary(tr("No matching settings"));
                                }
                                group(ui, "", |ui| {
                                    for (n, hit) in hits.into_iter().enumerate() {
                                        let subtitle = hit.key.map(|_| hit.page.title());
                                        let active = split
                                            && page == Some(hit.page)
                                            && route.target == hit.key;
                                        if nav_row(ui, hit, subtitle, active)
                                            || (n == 0 && submitted)
                                        {
                                            self.send(Message::OpenSettings(hit.page, hit.key));
                                        }
                                    }
                                });
                            } else {
                                let pages: Vec<Page> = Page::CATEGORIES
                                    .into_iter()
                                    .filter(|p| offered(*p))
                                    .collect();
                                let pages = &pages;
                                for (n, section) in [&pages[..5], &pages[5..8], &pages[8..]]
                                    .into_iter()
                                    .enumerate()
                                {
                                    ui.scope_id(ui.make_id(("preferences-section", n)), |ui| {
                                        ui.spacing = 0.;
                                        group(ui, "", |ui| {
                                            for &entry in section {
                                                if cfg!(target_os = "android")
                                                    && entry == Page::Shortcuts
                                                {
                                                    continue;
                                                }
                                                let hit = Hit {
                                                    page: entry,
                                                    key: None,
                                                };
                                                if nav_row(
                                                    ui,
                                                    hit,
                                                    None,
                                                    split && page == Some(entry),
                                                ) {
                                                    self.send(Message::OpenSettings(entry, None));
                                                }
                                            }
                                        });
                                    });
                                }
                            }
                        });
                },
            );
        }
        let Some(page) = page else { return };
        let offset = if split { nav + GAP } else { 0. };
        // Animate just the incoming detail. The previous controls never
        // linger behind it or receive input, even on rapid navigation.
        let entrance = if split && !ui.ctx.theme.reduce_motion {
            let dest = route.revision as f32;
            let shown = ui
                .ctx
                .animate(Id::new("settings-entrance"), dest, Tuning::SNAP);
            (dest - shown).clamp(0., 1.)
        } else {
            0.
        };
        let box_area = rect(
            left + offset + shift + entrance * 10.,
            top,
            width - offset,
            height,
        );
        ui.in_rect(("settings-page", page), box_area, |ui| {
            ui.spacing = 0.;
            ui.opacity *= 1. - 0.44 * entrance;
            let header = ui.allocate(vec2(ui.available_width(), TOP));
            let mut x = header.min.x;
            if !split {
                ui.in_rect("back", rect(x, header.min.y + 3., 40., 44.), |ui| {
                    let id = action(ui, Button::icon_only(Icon::ChevronLeft));
                    ui.ctx.access_label(id.id, tr("Back"));
                    if id.clicked() {
                        self.send(Message::Back);
                    }
                });
                x += 46.;
            }
            // This page has a Back button but no trailing account button.
            // A longer translation can use two lines in the existing header.
            let room = (header.max.x - x).max(40.);
            let style = TextStyle::new(if split { 27. } else { 23. }).weight(Weight::Bold);
            let mut title = ui.layout_text(page.title(), &style.wrap(room));
            if title.size.y > TOP - spacing::SM || title.size.x > room {
                title = ui.layout_text(page.title(), &style.truncate(room));
            }
            let at = vec2(x, header.min.y + (25. - title.size.y * 0.5).max(0.));
            let bounds = Rect::from_min_size(at, title.size);
            if let Some(node) = ui.access(
                ui.make_id("section-title"),
                rust_glass::accessibility::Role::Heading,
                bounds,
            ) {
                node.label(page.title());
            }
            let ink = ui.surface.text_color();
            ui.painter().text(at, &title, ink);
            let jump_id = Id::new("preferences-target");
            if change {
                set_scroll_offset(ui, DETAIL, Vec2::ZERO);
            }
            let start = ui.next_pos().y;
            ScrollArea::new()
                .id(DETAIL)
                .insets(0., spacing::SM)
                .fade(16., 24.)
                .show(ui, |ui| {
                    ui.spacing = 0.;
                    self.settings_content(ui, app, page);
                });
            if change {
                let jump: Jump = ui.ctx.get(jump_id);
                if let Some(y) = jump.y {
                    set_scroll_offset(ui, DETAIL, vec2(0., (y - start - 16.).max(0.)));
                    ui.ctx.request_repaint();
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_accepts_translated_names_and_english_terms() {
        crate::lang::tests::only_here("it");
        for term in ["lingua", "Language"] {
            let hits = find(term);
            assert!(hits
                .iter()
                .any(|hit| hit.page == Page::General && hit.key == Some("Language")));
        }
        assert!(find("lossless")
            .iter()
            .any(|hit| hit.key == Some("Song Format")));
        assert!(find("automix")
            .iter()
            .any(|hit| hit.key == Some("Song Transitions")));
        assert!(find("gapless")
            .iter()
            .any(|hit| hit.page == Page::Playback && hit.key == Some("Gapless Playback")));
        assert!(find("preload")
            .iter()
            .any(|hit| hit.page == Page::Playback && hit.key == Some("Preload Next Songs")));
        assert!(find("late night")
            .iter()
            .any(|hit| hit.page == Page::Effects && hit.key == Some("Equalizer")));
        assert!(find("late night")
            .iter()
            .any(|hit| hit.page == Page::Effects && hit.key == Some("Preset")));
        for (term, page, key) in [
            ("tasti laterali", Page::Shortcuts, "Mouse Side Buttons"),
            ("mouse back", Page::Shortcuts, "Mouse Side Buttons"),
            ("undo queue", Page::Shortcuts, "Undo Queue Edit"),
            ("redo queue", Page::Shortcuts, "Redo Queue Edit"),
            ("scroll speed", Page::Shortcuts, "Mouse Wheel Speed"),
            (
                "double click",
                Page::Shortcuts,
                "Double-Click to Play Songs",
            ),
            ("ricorda libreria", Page::Library, "Remember Library"),
            ("playlist cache", Page::Library, "Remember Library"),
            ("retention", Page::Library, "Keep History"),
            ("smart shuffle", Page::Playback, "Avoid Artist Repeats"),
            (
                "transition between songs",
                Page::Playback,
                "Song Transitions",
            ),
            ("dissolvenza", Page::Playback, "Song Transitions"),
            ("automix length", Page::Playback, "Mix Length"),
            ("automatica", Page::Playback, "Mix Length"),
            ("crossfade duration", Page::Playback, "Fade Length"),
            ("sync", Page::Library, "Update Automatically"),
            ("scorciatoie", Page::Shortcuts, "Keyboard Shortcuts"),
            ("schermo intero", Page::Immersive, "Open in Full Screen"),
            ("fullscreen", Page::Immersive, "Open in Full Screen"),
            ("album artwork", Page::Appearance, "Square Covers"),
            ("side panel", Page::Appearance, "Queue in Sidebar"),
            ("barra laterale", Page::Appearance, "Sidebar"),
            ("hide pages", Page::Appearance, "Sidebar"),
            ("tray", Page::General, "Keep Running When Closed"),
            ("minimize tray", Page::General, "Hide When Minimised"),
        ] {
            let hits = find(term);
            let found = |hit: &Hit| hit.page == page && hit.key == Some(key);
            assert!(hits.iter().any(found), "{term}");
        }
        assert!(find("  ").is_empty());
    }

    #[test]
    fn turkish_search_handles_dotted_and_dotless_i() {
        crate::lang::tests::only_here("tr-TR");
        for (term, key) in [
            ("indirilen şarkılar", "Downloaded Songs"),
            ("İNDİRİLEN ŞARKILAR", "Downloaded Songs"),
            ("yazi tipi", "Font"),
            ("YAZI TİPİ", "Font"),
            ("ISOLATED", "unused"),
        ] {
            if key == "unused" {
                assert!(find(term).is_empty());
            } else {
                assert!(find(term).iter().any(|hit| hit.key == Some(key)), "{term}");
            }
        }
    }

    #[tokio::test]
    #[ignore = "requires a GPU; checks the actual Settings rows"]
    async fn search_reaches_the_shortcut_list_and_library_cache_switch() {
        use crate::glass::preview_tests::{preview_app, services};
        use crate::glass::AppTrait;
        use rust_glass::headless::Headless;
        let services = services().await;
        for width in [390, 1280] {
            let mut app = preview_app(services.clone());
            let mut host = Headless::new(width, 844, 1.0).unwrap();
            app.setup(&mut host.ctx);
            for (page, key) in [
                (Page::Shortcuts, "Keyboard Shortcuts"),
                (Page::Library, "Remember Library"),
                (Page::Appearance, "Sidebar"),
            ] {
                assert!(find(key)
                    .iter()
                    .any(|hit| hit.page == page && hit.key == Some(key)));
                drop(app.app.lock().open_settings(Some(page), Some(key)));
                host.settle(&mut app, 0.45);
                let jump: Jump = host.ctx.get(Id::new("preferences-target"));
                assert_eq!(jump.label, Some(tr(key)));
                assert!(jump.y.is_some(), "no destination for {key} at {width}");
            }
        }
        services.engine.shutdown();
    }

    #[tokio::test]
    async fn cached_hits_follow_changes_in_the_detail_pane() {
        let (app, _) = App::new(crate::glass::preview_tests::services().await);
        let mut config = app.config();
        let transparency = find("transparency")[0];
        config.ui.design = am_config::DesignStyle::Frosted;
        assert!(transparency.available(&app, &config));
        config.ui.design = am_config::DesignStyle::Solid;
        assert!(!transparency.available(&app, &config));

        let preset = find("preset")[0];
        let profiles = find("profiles")[0];
        assert!(!preset.available(&app, &config));
        config.audio.equalizer_on = true;
        assert!(preset.available(&app, &config));
        assert!(!profiles.available(&app, &config));
        config.audio.equalizer_expert = true;
        assert!(!preset.available(&app, &config));
        assert!(profiles.available(&app, &config));
        app.services.engine.shutdown();
    }
}
