//! Service setup and a Spotify-only library. The Connect player stays above
//! the scroll view so the transport controls stay in reach.
use rust_glass::{input::Key, prelude::*, widgets::scroll::set_scroll_offset};

use super::{
    form, logo,
    social::{self, Tab, Trailing},
    GlassApp, TITLE_BAR,
};
use crate::{
    spotify::{self, Action, Command, Item, Kind, Page, Spotify, View},
    theme::colors,
    widgets, App, Message,
};

const DASHBOARD: &str = "https://developer.spotify.com/dashboard";
const WEB_PLAYER: &str = "https://open.spotify.com/";

#[derive(Default)]
pub(super) struct Form {
    client: String,
    query: String,
    signing_out: bool,
    copied: bool,
    page: Option<Page>,
}

fn note(ui: &mut Ui, text: &str, color: Color) {
    ui.styled_text(text, TextStyle::new(14.0).wrap(ui.available_width()), color);
}

fn link(ui: &mut Ui, text: &str) -> bool {
    social::link(
        ui,
        text,
        text,
        social::link_style(),
        ui.surface.text_color(),
        true,
    )
    .clicked
}

fn tail(area: Rect) -> Trailing {
    Trailing {
        x: area.max.x - 4.0,
        y: area.center().y,
        gap: 18.0,
    }
}

impl GlassApp {
    fn spotify(&self, action: Action) {
        self.send(action.message());
    }

    pub(super) fn draw_spotify(&mut self, ctx: &mut Context, app: &App) {
        let state = &app.spotify;
        let screen = ctx.screen;
        let area = rect(
            0.,
            TITLE_BAR,
            screen.width(),
            (screen.height() - TITLE_BAR).max(1.0),
        );
        let width = (area.width() - 44.0).clamp(140., if state.connected() { 960. } else { 418. });
        if !state.connected() {
            region(ctx, "spotify-login", area, |ui| {
                ScrollArea::new()
                    .id("spotify-setup")
                    .content_width(width)
                    .insets(16.0, 28.0)
                    .show(ui, |ui| {
                        ui.spacing = 0.;
                        ui.space(((area.height() - 570.) * 0.38).max(0.));
                        self.spotify_setup(ui, state);
                    });
            });
            return;
        }
        self.welcome.shown = false;
        self.welcome.covers = false;
        region(ctx, "spotify-window", area, |ui| {
            ui.spacing = 0.;
            let header = ui.allocate(vec2(area.width(), 88.));
            let band = Rect::from_center_size(header.center(), vec2(width, header.height()));
            ui.in_rect("spotify-transport", band, |ui| {
                self.spotify_player(ui, state)
            });
            if self.spotify_form.page.as_ref() != Some(&state.page) {
                self.spotify_form.page = Some(state.page.clone());
                set_scroll_offset(ui, "spotify-library", vec2(0., 0.));
            }
            ScrollArea::new()
                .id("spotify-library")
                .content_width(width)
                .insets(6.0, 40.)
                .fade(6., 12.)
                .show(ui, |ui| {
                    ui.spacing = 0.;
                    self.spotify_library(ui, state);
                });
        });
        if !self.text_editing && !self.spotify_form.signing_out && ctx.input.take_key(Key::Space) {
            self.send(Message::TogglePlay);
        }
        if self.spotify_form.signing_out {
            let result = alert(ctx, Id::new("spotify-sign-out"), &mut self.spotify_form.signing_out,
                "Sign out of Spotify?", "This removes the Spotify session from Soundjam. You can choose either service again. Spotify will keep playing on your device.",
                &["Cancel", "Sign Out"]);
            if result.is_some() {
                self.spotify_form.signing_out = false;
                if result == Some(1) {
                    self.welcome.service_picker();
                    self.spotify_form = Form::default();
                    self.spotify(Action::SignOut);
                }
            }
        }
    }

