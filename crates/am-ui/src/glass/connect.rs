//! The list of the other devices, the pairing window and their settings.

use am_config::{Config, PlayerButtons};
use am_connect::{DevicePlatform, DeviceSummary};
use rust_glass::input::Key;
use rust_glass::prelude::*;

use super::player::bare_button;
use super::settings::{group, row, switch};
use super::{form, icons, GlassApp};
use crate::connect::{ConnectAction, ConnectState, Pairing};
use crate::lang::{fill, tr};
use crate::theme::colors;
use crate::{widgets, App, Message};

/// The section of the settings, as the search of the settings knows it.
pub(super) const SECTION: &str = "Other Devices";

const POPUP_WIDTH: f32 = 340.0;

fn platform_icon(platform: DevicePlatform) -> Icon {
    match platform {
        DevicePlatform::Android => Icon::Phone,
        DevicePlatform::TvOs => Icon::Speaker,
        _ => Icon::Window,
    }
}

/// One text that ends with an ellipsis where the room does.
fn line(ui: &mut Ui, at: Vec2, room: f32, text: &str, style: TextStyle, color: Color) {
    let layout = ui.layout_text(text, &style.truncate(room.max(20.0)));
    ui.painter().text(at, &layout, color);
}

/// What to say below the name of a device.
fn describe(device: &DeviceSummary, reaching: bool) -> String {
    if reaching {
        return tr("Connecting…").into();
    }
    if !device.paired {
        return tr("Not paired").into();
    }
    match &device.status {
        Some(status) => match &status.current {
            Some(song) => format!("{} — {}", song.title, song.artist),
            None => status.output.clone(),
        },
        None => tr("Not connected").into(),
    }
}

/// The buttons of the player, without the one of the devices while that is off.
pub(super) fn shown(mut buttons: PlayerButtons, config: &Config) -> PlayerButtons {
    buttons.connect &= config.connect.enabled;
    buttons
}

pub(super) fn buttons(app: &App) -> PlayerButtons {
    let config = app.services.config.lock();
    shown(config.ui.bar_buttons(), &config)
}

impl GlassApp {
    pub(super) fn connect_button(&mut self, ui: &mut Ui, app: &App, key: &str) {
        let (area, base, clicked) = bare_button(ui, tr("Other Devices"), true);
        let id = Id::new("player-connect").with(key);
        let color = if app.is_remote_controlling() {
            crate::song_tone::accent(colors::SYSTEM_BLUE)
        } else {
            base
        };
        icons::CONNECT.draw(ui, area.center(), color);
        if clicked {
            ui.ctx.toggle_popup(id);
        }
        popup(ui.ctx, id, area, POPUP_WIDTH, |ui| {
            self.connect_panel(ui, app, id);
        });
    }

    pub(super) fn connect_panel(&mut self, ui: &mut Ui, app: &App, popup_id: Id) {
        let ink = ui.surface.text_color();
        let soft = ui.surface.secondary_color();
        let accent = crate::song_tone::accent(colors::SYSTEM_BLUE);
        let width = ui.available_width();
        let title = |size: f32, weight| TextStyle::new(size).weight(weight);

        // Where the music plays now.
        let remote = app.connect.remote_id().map(str::to_string);
        let device = remote.as_deref().and_then(|id| app.connect.device(id));
        let (name, icon, output) = match (&remote, device) {
            (None, _) => (
                ConnectState::device_name(&app.services.config.lock().connect),
                platform_icon(DevicePlatform::current()),
                format!("{} · {}", tr("This device"), app.output_label()),
            ),
            (Some(_), device) => (
                device.map_or_else(|| tr("Remote device").into(), |d| d.name.clone()),
                platform_icon(device.map_or(DevicePlatform::Unknown, |d| d.platform)),
                app.output_label(),
            ),
        };
        let card = ui.allocate(vec2(width, 54.0));
        ui.painter()
            .fill(card, Corner::Radius(12.0), accent.alpha(0.14));
        let middle = vec2(card.min.x + 22.0, card.center().y);
        ui.painter().icon(middle, 18.0, icon, accent);
        let at = card.min + vec2(44.0, 9.0);
        let room = width - 56.0;
        line(ui, at, room, &name, title(14.0, Weight::Semibold), accent);
        let at = at + vec2(0.0, 19.0);
        line(ui, at, room, &output, title(12.0, Weight::Regular), soft);
        if remote.is_some() {
            ui.space(8.0);
            let button = Button::new(tr("Play on This Device"))
                .kind(ButtonKind::Prominent)
                .width(width);
            if ui.add(button).clicked() {
                self.send(Message::Connect(ConnectAction::PlayHere));
            }
            if ui
                .add(Button::new(tr("Stop Controlling")).width(width))
                .clicked()
            {
                self.send(Message::Connect(ConnectAction::StopControl));
            }
        }
        ui.space(8.0);
        widgets::divider(ui);
        ui.space(6.0);

        let others: Vec<&DeviceSummary> = app
            .connect
            .devices
            .iter()
            .filter(|device| remote.as_deref() != Some(&device.device_id))
            .collect();
        if others.is_empty() {
            ui.secondary(tr(
                "No other devices. Turn this on in Soundjam on another device of the same network.",
            ));
        }
        for device in others {
            let area = ui.allocate(vec2(width, 46.0));
            let id = ui.make_id(("connect-device", &device.device_id));
            let response = ui.interact(id, area, Sense::Click);
            if response.hovered {
                ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
                ui.painter()
                    .fill(area, Corner::Radius(10.0), ink.alpha(0.08));
            }
            ui.ctx.access_label(response.id, &device.name);
            let plays = device.status.as_ref().is_some_and(|s| s.is_playing);
            let color = if plays { accent } else { ink };
            let middle = vec2(area.min.x + 22.0, area.center().y);
            ui.painter()
                .icon(middle, 17.0, platform_icon(device.platform), color);
            let at = area.min + vec2(44.0, 6.0);
            line(ui, at, room, &device.name, title(13.5, Weight::Medium), ink);
            let reaching = app.connect.wanted.as_deref() == Some(&device.device_id);
            let at = at + vec2(0.0, 18.0);
            let text = describe(device, reaching);
            line(ui, at, room, &text, title(11.5, Weight::Regular), soft);
            if response.clicked() {
                let id = device.device_id.clone();
                self.send(Message::Connect(ConnectAction::Select(id)));
            }
        }

        ui.space(6.0);
        widgets::divider(ui);
        if ui.add(Button::new(tr("Settings")).plain()).clicked() {
            ui.ctx.set_popup(popup_id, false);
            self.big_player.open = false;
            let page = crate::preferences::Page::Integrations;
            self.send(Message::OpenSettings(page, Some(SECTION)));
        }
    }

