//! The normal and immersive players remember their controls independently.
//! Only draw controls that fit, keeping their choices when the window shrinks.
use super::*;
use crate::glass::settings::row;

pub(in crate::glass) fn transport_width(show: PlayerButtons, modes: bool) -> f32 {
    let optional = [
        show.previous,
        show.next,
        modes && show.shuffle,
        modes && show.repeat,
    ];
    CONTROL + (CONTROL + 4.0) * optional.into_iter().filter(|v| *v).count() as f32
}

pub(super) const WIDE_MIN: f32 = if cfg!(target_os = "macos") {
    636.0
} else {
    600.0
};

pub(super) fn trailing_width(show: PlayerButtons, roomy: bool) -> f32 {
    let icons = [
        cfg!(target_os = "macos"),
        show.effects,
        show.connect,
        show.queue,
        show.lyrics,
    ]
    .into_iter()
    .filter(|v| *v)
    .count();
    let volume = if !show.volume {
        0.0
    } else if roomy {
        128.0
    } else {
        36.0
    };
    (volume + icons as f32 * (CONTROL + 4.0) - 4.0).max(0.0)
}

/// The cover, the gap before the title and the space before the first button.
pub(super) const INSETS: f32 = 62.;

/// Keep room for both lines of the song. On a phone the last three places
/// are for Play, Next and More. A hidden control gives its place to the next
/// choice. When everything fits, the menu gives up its place too.
pub(super) fn narrow(mut show: PlayerButtons, width: f32) -> (PlayerButtons, f32) {
    let stride = CONTROL + 4.;
    let places = (((width - INSETS - 130.) / stride).floor() as usize).max(3);
    let priority = [
        &mut show.next,
        &mut show.volume,
        &mut show.previous,
        &mut show.queue,
        &mut show.lyrics,
        &mut show.connect,
        &mut show.shuffle,
        &mut show.repeat,
        &mut show.favourite,
        &mut show.quality,
        &mut show.effects,
    ];
    let wanted = 1 + priority.iter().filter(|&on| **on).count();
    if wanted > places {
        // One place each for Play and More.
        for on in priority.into_iter().filter(|on| **on).skip(places - 2) {
            *on = false;
        }
    }
    (show, wanted.min(places) as f32 * stride)
}

pub(super) fn accessible(ui: &mut Ui, response: &Response, label: &str, enabled: bool) {
    if let Some(node) = ui.access(
        response.id,
        rust_glass::accessibility::Role::Button,
        response.rect,
    ) {
        node.label(label);
        node.disabled |= !enabled;
    }
    if enabled {
        ui.focusable(response.id);
        if ui.ctx.shows_focus(response.id) {
            ui.ctx.input.take_key(rust_glass::input::Key::Space);
        }
    }
}

/// What a click does, beside a control the mouse rests on. A finger leaves
/// nothing hovering, so a touch shows none.
pub(in crate::glass) fn hint(ui: &mut Ui, response: &Response, label: &str) {
    if response.hovered && !ui.ctx.input.touch {
        tooltip(ui.ctx, response.id, response.rect, label);
    }
}