    fn spotify_setup(&mut self, ui: &mut Ui, state: &Spotify) {
        let p = social::palette(ui);
        let width = ui.available_width();
        let badge = ui.allocate(vec2(width, 76.));
        logo::icon(ui, vec2(badge.min.x + 32., badge.center().y), 64., 1.);
        ui.space(14.);
        let title = if state.switching() {
            "Switch to Spotify?"
        } else {
            "Sign in with Spotify"
        };
        ui.styled_text(title, TextStyle::new(28.).weight(Weight::Bold), p.ink);
        ui.space(12.);
        if state.switching() {
            note(ui, "Spotify is ready. Switching signs you out of Apple Music, disconnects Last.fm and clears pending scrobbles. Your music stays on this device.", p.soft);
            ui.space(24.);
            if ui
                .add(Button::new("Sign Out and Switch").width(width))
                .clicked()
            {
                self.spotify(Action::Switch);
            }
        } else if state.authorizing() {
            note(ui, "Finish signing in at Spotify in your browser, then return to Soundjam. This window will update automatically.", p.soft);
        } else {
            note(
                ui,
                "Browse your library and control playback on a Spotify Connect device. Playback requires Spotify Premium.",
                p.soft,
            );
            ui.space(20.);
            note(
                ui,
                "Use a public Client ID from a friend who added you to their app, or create a Web API app with this redirect URI.",
                p.ink,
            );
            ui.space(12.);
            ui.styled_text(
                spotify::REDIRECT,
                TextStyle::new(14.).weight(Weight::Semibold),
                p.ink,
            );
            ui.space(8.);
            let tools = ui.allocate(vec2(width, 30.));
            let mut links = tail(tools);
            if links
                .link(ui, "spotify-dashboard", "Open Dashboard ↗", p.ink)
                .clicked
            {
                self.send(Message::OpenLink(DASHBOARD.into()));
            }
            let copy = if self.spotify_form.copied {
                "Copied"
            } else {
                "Copy URI"
            };
            if social::link_at(
                ui,
                ui.make_id("copy-uri"),
                tools.min + vec2(0., 7.),
                copy,
                social::link_style(),
                p.ink,
                false,
            )
            .clicked
            {
                ui.ctx.copy_text(spotify::REDIRECT.to_owned());
                self.spotify_form.copied = true;
            }
            ui.space(16.);
            let id = form::field(
                ui,
                "Spotify Client ID",
                &mut self.spotify_form.client,
                "Paste the 32-character public ID",
            );
            self.text_editing |= id.focused;
            ui.space(8.);
            note(
                ui,
                "Keep your client secret private. A development app can have up to five authorized users.",
                p.soft,
            );
            ui.space(20.);
            if ui
                .add(Button::new("Continue in Browser").width(width))
                .clicked()
                || (id.focused && ui.ctx.input.take_key(Key::Enter))
            {
                self.spotify(Action::Login(self.spotify_form.client.trim().to_owned()));
            }
        }
        ui.space(14.);
        if let Some(error) = state.error {
            note(ui, error, colors::DANGER);
            ui.space(14.);
        }
        if state.unreadable && !state.authorizing() && !state.switching() {
            if link(ui, "Remove Saved Session and Choose Service") {
                self.welcome.service_picker();
                self.spotify(Action::SignOut);
            }
        } else if link(
            ui,
            if state.authorizing() || state.switching() {
                "Cancel"
            } else {
                "Back"
            },
        ) {
            self.spotify_form = Form::default();
            ui.ctx.set_focus(None);
            self.spotify(Action::Back);
        }
    }

    fn spotify_player(&mut self, ui: &mut Ui, state: &Spotify) {
        let p = social::palette(ui);
        let row = ui.allocate(vec2(ui.available_width(), 84.));
        let mid = row.center().y;
        let mut tools = tail(row);
        if tools
            .icon(ui, "spotify-next", Icon::Forward, "Next track")
            .clicked
        {
            self.spotify(Action::Control(Command::Next));
        }
        let (icon, label, cmd) = if state.player.playing {
            (Icon::Pause, "Pause", Command::Pause)
        } else {
            (Icon::Play, "Resume", Command::Resume)
        };
        tools.x -= 21.;
        let play = ui.make_id("spotify-play");
        if social::round_at(ui, play, vec2(tools.x, mid), 42., icon, label, true).clicked {
            self.spotify(Action::Control(cmd));
        }
        tools.x -= 21. + tools.gap;
        if tools
            .icon(ui, "spotify-previous", Icon::Backward, "Previous track")
            .clicked
        {
            self.spotify(Action::Control(Command::Previous));
        }
        let left = rect(
            row.min.x,
            row.min.y,
            (tools.x - row.min.x).max(1.),
            row.height(),
        );
        if let Some(track) = &state.player.track {
            if self.spotify_item(ui, left, track, "Now playing") {
                self.send(Message::OpenLink(track.url()));
            }
        } else {
            let size = TextStyle::new(17.)
                .weight(Weight::Semibold)
                .truncate(left.width());
            social::put(
                ui,
                vec2(row.min.x, mid - 21.),
                "Spotify Connect",
                size,
                p.ink,
            );
            let id = ui.make_id("start-web-player");
            if social::link_at(
                ui,
                id,
                vec2(row.min.x, mid + 4.),
                "Open Spotify ↗",
                social::link_style(),
                p.soft,
                false,
            )
            .clicked
            {
                self.send(Message::OpenLink(WEB_PLAYER.into()));
            }
        }
        social::rule(ui, true);
    }