    /// The window with the code, on either device.
    pub(super) fn draw_connect_pairing(&mut self, ctx: &mut Context, app: &App) -> bool {
        let Some(pairing) = &app.connect.pairing else {
            return false;
        };
        let mut open = true;
        let mut close = false;
        let width = 360.0_f32.min(ctx.screen.width() - 24.0);
        modal(ctx, Id::new("connect-pairing"), &mut open, width, |ui| {
            let width = ui.available_width();
            match pairing {
                Pairing::Open => {
                    ui.subheading(tr("Pair a Device"));
                    ui.secondary(tr(
                        "On the other device, open the list of devices in the player and choose this one.",
                    ));
                }
                Pairing::Code { name, pin } => {
                    ui.subheading(tr("Pair a Device"));
                    ui.secondary(&fill(
                        "Type this code on “{0}”. Whoever has it can control the playback here.",
                        &[name],
                    ));
                    ui.space(8.0);
                    let area = ui.allocate(vec2(width, 58.0));
                    let ink = ui.surface.text_color();
                    ui.painter()
                        .fill(area, Corner::Radius(12.0), ink.alpha(0.08));
                    let (left, right) = pin.split_at(pin.len() / 2);
                    let style = TextStyle::new(28.0).weight(Weight::Bold);
                    let layout = ui.layout_text(&format!("{left} {right}"), &style);
                    ui.painter()
                        .text(area.center() - layout.size * 0.5, &layout, ink);
                    ui.space(8.0);
                }
                Pairing::Asks {
                    name,
                    input,
                    error,
                    sent,
                } => {
                    ui.subheading(tr("Pair a Device"));
                    ui.secondary(&fill("Type the code shown on “{0}”.", &[name]));
                    let mut typed = input.clone();
                    let field = form::number(ui, tr("6-digit code"), &mut typed, 6);
                    self.text_editing |= field.focused;
                    let entered = field.focused && ui.ctx.input.take_key(Key::Enter);
                    if let Some(error) = error {
                        ui.secondary(error);
                    }
                    let ready = typed.len() == 6 && !sent;
                    if typed != *input {
                        self.send(Message::Connect(ConnectAction::PinChanged(typed)));
                    }
                    let clicked = ui.add_enabled(ready, |ui| {
                        let button = Button::new(tr("Pair")).kind(ButtonKind::Prominent);
                        ui.add(button.width(width)).clicked()
                    });
                    if ready && (clicked || entered) {
                        self.send(Message::Connect(ConnectAction::SubmitPin));
                    }
                }
            }
            close = ui.add(Button::new(tr("Cancel")).width(width)).clicked();
        });
        if close || !open {
            self.send(Message::Connect(ConnectAction::ClosePairing));
        }
        true
    }

