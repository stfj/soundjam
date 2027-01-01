//! The page that creates a playlist: its name, where it lives and its first songs.

use crate::lang::{fill, tr};
use rust_glass::prelude::*;

use super::{form, GlassApp};
use crate::collections::NewPlaylistMessage as Change;
use crate::theme::spacing;
use crate::{widgets, App, CoverMessage, Message};

const COVER: f32 = 216.0;
/// Width from which the cover stands beside the fields.
const BESIDE: f32 = 560.0;
const CHOICES: usize = 30;

impl GlassApp {
    pub(super) fn draw_new_playlist(&mut self, ui: &mut Ui, app: &App) {
        widgets::page_title(ui, tr("Create Playlist"), None, app.dark);
        let width = ui.available_width().min(super::settings::PAGE);
        ui.vertical(width, |ui| {
            self.draw_assistant(ui, app);
            ui.space(spacing::XL);
            let beside = width >= BESIDE;
            let share = if beside {
                (COVER + 10.0) / (width - COVER - 10.0 - form::GAP)
            } else {
                1.0
            };
            if beside {
                form::columns(ui, "new-playlist", &[share, 1.0], |ui, column| {
                    if column == 0 {
                        self.new_cover(ui, app);
                    } else {
                        self.new_fields(ui, app);
                    }
                });
            } else {
                self.new_cover(ui, app);
                ui.space(spacing::MD);
                self.new_fields(ui, app);
            }
            ui.space(spacing::XL);
            self.new_songs(ui, app);
        });
    }

    /// The picture of the playlist: the chosen one, or the covers of its songs.
    fn new_cover(&mut self, ui: &mut Ui, app: &App) {
        let area = ui.allocate(vec2(COVER, COVER));
        let chosen = crate::track_edits::chosen_artwork(&app.new_playlist.cover);
        let covers = if chosen.is_some() {
            self.large_artwork(chosen.as_ref()).into_iter().collect()
        } else {
            self.playlist_images(app)
        };
        if form::cover_of(ui, area, &covers, app.dark) {
            self.send(Message::PlaylistCover(CoverMessage::Browse));
        }
        if form::link(ui, tr("Paste from clipboard")) {
            self.send(Message::PlaylistCover(CoverMessage::Paste));
        }
        if chosen.is_some() && form::link(ui, tr("Remove cover")) {
            self.send(Message::PlaylistCover(CoverMessage::Remove));
        }
    }

    fn playlist_images(&self, app: &App) -> Vec<ImageId> {
        // Limit the requests before looking in the image cache. Otherwise an
        // empty cache starts a download for every album in a saved queue.
        let mut seen = std::collections::HashSet::new();
        app.new_playlist
            .songs
            .iter()
            .filter_map(|song| song.artwork.as_ref())
            .filter(|art| {
                seen.insert(crate::artwork_cache_key(
                    &art.sized(crate::ARTWORK_THUMBNAIL_SIZE),
                ))
            })
            .take(4)
            .filter_map(|art| self.artwork(Some(art)))
            .collect()
    }

