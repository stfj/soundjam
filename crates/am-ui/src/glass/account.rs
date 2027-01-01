//! The page of the account: who it is, what they listen to, and the way out.

use crate::lang::{fill, tr};
use rust_glass::prelude::*;

use super::playlists::track_count;
use super::settings::{button, choice, figures, group, page, row};
use super::{Confirm, GlassApp};
use crate::theme::{colors, spacing};
use crate::{widgets, App, Message};

mod week;

const PICTURE: f32 = 112.0;
const SUBSCRIPTION: &str = "https://apps.apple.com/account/subscriptions";
const APPLE_ACCOUNT: &str = "https://account.apple.com";

fn play_count(plays: i64) -> String {
    match plays {
        1 => tr("1 play").to_string(),
        _ => fill("{0} plays", &[&plays]),
    }
}

/// Name of the country of a store, or its code for the less common ones.
fn country(code: &str) -> String {
    let name = match code {
        "it" => tr("Italy"),
        "us" => tr("United States"),
        "gb" => tr("United Kingdom"),
        "fr" => tr("France"),
        "de" => tr("Germany"),
        "es" => tr("Spain"),
        "ch" => tr("Switzerland"),
        "at" => tr("Austria"),
        "be" => tr("Belgium"),
        "nl" => tr("Netherlands"),
        "pt" => tr("Portugal"),
        "pl" => tr("Poland"),
        "ro" => tr("Romania"),
        "ua" => tr("Ukraine"),
        "ca" => tr("Canada"),
        "br" => tr("Brazil"),
        "jp" => tr("Japan"),
        _ => return code.to_uppercase(),
    };
    name.to_string()
}

/// How long ago something was done.
pub(super) fn ago(elapsed: std::time::Duration) -> String {
    match elapsed.as_secs() / 60 {
        0 => tr("Updated just now").to_string(),
        1 => tr("Updated a minute ago").to_string(),
        minutes @ 2..=59 => fill("Updated {0} minutes ago", &[&minutes]),
        minutes if minutes < 120 => tr("Updated an hour ago").to_string(),
        minutes => fill("Updated {0} hours ago", &[&(minutes / 60)]),
    }
}

impl GlassApp {
    pub(super) fn draw_account(&mut self, ui: &mut Ui, app: &App) {
        if !app.services.apple.read().is_some() {
            // Seen only while the welcome slides over this page or away.
            widgets::page_title(ui, tr("Account"), None, app.dark);
            ui.label(tr(
                "Sign in to search and listen to the Apple Music catalogue.",
            ));
            return;
        }
        page(ui, |ui| {
            self.account_card(ui, app);
            ui.space(spacing::XL);
            // The sidebar of a wide window has them.
            if ui.ctx.screen.width() < 900.0 {
                group(ui, "", |ui| {
                    if button(ui, tr("Settings"), "", tr("Open")) {
                        self.send(Message::Navigate(crate::Screen::Settings));
                    }
                });
            }
            if app.web_only() {
                group(ui, tr("Web access (temporary)"), |ui| {
                    let text = tr("No lossless, live sync between devices or uploads.");
                    if button(
                        ui,
                        tr("Sign in with your Apple Account"),
                        text,
                        tr("Sign In"),
                    ) {
                        self.send(Message::DisconnectAccount);
                    }
                });
            }
            let count = |count: usize| count.to_string();
            let playlists = app.playlists.len() + app.visible_local_playlists().count();
            let plays = app.listening.as_ref().map(|views| views[0].plays);
            figures(
                ui,
                &[
                    (count(app.library.tracks.len()), tr("Songs")),
                    (count(playlists), tr("Playlists")),
                    (count(app.favourites.len()), tr("Favourites")),
                    (
                        plays.map_or("–".into(), |n| n.to_string()),
                        tr("Plays Here"),
                    ),
                ],
            );
            ui.space(spacing::XL);
            if let Some(week) = app.listening_week.as_deref() {
                self.listening_week(ui, app, week);
            }
            self.most_played(ui, app);
            group(ui, tr("Library"), |ui| {
                let text = match app.last_account_sync {
                    _ if app.account_sync_running => tr("Updating…").to_string(),
                    Some(at) => ago(at.elapsed()),
                    None => tr("Waiting for the first update.").to_string(),
                };
                if button(ui, tr("Apple Music Library"), &text, tr("Update"))
                    && !app.account_sync_running
                {
                    self.send(Message::SyncAccount);
                    self.send(Message::LoadPlaylists);
                }
            });
            group(ui, "Music Service", |ui| {
                if button(
                    ui,
                    "Spotify",
                    "Use Spotify Connect instead of Apple Music.",
                    "Switch…",
                ) {
                    self.send(crate::spotify::Action::Choose.message());
                }
            });
            group(ui, "Apple", |ui| {
                let text = tr("Plan, renewal and payments, on Apple’s website.");
                if button(ui, tr("Subscription"), text, tr("Manage")) {
                    self.send(Message::OpenLink(SUBSCRIPTION.into()));
                }
                let text = tr("Personal details, password and devices.");
                if button(ui, tr("Apple Account"), text, tr("Open")) {
                    self.send(Message::OpenLink(APPLE_ACCOUNT.into()));
                }
                let text = tr("The music on this PC stays here.");
                let leave = row(ui, tr("Sign Out on This PC"), text, 130.0, |ui, width| {
                    let button = Button::new(tr("Sign Out"))
                        .tinted(colors::DANGER)
                        .width(width);
                    ui.add(button).clicked()
                });
                if leave {
                    self.confirm = Some(Confirm::SignOut);
                }
            });
        });
    }

