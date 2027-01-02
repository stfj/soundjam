//! A suggestion stays separate from the editable playlist until the user accepts it.
use super::GlassApp;
use crate::{
    playlist_assistant::{Action, Mode, Preview, Provider, MAX_SELECTED},
    widgets, App, Message,
};
use rust_glass::prelude::*;

fn note(ui: &mut Ui, text: &str) {
    ui.styled_text(
        text,
        TextStyle::new(13.).wrap(ui.available_width()),
        ui.surface.secondary_color(),
    );
}

fn mode_title(mode: Mode) -> &'static str {
    match mode {
        Mode::Include => "Keep selected",
        Mode::Inspire => "Inspiration only",
        Mode::Order => "Reorder only",
    }
}

impl GlassApp {
    fn assist(&self, action: Action) {
        self.send(Message::PlaylistAssistant(Box::new(action)));
    }
    pub(super) fn open_assistant(&self, tracks: Vec<am_core::Track>) {
        self.assist(Action::Open(tracks));
    }

    pub(super) fn draw_assistant(&mut self, ui: &mut Ui, app: &App) {
        let state = &app.playlist_assistant;
        if !state.open {
            if ui
                .add(Button::new("Create with Claude…").icon(Icon::Compose))
                .clicked()
            {
                self.open_assistant(vec![]);
            }
            return;
        }
        let width = ui.available_width();
        let ink = ui.surface.text_color();
        let tracks = &app.new_playlist.songs;
        let n = tracks.len();
        ui.horizontal(|ui| {
            ui.styled_text(
                "Describe a playlist",
                TextStyle::new(19.).weight(Weight::Bold),
                ink,
            );
            if ui.add(Button::new("Close").plain()).clicked() {
                self.assist(Action::Close);
            }
        });
        ui.space(6.);
        let mut prompt = state.prompt.clone();
        let field = ui.add(
            TextEdit::new(&mut prompt)
                .hint("A late-night drive that starts slow and builds to disco")
                .rows(3)
                .flat(Corner::Radius(12.), ink.alpha(0.08))
                .width(width),
        );
        ui.ctx
            .access_label(field.id, "Playlist description for Claude");
        self.text_editing |= field.focused;
        if field.changed() {
            self.assist(Action::Prompt(prompt));
        }
        ui.space(4.);
        ui.horizontal(|ui| {
            if cfg!(any(target_os = "macos", target_os = "linux")) {
                let providers = [
                    (Provider::Cli, "Claude Code"),
                    (Provider::Api, "Claude API"),
                ];
                let label = if state.provider == Provider::Cli {
                    "Claude Code"
                } else {
                    "Claude API"
                };
                MenuButton::new(label)
                    .chevron()
                    .menu_width(210.)
                    .show(ui, |ui| {
                        for (provider, name) in providers {
                            if ui
                                .add(MenuItem::new(name).checked(provider == state.provider))
                                .clicked()
                            {
                                self.assist(Action::Choose(provider));
                            }
                        }
                    });
            }
            if n > 0 {
                MenuButton::new(mode_title(state.mode))
                    .chevron()
                    .menu_width(200.)
                    .show(ui, |ui| {
                        for mode in [Mode::Include, Mode::Inspire, Mode::Order] {
                            if ui
                                .add(MenuItem::new(mode_title(mode)).checked(mode == state.mode))
                                .clicked()
                            {
                                self.assist(Action::Mode(mode));
                            }
                        }
                    });
            }
        });
        match state.provider {
            Provider::Cli => note(ui, "Uses your local Claude Code login and plan allowance."),
            Provider::Api => {
                let mut key = state.key.clone();
                let field = ui.add(
                    TextEdit::new(&mut key.0)
                        .password()
                        .hint("Anthropic API key")
                        .width(width),
                );
                ui.ctx.access_label(field.id, "Anthropic API key");
                self.text_editing |= field.focused;
                if field.changed() {
                    self.assist(Action::Key(key));
                }
                note(ui, "Separate API charges apply. Enter a key for this request or leave blank to use ANTHROPIC_API_KEY.");
            }
        }
        if n == 0 {
            note(ui, "Claude receives your description. Choose songs below to include them in your request.");
        } else {
            let titles = tracks
                .iter()
                .take(3)
                .map(|t| t.title.as_str())
                .collect::<Vec<_>>()
                .join("  ·  ");
            let more = if n > 3 {
                format!("  +{}", n - 3)
            } else {
                String::new()
            };
            let selected =
                widgets::fitted(&format!("{n} selected   ·   {titles}{more}"), width, 14.);
            ui.styled_text(&selected, TextStyle::new(14.).weight(Weight::Medium), ink);
            note(ui, "Claude receives your description and the title, artist, album, genre and duration of each selected song.");
            match state.mode {
                Mode::Inspire => note(
                    ui,
                    "Using the draft will replace your selection with new songs.",
                ),
                Mode::Order if n < 2 => note(ui, "Select at least two songs to reorder them."),
                _ => {}
            }
        }
        if state.mode != Mode::Order {
            note(
                ui,
                if app.services.apple.read().is_some() {
                    "Soundjam checks your library first, then searches Apple Music for new suggestions."
                } else {
                    "Only songs in your library can be matched while Apple Music is disconnected."
                },
            );
        }
        if n > MAX_SELECTED {
            note(
                ui,
                &format!("Reduce your selection to {MAX_SELECTED} songs or fewer."),
            );
        }
        ui.space(5.);
        if let Some(status) = state.progress {
            ui.horizontal(|ui| {
                ui.label(status);
                if ui.add(Button::new("Cancel")).clicked() {
                    self.assist(Action::Cancel);
                }
            });
        } else {
            let ready = !state.prompt.trim().is_empty()
                && n <= MAX_SELECTED
                && (state.mode != Mode::Order || n >= 2);
            let again = state.preview.is_some();
            ui.horizontal(|ui| {
                if let Some(p) = state.preview.as_ref().filter(|p| !p.tracks.is_empty()) {
                    let count = p.tracks.len();
                    let songs = if count == 1 {
                        "1 song".to_string()
                    } else {
                        format!("{count} songs")
                    };
                    if ui
                        .add(Button::new(&format!("Use Draft  ·  {songs}")).prominent())
                        .clicked()
                    {
                        self.assist(Action::Apply);
                    }
                }
                ui.add_enabled(ready, |ui| {
                    let button = if again {
                        Button::new("Try Again")
                    } else {
                        Button::new("Generate Draft").prominent()
                    };
                    if ui.add(button).clicked() {
                        self.assist(Action::Generate);
                    }
                });
            });
        }
        if let Some(reason) = &state.error {
            note(ui, reason);
        }
        if let Some(preview) = &state.preview {
            self.playlist_preview(ui, app, preview);
        }
    }