    fn spotify_library(&mut self, ui: &mut Ui, state: &Spotify) {
        let p = social::palette(ui);
        let width = ui.available_width();
        let status = ui.allocate(vec2(width, 36.));
        let mut tools = tail(status);
        if tools.link(ui, "spotify-leave", "Sign Out", p.soft).clicked {
            self.spotify_form.signing_out = true;
        }
        if tools
            .refresh(ui, "spotify-reload", "Refresh Spotify")
            .clicked
        {
            self.spotify(Action::Refresh);
        }
        let device = if state.finding {
            "Finding devices…"
        } else if state.devices.is_some() {
            "Close device list"
        } else {
            state.player.device.as_deref().unwrap_or("Choose device")
        };
        let style = social::link_style().truncate((tools.x - status.min.x).max(1.));
        let label = format!("{device}  ▾");
        if social::link_at(
            ui,
            ui.make_id("connect-devices"),
            status.min + vec2(0., 9.),
            &label,
            style,
            p.ink,
            false,
        )
        .clicked
        {
            self.spotify(Action::Devices);
        }
        if let Some(devices) = &state.devices {
            if devices.is_empty() {
                note(ui,"Open Spotify on the device you want to use and start playing a song. Then reopen this list.",p.soft);
            }
            for device in devices {
                ui.space(10.);
                let label = if device.active {
                    format!("{}  ·  Active", device.name)
                } else {
                    device.name.clone()
                };
                if social::link(
                    ui,
                    &device.id,
                    &label,
                    social::link_style().truncate(width),
                    p.ink,
                    false,
                )
                .clicked
                {
                    self.spotify(Action::Control(Command::Transfer(device.id.clone())));
                }
            }
            ui.space(12.);
        }
        if let Some(error) = state.error.or(state.player_error).or(state.poll_error) {
            note(ui, error, colors::DANGER);
            ui.space(10.);
        }
        ui.space(14.);
        ui.styled_text("Spotify", TextStyle::new(30.).weight(Weight::Bold), p.ink);
        ui.space(12.);
        let current = state.previous.as_ref().unwrap_or(&state.page);
        let tabs = [
            Tab::new(
                if width < 335. { "Liked" } else { "Liked Songs" },
                current.view == View::Liked,
            ),
            Tab::new("Albums", current.view == View::Albums),
            Tab::new("Playlists", current.view == View::Playlists),
            Tab::new("Search", matches!(current.view, View::Search(..))),
        ];
        if let Some(tab) = social::tabs(ui, "spotify-tabs", &tabs).0 {
            let view = match tab {
                0 => View::Liked,
                1 => View::Albums,
                2 => View::Playlists,
                _ => View::Search(Kind::Track, self.spotify_form.query.trim().to_owned()),
            };
            self.spotify(Action::Browse(Page { view, offset: 0 }));
        }
        if let View::Search(kind, _) = &state.page.view {
            self.spotify_search(ui, *kind);
        }
        if let View::Collection(item) = &state.page.view {
            ui.space(16.);
            if let Some(previous) = &state.previous {
                if link(ui, "‹ Back to results") {
                    self.spotify(Action::Browse(previous.clone()));
                }
            }
            ui.space(10.);
            self.spotify_row(ui, item, true);
        }
        ui.space(10.);
        if let Some(error) = state.list_error {
            note(ui, error, colors::DANGER);
        } else if state.loading {
            note(ui, "Loading…", p.soft);
        } else if state.list.items.is_empty() {
            let text = match &state.page.view {
                View::Search(_, q) if q.is_empty() => "Enter a name to search Spotify.",
                View::Search(..) => "No results. Try a different name.",
                View::Liked => "Songs you like on Spotify will appear here.",
                View::Albums => "Albums you save on Spotify will appear here.",
                View::Playlists => "Playlists you save on Spotify will appear here.",
                View::Collection(_) => "No available tracks in this collection.",
            };
            note(ui, text, p.soft);
        } else {
            for (index, item) in state.list.items.iter().enumerate() {
                let row = ui.allocate(vec2(width, 65.));
                ui.in_rect(("spotify-row", index), row, |ui| {
                    self.spotify_row(ui, item, false)
                });
            }
        }
        let offset = state.page.offset;
        let size = state.page.size();
        if !state.loading && (offset > 0 || state.list.more) {
            ui.space(14.);
            let mut buttons = tail(ui.allocate(vec2(width, 36.)));
            let mut page = state.page.clone();
            if state.list.more
                && buttons
                    .link(ui, "spotify-more", "Next page ›", p.ink)
                    .clicked
            {
                page.offset += size;
                self.spotify(Action::Browse(page.clone()));
            }
            if offset > 0
                && buttons
                    .link(ui, "spotify-prev", "‹ Previous page", p.ink)
                    .clicked
            {
                page.offset = offset.saturating_sub(size);
                self.spotify(Action::Browse(page));
            }
        }
    }