    fn new_fields(&mut self, ui: &mut Ui, app: &App) {
        let form = &app.new_playlist;
        let mut name = form.name.clone();
        let field = form::field(ui, tr("Name"), &mut name, tr("My Playlist"));
        self.text_editing |= field.focused;
        let submitted = field.focused && ui.ctx.input.take_key(rust_glass::input::Key::Enter);
        if name != form.name {
            self.send(Message::NewPlaylist(Change::Name(name.clone())));
        }
        let mut text = form.description.clone();
        let field = form::field(ui, tr("Description"), &mut text, tr("Optional"));
        self.text_editing |= field.focused;
        if text != form.description {
            self.send(Message::NewPlaylist(Change::Description(text)));
        }
        let connected = app.services.apple.read().is_some();
        if connected {
            form::columns(ui, "new-place", &[1.0, 1.0], |ui, column| {
                let only_here = column == 1;
                let (icon, title, text) = if only_here {
                    (
                        Icon::Window,
                        tr("Only on This PC"),
                        tr("Doesn’t go to Apple Music"),
                    )
                } else {
                    (Icon::Share, tr("All Devices"), tr("On Apple Music"))
                };
                if form::option(ui, icon, title, text, form.only_here == only_here) {
                    self.send(Message::NewPlaylist(Change::OnlyHere(only_here)));
                }
            });
        }
        let shared = connected && !form.only_here;
        let folder = app
            .playlist_folders
            .iter()
            .find(|folder| shared && form.folder.as_ref() == Some(&folder.id));
        if let Some(folder) = folder {
            ui.secondary(&fill("Inside “{0}”", &[&folder.name]));
            if form::link(ui, tr("No Folder")) {
                self.send(Message::NewPlaylist(Change::Folder(None)));
            }
        }
        let count = if shared {
            form.songs
                .iter()
                .filter(|s| app.can_travel(s.id.as_str()))
                .count()
        } else {
            form.songs.len()
        };
        if count < form.songs.len() {
            ui.secondary(tr(
                "Choose Only on This PC to include local songs that haven’t been uploaded.",
            ));
        }
        let ready = !name.trim().is_empty();
        ui.add_enabled(ready, |ui| {
            let label = match count {
                0 => tr("Create Playlist").to_string(),
                1 => tr("Create with 1 Song").to_string(),
                many => fill("Create with {0} Songs", &[&many]),
            };
            let width = ui.available_width().min(260.0);
            let pressed = widgets::solid_button(ui, &label, Icon::Plus, width).clicked();
            if ready && (pressed || submitted) {
                self.send(Message::CreatePlaylist);
            }
        });
    }

    /// Songs to put in it right away.
    fn new_songs(&mut self, ui: &mut Ui, app: &App) {
        widgets::section_title(ui, tr("Add Some Songs"), app.dark);
        let mut search = app.new_playlist.search.clone();
        let field = form::field(ui, "", &mut search, tr("Search your songs"));
        self.text_editing |= field.focused;
        if search != app.new_playlist.search {
            self.send(Message::NewPlaylist(Change::Search(search)));
        }
        ui.space(spacing::SM);
        let choices = app.new_playlist_choices(CHOICES);
        if choices.is_empty() {
            ui.secondary(tr("No songs found in your music."));
        }
        ui.spacing = 0.0;
        let selected: std::collections::HashSet<_> = app
            .new_playlist
            .songs
            .iter()
            .map(|song| song.id.as_str())
            .collect();
        for track in choices {
            let chosen = selected.contains(track.id.as_str());
            let response = self.song_line(ui, track, |ui, area| {
                let center = vec2(area.max.x - 14.0, area.center().y);
                let disc = Rect::from_center_size(center, vec2(28.0, 28.0));
                let ink = ui.surface.text_color();
                if chosen {
                    let fill = ui.ctx.theme.accent;
                    ui.painter().fill(disc, Corner::Capsule, fill);
                    ui.painter().icon(center, 15.0, Icon::Check, Color::WHITE);
                } else {
                    ui.painter().fill(disc, Corner::Capsule, ink.alpha(0.1));
                    ui.painter().icon(center, 15.0, Icon::Plus, ink);
                }
            });
            self.share_context(ui, &response, || {
                crate::friends::Action::Share(crate::friends::Music::song(track))
            });
            if response.clicked() {
                let toggle = Change::Toggle(Box::new(track.clone()));
                self.send(Message::NewPlaylist(toggle));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn preview_requests_only_four_distinct_artworks_even_for_a_large_queue() {
        let services = crate::glass::preview_tests::services().await;
        let ui = crate::glass::preview_tests::preview_app(services.clone());
        let mut app = ui.app.lock();
        let mut song = app.now.clone().unwrap();
        song.artwork = None;
        app.new_playlist.songs.push(song.clone());
        for i in 0..1851 {
            song.artwork = Some(am_core::Artwork {
                url_template: format!("preview://album/{}", i / 2),
                width: None,
                height: None,
            });
            app.new_playlist.songs.push(song.clone());
        }
        assert!(ui.playlist_images(&app).is_empty());
        assert_eq!(ui.artwork_requested.borrow().len(), 4);
        services.engine.shutdown();
    }
}