    /// The section under Settings > Integrations.
    pub(super) fn connect_settings(&mut self, ui: &mut Ui, app: &App) {
        let config = app.services.config.lock().connect.clone();
        group(ui, tr(SECTION), |ui| {
            let text = match &app.connect.start_error {
                Some(error) => fill("Control between devices did not start: {0}", &[error]),
                None => tr("Control the playback of your other devices on the same network, and let them control this one. Off, this device is not visible to the others.").into(),
            };
            if switch(ui, tr("Control Between Devices"), &text, config.enabled) {
                let action = ConnectAction::SetEnabled(!config.enabled);
                self.send(Message::Connect(action));
            }
            if !config.enabled {
                return;
            }
            let saved = ConnectState::device_name(&config);
            let title = tr("Device Name");
            row(
                ui,
                title,
                tr("Shown to the devices on the same network."),
                275.0,
                |ui, width| {
                    ui.row_in_rect("connect-name", ui.max_rect, |ui| {
                        ui.spacing = 8.0;
                        let name = self.connect_name.get_or_insert_with(|| saved.clone());
                        let save = 78.0;
                        let field = (width - save - ui.spacing).max(80.0);
                        let response = ui.add(TextEdit::new(name).width(field));
                        self.text_editing |= response.focused;
                        let entered = response.focused && ui.ctx.input.take_key(Key::Enter);
                        let changed = name.trim() != saved;
                        let clicked = ui.add_enabled(changed, |ui| {
                            ui.add(Button::new(tr("Save")).width(save)).clicked()
                        });
                        if changed && (clicked || entered) {
                            let action = ConnectAction::SetDeviceName(name.clone());
                            // An empty one goes back to the name of the computer.
                            self.connect_name = None;
                            self.send(Message::Connect(action));
                        }
                    });
                },
            );
            let text = tr("Shows a code to type on the other device. Only for two minutes.");
            if super::settings::button(ui, tr("Pair a Device"), text, tr("Pair")) {
                self.send(Message::Connect(ConnectAction::PairDevice));
            }
            for peer in &app.connect.trusted {
                if super::settings::button(ui, &peer.name, peer.platform.label(), tr("Remove")) {
                    let id = peer.device_id.clone();
                    self.send(Message::Connect(ConnectAction::Unpair(id)));
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glass::preview_tests::{preview_app, save_preview, services, track};
    use am_connect::protocol::DeviceStatus;
    use am_connect::{TrackSummary, TrustedPeer};
    use rust_glass::app::App as _;
    use rust_glass::headless::Headless;

    #[tokio::test]
    #[ignore = "requires a GPU; writes visual previews under target/ui-previews"]
    async fn render_device_previews() {
        let (width, height) = (1100, 760);
        for shot in ["list", "code", "typed", "settings"] {
            let mut app = preview_app(services().await);
            {
                let mut state = app.app.lock();
                state.trust_library();
                state.services.config.lock().connect.enabled = true;
                state.services.config.lock().connect.device_name = Some("Studio".into());
                state.now = Some(track(1));
                let device = |name: &str, platform, paired, song: Option<&str>| DeviceSummary {
                    device_id: name.into(),
                    name: name.into(),
                    platform,
                    paired,
                    connected: paired,
                    status: paired.then(|| DeviceStatus {
                        output: "Speakers".into(),
                        is_playing: song.is_some(),
                        current: song.map(|title| TrackSummary {
                            title: title.into(),
                            artist: "Studio Aurora".into(),
                        }),
                    }),
                };
                let connect = &mut state.connect;
                connect.devices = vec![
                    device(
                        "Living Room",
                        DevicePlatform::Linux,
                        true,
                        Some("Afterglow"),
                    ),
                    device("Phone", DevicePlatform::Android, true, None),
                    device("Kitchen Mac", DevicePlatform::MacOs, false, None),
                ];
                connect.trusted = vec![TrustedPeer {
                    device_id: "Living Room".into(),
                    name: "Living Room".into(),
                    platform: DevicePlatform::Linux,
                    public_key: [0; 32],
                    paired_at_ms: 0,
                }];
                let name = "Living Room".to_string();
                connect.pairing = match shot {
                    "code" => Some(Pairing::Code {
                        name,
                        pin: "042917".into(),
                    }),
                    "typed" => Some(Pairing::Asks {
                        name,
                        input: "0429".into(),
                        error: Some(tr("Wrong code. The other device now shows a new one.").into()),
                        sent: false,
                    }),
                    _ => None,
                };
                if shot == "settings" {
                    let page = crate::preferences::Page::Integrations;
                    drop(state.dispatch(Message::OpenSettings(page, None)));
                }
            }
            let mut host = Headless::new(width, height, 1.).unwrap();
            app.setup(&mut host.ctx);
            host.settle(&mut app, 0.3);
            if shot == "list" {
                let id = Id::new("player-connect").with("bar");
                host.ctx.set_popup(id, true);
                host.settle(&mut app, 0.6);
            }
            save_preview(&host, width, height, &format!("devices-{shot}"));
        }
    }
}