    /// The picture, the name and the state of the subscription.
    fn account_card(&mut self, ui: &mut Ui, app: &App) {
        let width = ui.available_width();
        let picture = if width < 400.0 { 72.0 } else { PICTURE };
        let area = ui.allocate(vec2(width, picture));
        let place = Rect::from_min_size(area.min, vec2(picture, picture));
        let (ink, soft) = (colors::label(app.dark), colors::secondary(app.dark));
        if let Some(image) = self.artwork(app.avatar()) {
            widgets::cover(ui, place, Some(image), PICTURE * 0.5, app.dark);
        } else {
            ui.painter().fill(place, Corner::Capsule, ink.alpha(0.1));
            ui.painter().icon(place.center(), 52.0, Icon::User, soft);
        }
        let profile = app.profile.clone().unwrap_or_default();
        let left = place.max.x + 24.0;
        let room = (area.max.x - left).max(40.0);
        let name = profile.name.as_deref().unwrap_or(tr("Your Account"));
        let size = if room < 300.0 { 24.0 } else { 32.0 };
        let name = widgets::fitted(name, room, size);
        let middle = area.center().y;
        widgets::text(
            ui,
            vec2(left, middle - 42.0),
            &name,
            size,
            Weight::Bold,
            ink,
        );
        let mut details = Vec::new();
        details.extend(profile.handle.map(|handle| format!("@{handle}")));
        details.extend(profile.storefront.map(|code| country(&code)));
        let details = widgets::fitted(&details.join(" · "), room, 14.0);
        let at = vec2(left, middle);
        widgets::text(ui, at, &details, 14.0, Weight::Regular, soft);
        let Some(active) = profile.subscribed else {
            return;
        };
        let text = if active {
            tr("Active subscription")
        } else {
            tr("No subscription")
        };
        let layout = ui.layout_text(text, &TextStyle::new(12.5).weight(Weight::Semibold));
        let chip = rect(left, middle + 24.0, layout.size.x + 34.0, 24.0);
        ui.painter().fill(chip, Corner::Capsule, ink.alpha(0.1));
        let icon = if active { Icon::Check } else { Icon::Info };
        ui.painter()
            .icon(vec2(chip.min.x + 14.0, chip.center().y), 13.0, icon, ink);
        let at = vec2(chip.min.x + 24.0, chip.center().y - layout.size.y * 0.5);
        ui.painter().text(at, &layout, ink);
    }