    fn playlist_preview(&self, ui: &mut Ui, app: &App, preview: &Preview) {
        ui.space(10.);
        let width = ui.available_width();
        let ink = ui.surface.text_color();
        let soft = ui.surface.secondary_color();
        let top = ui.next_pos();
        ui.styled_text(
            &preview.name,
            TextStyle::new(18.).weight(Weight::Bold).wrap(width),
            ink,
        );
        note(ui, &preview.description);
        let count = preview.tracks.len();
        if count > 0 {
            let area = rect(top.x, top.y, width, ui.next_pos().y - top.y);
            let hit = ui.interact(ui.make_id("draft-title"), area, Sense::Hover);
            self.share_context(ui, &hit, || {
                use crate::friends::{Action, Kind, Music};
                Action::Share(Music::collection(
                    Kind::Playlist,
                    &preview.name,
                    "",
                    None,
                    &preview.tracks,
                ))
            });
            let height = (count.min(5) as f32) * 46.;
            ScrollArea::new()
                .id("playlist-preview")
                .height(height)
                .show(ui, |ui| {
                    ui.spacing = 0.;
                    for (i, t) in preview.tracks.iter().enumerate() {
                        let area = ui.allocate(vec2(ui.available_width(), 46.));
                        if !area.intersects(&ui.clip) {
                            continue;
                        }
                        let hit = ui.interact(ui.make_id(("draft-track", i)), area, Sense::Hover);
                        self.share_context(ui, &hit, || {
                            crate::friends::Action::Share(crate::friends::Music::song(t))
                        });
                        let at = area.min;
                        widgets::text(
                            ui,
                            at + vec2(2., 15.),
                            &(i + 1).to_string(),
                            13.,
                            Weight::Medium,
                            soft,
                        );
                        widgets::cover(
                            ui,
                            rect(at.x + 28., at.y + 5., 36., 36.),
                            self.artwork(t.artwork.as_ref()),
                            6.,
                            app.dark,
                        );
                        let room = (area.width() - 88.).max(20.);
                        let title = widgets::fitted(&t.title, room, 14.);
                        widgets::text(ui, at + vec2(74., 5.), &title, 14., Weight::Medium, ink);
                        self.song_credits(
                            ui,
                            hit.id,
                            rect(at.x + 74., at.y + 24., room, 18.),
                            t,
                            13.,
                            soft,
                        );
                    }
                });
        } else {
            note(
                ui,
                "No matches found. Try a different request or connect Apple Music.",
            );
        }
        if !preview.skipped.is_empty() {
            let label = format!("{} unmatched", preview.skipped.len());
            MenuButton::new(&label)
                .chevron()
                .menu_width(width.min(420.))
                .show(ui, |ui| {
                    ScrollArea::new()
                        .id("playlist-unmatched")
                        .max_height(220.)
                        .show(ui, |ui| {
                            for name in &preview.skipped {
                                note(ui, name);
                            }
                        });
                });
        }
        if count > 0 {
            note(ui, "Review and edit the playlist before saving.");
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::glass::preview_tests::{preview_app, save_preview, services, track};
    use crate::playlist_assistant::{Preview, Provider};
    use rust_glass::headless::Headless;
    use rust_glass::prelude::*;
    #[tokio::test]
    #[ignore = "requires a GPU, uses synthetic songs and no Claude requests"]
    async fn playlist_assistant_preview() {
        let services = services().await;
        for (w, h) in [(1180, 940), (390, 844)] {
            let mut app = preview_app(services.clone());
            let mut host = Headless::new(w, h, 1.).unwrap();
            host.ctx.set_accessibility(true);
            app.setup(&mut host.ctx);
            for page in ["closed", "preview", "api"] {
                {
                    let mut state = app.app.lock();
                    state.screen = crate::Screen::NewPlaylist;
                    state.dark = w > 400;
                    state.new_playlist.songs = vec![track(2), track(1)];
                    let s = &mut state.playlist_assistant;
                    s.open = page != "closed";
                    if page == "preview" {
                        s.prompt =
                            "Make a four-song mix for a late drive. End with Blue Hour.".into();
                        s.preview = Some(Preview {
                            name: "Headlights at Dusk".into(),
                            description: "A soft electronic pulse that fades into the evening."
                                .into(),
                            tracks: vec![track(0), track(2), track(3), track(1)],
                            skipped: vec!["Turning Tides — Example".into()],
                        });
                    }
                    if page == "api" {
                        s.provider = Provider::Api;
                        s.prompt.clear();
                        s.preview = None;
                    }
                }
                host.settle(&mut app, 0.45);
                save_preview(&host, w, h, &format!("assistant-{w}-{page}"));
            }
        }
    }
}