impl GlassApp {
    pub(in crate::glass) fn choose_buttons(
        &mut self,
        ui: &mut Ui,
        immersive: bool,
        current: PlayerButtons,
        connect_on: bool,
    ) {
        let mut buttons = current;
        let title = tr("Player Controls");
        let text = tr("Choose which controls to show. Some need a wider window.");
        row(ui, title, text, 138., |ui, width| {
            let menu_width = (ui.ctx.screen.width() - 32.).min(272.);
            let response = MenuButton::new(tr("Manage"))
                .chevron()
                .min_width(width)
                .menu_width(menu_width)
                .show(ui, |ui| {
                    let room = (ui.ctx.screen.height() - 64.).max(120.);
                    ScrollArea::new()
                        .id("player-buttons")
                        .max_height(room)
                        .show(ui, |ui| {
                            for (label, visible) in [
                                (tr("Shuffle"), &mut buttons.shuffle),
                                (tr("Previous"), &mut buttons.previous),
                                (tr("Next"), &mut buttons.next),
                                (tr("Repeat"), &mut buttons.repeat),
                                (tr("Audio Quality"), &mut buttons.quality),
                                (tr("Favourites"), &mut buttons.favourite),
                                (tr("Volume"), &mut buttons.volume),
                                (tr("Audio Effects"), &mut buttons.effects),
                                (tr("Queue"), &mut buttons.queue),
                            ] {
                                if ui.add(MenuItem::new(label).checked(*visible)).clicked() {
                                    *visible = !*visible;
                                }
                            }
                            let connect = tr("Other Devices");
                            if connect_on
                                && ui
                                    .add(MenuItem::new(connect).checked(buttons.connect))
                                    .clicked()
                            {
                                buttons.connect = !buttons.connect;
                            }
                            if !immersive
                                && ui
                                    .add(MenuItem::new(tr("Lyrics")).checked(buttons.lyrics))
                                    .clicked()
                            {
                                buttons.lyrics = !buttons.lyrics;
                            }
                            widgets::divider(ui);
                            if ui.add(MenuItem::new(tr("Restore"))).clicked() {
                                buttons = if !immersive && crate::theme::golden() {
                                    PlayerButtons::FEW
                                } else {
                                    PlayerButtons::default()
                                };
                            }
                        });
                });
            ui.ctx.access_label(response.id, title);
            if ui.ctx.popup_open(response.id) {
                // Type-ahead should never start or skip a song.
                self.text_editing = true;
            }
        });
        if buttons != current {
            self.send(Message::SetPlayerButtons { immersive, buttons });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_combinations_fit_and_leave_room_for_play() {
        let defaults = PlayerButtons::default();
        assert_eq!(transport_width(defaults, true), 176.);
        let extra = if cfg!(target_os = "macos") {
            CONTROL + 4.
        } else {
            0.
        };
        assert_eq!(trailing_width(defaults, true), 268. + extra);
        assert_eq!(trailing_width(defaults, false), 176. + extra);
        for mask in 0..2048 {
            let on = |i: u32| mask & (1 << i) != 0;
            let show = PlayerButtons {
                previous: on(0),
                next: on(1),
                shuffle: on(2),
                repeat: on(3),
                quality: on(4),
                favourite: on(5),
                volume: on(6),
                effects: on(7),
                queue: on(8),
                lyrics: on(9),
                connect: on(10),
            };
            let left = transport_width(show, true);
            assert!((CONTROL..=176.).contains(&left));
            for (width, roomy) in [(WIDE_MIN, false), (860., true)] {
                let right = trailing_width(show, roomy);
                assert!(right >= 0. && width - left - right - 40. >= 208.);
            }
            let mut last = 0.;
            for width in [
                264., 320., 334., 335.5, 336., 429., 430., 519., 520., 599., 600., 623., 624.,
            ] {
                let (visible, controls) = narrow(show, width);
                assert_eq!(visible.next, show.next);
                let count = |b: PlayerButtons| {
                    [
                        b.previous,
                        b.next,
                        b.shuffle,
                        b.repeat,
                        b.quality,
                        b.favourite,
                        b.volume,
                        b.effects,
                        b.queue,
                        b.lyrics,
                        b.connect,
                    ]
                };
                let mut drawn = 1 + usize::from(visible != show);
                for (on, wanted) in count(visible).into_iter().zip(count(show)) {
                    assert!(!on || wanted);
                    drawn += usize::from(on);
                }
                assert_eq!(controls, drawn as f32 * (CONTROL + 4.));
                assert!(controls >= last);
                last = controls;
                assert!(width - controls - INSETS >= if width < 300. { 94. } else { 130. });
                if width == 624. {
                    assert_eq!(visible, show);
                }
            }
        }
    }

    #[tokio::test]
    #[ignore = "needs a GPU for player and menu previews"]
    async fn the_menu_only_changes_the_chosen_player() {
        use crate::glass::preview_tests::{preview_app, save_preview, services};
        use crate::preferences::Page;
        use rust_glass::{
            accessibility::Role,
            headless::Headless,
            input::{Event, Key},
            App as _,
        };
        let services = services().await;
        for (width, height, section) in [
            (1280, 850, Page::Appearance),
            (390, 844, Page::Appearance),
            (700, 416, Page::Appearance),
            (1280, 850, Page::Immersive),
            (390, 844, Page::Immersive),
        ] {
            let immersive = section == Page::Immersive;
            let mut app = preview_app(services.clone());
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            app.input = tx;
            {
                let mut state = app.app.lock();
                state.screen = Screen::Settings;
                state.dark = width > 400;
                state.shuffle = true;
                state.repeat = Repeat::One;
                let _ = state.open_settings(Some(section), Some("Player Controls"));
                let mut cfg = state.services.config.lock();
                cfg.ui.player_buttons = PlayerButtons::default();
                cfg.ui.immersive_buttons = PlayerButtons::default();
            }
            let mut host = Headless::new(width, height, 1.).unwrap();
            app.setup(&mut host.ctx);
            host.ctx.set_accessibility(true);
            host.settle(&mut app, 0.8);
            let click = |host: &mut Headless, app: &mut GlassApp, name: &str, role: Role| {
                let item = host
                    .ctx
                    .access_nodes()
                    .iter()
                    .find(|n| n.role == role && n.label == name)
                    .unwrap_or_else(|| panic!("missing {name} at {width} in {section:?}"));
                let at = item.rect.center();
                assert!(host.ctx.screen.contains(at), "offscreen {name}: {at:?}");
                for e in [
                    Event::PointerMoved(at),
                    Event::PointerDown,
                    Event::PointerUp,
                ] {
                    host.step(app, 1. / 60., &[e]);
                }
                host.settle(app, 0.5);
            };
            let label = tr("Player Controls");
            click(&mut host, &mut app, label, Role::ComboBox);
            save_preview(
                &host,
                width,
                height,
                &format!("controls-menu-{section:?}-{width}"),
            );
            click(&mut host, &mut app, tr("Next"), Role::MenuItem);
            let mut events = std::iter::from_fn(|| rx.try_recv().ok()).filter(|m| {
                matches!(
                    m,
                    Message::SetPlayerButtons { .. }
                        | Message::TogglePlay
                        | Message::Next
                        | Message::KeysPressed(_)
                )
            });
            let Some(Message::SetPlayerButtons {
                immersive: target,
                buttons,
            }) = events.next()
            else {
                panic!("expected a change of controls")
            };
            assert!(events.next().is_none());
            assert_eq!(target, immersive);
            assert!(!buttons.next && buttons.previous);
            {
                let mut s = app.app.lock();
                let _ = s.update(Message::SetPlayerButtons { immersive, buttons });
                assert!(s.shuffle && s.repeat == Repeat::One);
                let cfg = s.config();
                assert_eq!(cfg.ui.player_buttons.next, immersive);
                assert_ne!(cfg.ui.immersive_buttons.next, immersive);
            }
            if host.ctx.popup_shown() {
                host.step(&mut app, 1. / 60., &[Event::Key(Key::Escape)]);
                host.settle(&mut app, 0.6);
            }
            app.app.lock().screen = Screen::Home;
            // Navigation closes the large player. Open it once Home is visible.
            host.settle(&mut app, 0.6);
            app.big_player.open = immersive;
            host.settle(&mut app, 1.0);
            assert_eq!(app.big_player.open, immersive);
            save_preview(
                &host,
                width,
                height,
                &format!("controls-one-{section:?}-{width}"),
            );
            let present = |label: &str| {
                host.ctx.access_nodes().iter().any(|n| {
                    n.role == Role::Button
                        && n.label == label
                        && n.rect.center().y > height as f32 * 0.6
                })
            };
            assert!(
                !present(tr("Next")),
                "hidden Next stayed active at {width}, {section:?}"
            );
            assert!(present(tr("Play")));
            let play = host
                .ctx
                .access_nodes()
                .iter()
                .find(|n| {
                    n.role == Role::Button
                        && n.label == tr("Play")
                        && n.rect.center().y > height as f32 * 0.6
                })
                .unwrap()
                .id;
            host.ctx.move_focus_to(play);
            host.step(&mut app, 1. / 60., &[Event::Key(Key::Space)]);
            host.settle(&mut app, 0.4);
            assert!(matches!(events.next(), Some(Message::TogglePlay)));
            assert!(events.next().is_none(), "Space played twice");

            app.big_player.open = false;
            let _ = app
                .app
                .lock()
                .open_settings(Some(section), Some("Player Controls"));
            host.settle(&mut app, 1.);
            click(&mut host, &mut app, label, Role::ComboBox);
            if height < 480 {
                // The last item scrolls into view in a shallow window.
                host.step(&mut app, 1. / 60., &[Event::Key(Key::End)]);
                host.settle(&mut app, 0.6);
                let restore = host
                    .ctx
                    .access_nodes()
                    .iter()
                    .find(|n| n.role == Role::MenuItem && n.label == tr("Restore"))
                    .unwrap();
                assert!(host.ctx.screen.contains(restore.rect.center()));
                host.step(&mut app, 1. / 60., &[Event::Key(Key::Enter)]);
            } else {
                click(&mut host, &mut app, tr("Restore"), Role::MenuItem);
            }
            assert!(matches!(events.next(), Some(Message::SetPlayerButtons {
                immersive: target, buttons: restored,
            }) if target == immersive && restored == PlayerButtons::default()));
            assert!(events.next().is_none());
        }
        services.engine.shutdown();
    }
}