    /// The songs played most on this computer.
    fn most_played(&mut self, ui: &mut Ui, app: &App) {
        let Some(views) = &app.listening else {
            return;
        };
        if views[0].plays == 0 {
            return;
        }
        group(ui, "", |ui| {
            let key = Id::new("account-listening-period");
            let selected = ui.ctx.get::<usize>(key);
            let view = &views[selected];
            let mut counts = format!("{} · {}", play_count(view.plays), track_count(view.songs));
            let seconds = view.listened_ms / 1000;
            if seconds > 0 {
                let time = format!(
                    "{}:{:02}:{:02}",
                    seconds / 3600,
                    seconds / 60 % 60,
                    seconds % 60
                );
                counts.push('\n');
                counts.push_str(&fill(
                    "Listening time {0} · Finished {1}",
                    &[&time, &view.finished],
                ));
            }
            if view.skipped > 0 {
                counts.push_str(" · ");
                counts.push_str(&fill("Skipped {0}", &[&view.skipped]));
            }
            let labels = [tr("All Time"), tr("This Year"), tr("This Month")];
            if let Some(index) = choice(
                ui,
                tr(if cfg!(target_os = "android") {
                    "Most Played on This Device"
                } else {
                    "Most Played on This PC"
                }),
                &counts,
                selected,
                &labels,
            ) {
                ui.ctx.set(key, index);
                ui.ctx.request_repaint();
            }
            self.played_songs(ui, app, &view.most_played);
            ui.space(6.0);
        });
    }

    fn played_songs<'a>(
        &mut self,
        ui: &mut Ui,
        app: &App,
        tracks: impl IntoIterator<Item = &'a (am_core::Track, i64)>,
    ) {
        for (track, plays) in tracks {
            ui.add_enabled(!track.info.unavailable, |ui| {
                let text = play_count(*plays);
                let response = self.song_line(ui, track, |ui, area| {
                    let soft = ui.surface.secondary_color();
                    let layout = ui.layout_text(&text, &TextStyle::new(13.0));
                    let at = vec2(area.max.x - layout.size.x, area.center().y);
                    let at = at - vec2(0.0, layout.size.y * 0.5);
                    ui.painter().text(at, &layout, soft);
                });
                if super::song_click::play(ui, app, &response, track, false) {
                    self.send(Message::PlayTrack(Box::new(track.clone())));
                }
                if ui.ctx.shows_focus(response.id) {
                    ui.ctx.input.take_key(rust_glass::input::Key::Space);
                }
                self.track_menu(ui, &response, track, app);
            });
        }
    }

    /// A short row for a song: cover, title, artist, and what `end` draws in
    /// the last 90 points.
    pub(super) fn song_line(
        &mut self,
        ui: &mut Ui,
        track: &am_core::Track,
        end: impl FnOnce(&mut Ui, Rect),
    ) -> Response {
        const END: f32 = 90.0;
        let width = ui.available_width();
        let area = ui.allocate(vec2(width, 54.0));
        let id = ui.make_id(("song-line", &track.id.0));
        let response = ui.interact(id, area, Sense::Click);
        if !area.intersects(&ui.clip) {
            return response;
        }
        ui.ctx.focusable(id);
        ui.ctx.access_label(id, &track.title);
        let (ink, soft) = (ui.surface.text_color(), ui.surface.secondary_color());
        if response.hovered {
            ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
            ui.painter().fill(area.shrink(4.0), 12.0, ink.alpha(0.05));
        }
        let middle = area.center().y;
        let cover = rect(area.min.x + 14.0, middle - 20.0, 40.0, 40.0);
        let image = self.artwork(track.artwork.as_ref());
        widgets::cover(ui, cover, image, 6.0, ui.ctx.theme.dark);
        let left = cover.max.x + 14.0;
        let room = (area.max.x - left - END - 24.0).max(40.0);
        let title = widgets::fitted(&track.title, room, 14.5);
        let artist = widgets::fitted(&track.artist, room, 12.5);
        let at = vec2(left, middle - 18.0);
        widgets::text(ui, at, &title, 14.5, Weight::Medium, ink);
        let at = vec2(left, middle + 2.0);
        widgets::text(ui, at, &artist, 12.5, Weight::Regular, soft);
        end(
            ui,
            rect(area.max.x - END - 18.0, area.min.y, END, area.height()),
        );
        ui.focus_ring(id, area, Corner::Radius(12.0));
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_since_the_last_update_is_in_words() {
        let ago = |seconds| ago(std::time::Duration::from_secs(seconds));
        assert_eq!(ago(20), "Updated just now");
        assert_eq!(ago(60), "Updated a minute ago");
        assert_eq!(ago(59 * 60), "Updated 59 minutes ago");
        assert_eq!(ago(100 * 60), "Updated an hour ago");
        assert_eq!(ago(3 * 3600), "Updated 3 hours ago");
    }
}