    fn spotify_search(&mut self, ui: &mut Ui, kind: Kind) {
        ui.space(16.);
        let area = ui.allocate(vec2(ui.available_width(), form::FIELD));
        let field = rect(area.min.x, area.min.y, area.width() - 94., area.height());
        let response = ui.in_rect("spotify-search", field, |ui| {
            form::field(ui, "", &mut self.spotify_form.query, "Search Spotify")
        });
        self.text_editing |= response.focused;
        let go = social::pill_at(
            ui,
            ui.make_id("spotify-submit"),
            vec2(area.max.x - 83., area.min.y + 3.),
            "Search",
            None,
        )
        .clicked;
        ui.space(10.);
        let kinds = [Kind::Track, Kind::Album, Kind::Playlist];
        let tabs = [
            Tab::new("Songs", kind == Kind::Track),
            Tab::new("Albums", kind == Kind::Album),
            Tab::new("Playlists", kind == Kind::Playlist),
        ];
        let pressed = social::tabs(ui, "spotify-kinds", &tabs).0;
        if go || pressed.is_some() || (response.focused && ui.ctx.input.take_key(Key::Enter)) {
            let q = self.spotify_form.query.trim().to_string();
            let kind = pressed.map_or(kind, |i| kinds[i]);
            self.spotify(Action::Browse(Page {
                view: View::Search(kind, q),
                offset: 0,
            }));
        }
    }

    fn spotify_row(&mut self, ui: &mut Ui, item: &Item, heading: bool) {
        let row = ui.allocate(vec2(ui.available_width(), 64.));
        let mut tools = tail(row);
        if tools
            .icon(ui, "open", Icon::Link, "Open in Spotify")
            .clicked
        {
            self.send(Message::OpenLink(item.url()));
        }
        let play = item.playable
            && tools
                .icon(ui, "play", Icon::Play, "Play on Spotify")
                .clicked;
        let left = rect(row.min.x, row.min.y, tools.x - row.min.x, row.height());
        if self.spotify_item(ui, left, item, "item") {
            if heading || !item.playable {
                self.send(Message::OpenLink(item.url()));
            } else if item.kind == Kind::Track {
                self.spotify(Action::Control(Command::Start(item.clone())));
            } else {
                self.spotify(Action::Browse(Page {
                    view: View::Collection(item.clone()),
                    offset: 0,
                }));
            }
        } else if play {
            self.spotify(Action::Control(Command::Start(item.clone())));
        }
        social::rule(ui, heading);
    }

    fn spotify_item(&mut self, ui: &mut Ui, area: Rect, item: &Item, key: &str) -> bool {
        let p = social::palette(ui);
        let row = social::hit(ui, ui.make_id((key, &item.title)), area, &item.title, 8.);
        if row.hovered {
            ui.painter().fill(area, 8., p.wash);
        }
        let mid = area.center().y;
        let face = rect(area.min.x, mid - 22., 44., 44.);
        self.request_visible_artwork(area.intersects(&ui.clip), item.art.as_ref());
        widgets::cover(
            ui,
            face,
            self.listed_artwork(item.art.as_ref()),
            0.,
            ui.ctx.theme.dark,
        );
        let x = face.max.x + 12.;
        let room = (area.max.x - x - 6.).max(1.);
        let title = TextStyle::new(15.).weight(Weight::Semibold).truncate(room);
        social::put(
            ui,
            vec2(x, mid - 20.),
            &item.title,
            title,
            if item.playable { p.ink } else { p.soft },
        );
        social::put(
            ui,
            vec2(x, mid + 2.),
            &item.subtitle,
            TextStyle::new(13.).truncate(room),
            p.soft,
        );
        row.clicked
    }
}
