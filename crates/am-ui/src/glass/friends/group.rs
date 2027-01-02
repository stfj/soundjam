//! Group membership, access and the account on this Mac.
use super::{body, form, heading, member_role, muted, short, social, Friends, GlassApp, Op, A};
use crate::friends::Author;
use crate::theme::colors;
use rust_glass::prelude::*;

impl GlassApp {
    pub(super) fn group_settings(&mut self, ui: &mut Ui, f: &Friends) {
        let connected = f.connected();
        let mut dateline = Vec::new();
        if connected {
            self.friend_bar(ui);
            let host = f.name(f.owner().unwrap_or_default());
            dateline.push((format!("{}’s group", short(&host)), false));
            if f.busy.is_none() && !f.status.is_empty() {
                dateline.push((f.status.clone(), false));
            }
        } else {
            dateline.push(("Private music sharing".to_string(), false));
        }
        if let Some(op) = f.busy.filter(|op| *op != Op::Login) {
            dateline.insert(0, (op.label().into(), false));
        }
        let title = if f.account().is_some() {
            "Group settings"
        } else {
            "Friends"
        };
        let mut tools = social::masthead(ui, title, &dateline, 36.);
        if connected
            && ui
                .add_enabled(f.busy.is_none(), |ui| {
                    tools.refresh(ui, "group-sync", "Sync now")
                })
                .clicked
        {
            self.friends_action(A::Request(Op::Sync));
        }
        if !f.error.is_empty() {
            notice(ui, &f.error, true);
            ui.space(16.);
        }
        if let Some(draft) = f.draft.as_ref().filter(|_| !connected) {
            muted(
                ui,
                &format!("Ready to share “{}” once connected.", draft.title),
            );
            ui.space(16.);
        }
        let widths = social::with_rail(ui.available_width(), 252.);
        social::columns(
            ui,
            "group-settings",
            &widths,
            social::GUTTER,
            |ui, column| {
                if column == 0 {
                    if connected {
                        self.group_members(ui, f);
                    } else {
                        self.group_setup(ui, f);
                    }
                } else {
                    self.group_account(ui, f);
                }
            },
        );
        if widths.len() == 1 {
            ui.space(28.);
            self.group_account(ui, f);
        }
    }

    fn group_members(&mut self, ui: &mut Ui, f: &Friends) {
        let owner = f.owner() == Some(f.me());
        if owner {
            social::section(ui, "Add a friend");
            self.group_handle(ui, f, Op::Add);
            if !f.handle.trim().is_empty() && f.add_result.is_none() && f.busy != Some(Op::Add) {
                self.invite_suggestions(ui, f);
            }
            ui.space(10.);
            if let Some(result) = &f.add_result {
                match result {
                    Ok(line) => notice(ui, line, false),
                    Err(line) => notice(ui, line, true),
                }
                ui.space(8.);
            }
            muted(ui, "Friends join with your handle after you add them.");
            ui.space(28.);
        }
        social::section(ui, &format!("Members · {}", f.members.len()));
        for member in &f.members {
            social::rule(ui, false);
            let id = ui.make_id(("group-member", &member.did));
            ui.scope_id(id, |ui| {
                ui.spacing = 0.;
                self.group_member(ui, f, member, owner && member.did != f.me());
            });
        }
        social::rule(ui, false);
    }

    fn invite_suggestions(&self, ui: &mut Ui, f: &Friends) {
        let p = social::palette(ui);
        let matches = f.suggestions();
        if !matches.is_empty() {
            ui.space(12.);
            muted(ui, "Following on Bluesky");
        }
        for person in matches {
            let handle = format!("@{}", person.handle);
            let id = ui.make_id(("invite-suggestion", &person.did));
            let row = ui.allocate(vec2(ui.available_width(), 34.));
            let hit = social::hit(ui, id, row, &format!("Use {handle}"), 7.);
            if hit.hovered || hit.focused {
                ui.painter().fill(row, 7., p.wash);
            }
            let at = row.min + vec2(8., 8.);
            let style = TextStyle::new(14.)
                .weight(Weight::Medium)
                .truncate((row.width() - 16.).max(1.));
            let wide = social::put(ui, at, &handle, style, p.ink).x;
            if let Some(name) = &person.name {
                let room = row.width() - wide - 26.;
                if room > 40. {
                    social::put(
                        ui,
                        at + vec2(wide + 10., 0.),
                        name,
                        TextStyle::new(14.).truncate(room),
                        p.soft,
                    );
                }
            }
            if hit.clicked {
                self.friends_action(A::Handle(handle));
            }
        }
        if let Some(status) = f.follow_status() {
            ui.space(6.);
            muted(ui, status);
        }
    }

    fn group_member(&self, ui: &mut Ui, f: &Friends, member: &Author, removable: bool) {
        let p = social::palette(ui);
        let name = member.label();
        let confirming = removable && f.remove.as_ref() == Some(&member.did);
        let action = if removable {
            if confirming {
                "Cancel"
            } else {
                "Remove…"
            }
        } else {
            member_role(f, &member.did)
        };
        let trailing = social::measure(ui, action, social::link_style()).x;
        let width = ui.available_width();
        let room = (width - 48. - trailing - 12.).max(1.);
        let style = TextStyle::new(15.).weight(Weight::Medium).wrap(room);
        let text_height = social::measure(ui, &name, style).y;
        let height = text_height.max(34.);
        ui.space(12.);
        let row = ui.allocate(vec2(width, height));
        let middle = row.center().y;
        let face = rect(row.min.x, middle - 17., 34., 34.);
        self.friend_avatar(ui, face, f, &member.did);
        let label = rect(row.min.x + 48., row.min.y, room, height);
        ui.in_rect("name", label, |ui| {
            ui.space((height - text_height) * 0.5);
            let text = ui.styled_text(&name, style, p.ink);
            if !removable && !action.is_empty() {
                ui.ctx.access_label(text.id, format!("{name}, {action}"));
            }
        });
        let mut tools = social::Trailing {
            x: row.max.x,
            y: middle,
            gap: 12.,
        };
        if removable {
            let link = ui.add_enabled(f.busy.is_none(), |ui| {
                tools.link(ui, "change", action, p.soft)
            });
            let verb = if confirming {
                "Cancel removal of"
            } else {
                "Remove"
            };
            ui.ctx.access_label(link.id, format!("{verb} {name}"));
            if link.clicked {
                self.friends_action(A::Confirm((!confirming).then(|| member.did.clone())));
            }
        } else if !action.is_empty() {
            tools.text(ui, action, p.soft);
        }
        if let Some(reason) = f.sync_problems.get(&member.did) {
            ui.space(6.);
            notice(ui, reason, true);
        }
        if confirming {
            ui.space(8.);
            body(ui, "Remove this friend’s access?");
            ui.space(4.);
            muted(ui, "Copies of posts they’ve already received may remain.");
            ui.space(12.);
            if ui
                .add_enabled(f.busy.is_none(), |ui| {
                    social::link(
                        ui,
                        "remove",
                        "Remove Friend",
                        social::link_style().weight(Weight::Semibold),
                        danger(ui),
                        false,
                    )
                })
                .clicked
            {
                self.friends_action(A::Request(Op::Remove));
            }
        }
        ui.space(12.);
    }

    fn group_account(&self, ui: &mut Ui, f: &Friends) {
        let p = social::palette(ui);
        if let Some(me) = f.account() {
            social::section(ui, "Your account");
            let name = me.label();
            let widths = [38., (ui.available_width() - 50.).max(1.)];
            social::columns(ui, "account", &widths, 12., |ui, column| {
                if column == 0 {
                    let face = ui.allocate(Vec2::splat(38.));
                    self.friend_avatar(ui, face, f, &me.did);
                } else {
                    ui.styled_text(&name, TextStyle::new(15.).weight(Weight::Semibold), p.ink);
                    if me.handle.is_some() {
                        ui.space(4.);
                        if social::link(
                            ui,
                            "copy",
                            "Copy handle",
                            social::link_style(),
                            p.soft,
                            false,
                        )
                        .clicked
                        {
                            ui.ctx.copy_text(name.clone());
                            ui.ctx.toast(Some(Icon::Check), "Handle copied");
                        }
                    }
                }
            });
            ui.space(20.);
            muted(
                ui,
                "Signing out only disconnects this Mac. You keep your posts and membership.",
            );
            ui.space(12.);
            if ui
                .add_enabled(f.busy.is_none(), |ui| {
                    social::link(
                        ui,
                        "logout",
                        "Sign out of Bluesky",
                        social::link_style(),
                        p.ink,
                        true,
                    )
                })
                .clicked
            {
                self.friends_action(A::Request(Op::Logout));
            }
            ui.space(28.);
        } else {
            social::section(ui, "How to share");
            body(ui, "One friend creates a group and adds the others by Bluesky handle. Everyone else joins with the host’s handle.");
            ui.space(28.);
        }
        social::section(ui, "Group privacy");
        muted(ui, "This Bluesky Space is members-only. Members can see everyone’s posts and handles. Posts aren’t end-to-end encrypted.");
    }

    fn group_setup(&mut self, ui: &mut Ui, f: &Friends) {
        let idle = f.busy.is_none();
        if f.account().is_none() {
            social::section(ui, "Sign in");
            heading(ui, "A listening queue for your group");
            ui.space(8.);
            body(
                ui,
                "Send songs, albums and playlists with a note. New music and replies appear here.",
            );
            ui.space(20.);
            muted(ui, "For an independent server, enter your full handle. Leave it blank to use Bluesky’s sign-in page.");
            ui.space(10.);
            self.group_handle(ui, f, Op::Login);
            ui.space(12.);
            if f.busy == Some(Op::Login) {
                body(ui, Op::Login.label());
                ui.space(8.);
                if form::link(ui, "Cancel") {
                    self.friends_action(A::CancelLogin);
                }
            } else {
                muted(
                    ui,
                    "Sign in through your browser. Soundjam stores the session in macOS Keychain.",
                );
            }
        } else if f.owner().is_none() {
            social::section(ui, "Join a friend’s group");
            body(ui, "Ask the host to add your handle first.");
            ui.space(12.);
            self.group_handle(ui, f, Op::Join);
            ui.space(28.);
            social::section(ui, "Host your own group");
            body(
                ui,
                "Create a private space or reopen the one you already host.",
            );
            ui.space(16.);
            if pill(ui, "Create or Open My Group", idle) {
                self.friends_action(A::Request(Op::Create));
            }
        } else {
            social::section(ui, "Members");
            if pill(ui, "Retry Sync", idle) {
                self.friends_action(A::Request(Op::Sync));
            }
        }
    }

    fn group_handle(&mut self, ui: &mut Ui, f: &Friends, op: Op) {
        let mut handle = f.handle.clone();
        let (label, action) = match op {
            Op::Add => ("Friend’s Bluesky handle", "Add Friend"),
            Op::Join => ("Host’s Bluesky handle", "Join Group"),
            _ => (
                "Your Bluesky handle (optional)",
                if handle.trim().is_empty() {
                    "Sign in with Bluesky"
                } else {
                    "Sign in with this handle"
                },
            ),
        };
        let width = ui.available_width();
        let button =
            social::measure(ui, action, TextStyle::new(14.).weight(Weight::Semibold)).x + 32.;
        let inline = op != Op::Login && width - button >= 230.;
        let room = if inline { width - button - 12. } else { width };
        let hint = if op == Op::Add {
            "Bluesky handle, e.g. @name.com"
        } else {
            label
        };
        let height = std::mem::replace(&mut ui.ctx.theme.control_height, social::PILL);
        let fill = social::palette(ui).wash;
        let field = ui.add_enabled(
            !matches!(f.busy, Some(Op::Login | Op::Join | Op::Add)),
            |ui| {
                ui.add(
                    TextEdit::new(&mut handle)
                        .hint(hint)
                        .style(TextStyle::new(14.))
                        .width(room)
                        .flat(Corner::Radius(8.), fill),
                )
            },
        );
        ui.ctx.theme.control_height = height;
        ui.ctx.access_label(field.id, label);
        self.text_editing |= field.focused;
        let ready = f.busy.is_none() && (op == Op::Login || !handle.trim().is_empty());
        if field.changed() {
            self.friends_action(A::Handle(handle));
        }
        let pressed = if inline {
            let at = vec2(field.rect.max.x + 12., field.rect.min.y);
            let key = ui.make_id("handle-action");
            ui.add_enabled(ready, |ui| social::pill_at(ui, key, at, action, None))
                .clicked
        } else {
            ui.space(10.);
            pill(ui, action, ready)
        };
        if pressed {
            self.friends_action(A::Request(op));
        }
    }
}

fn pill(ui: &mut Ui, title: &str, enabled: bool) -> bool {
    let area = ui.allocate(vec2(ui.available_width(), social::PILL));
    let id = ui.make_id(title);
    ui.add_enabled(enabled, |ui| social::pill_at(ui, id, area.min, title, None))
        .clicked
}

fn danger(ui: &Ui) -> Color {
    colors::DANGER.lerp(ui.surface.text_color(), 0.3)
}

fn notice(ui: &mut Ui, text: &str, error: bool) {
    let color = if error {
        danger(ui)
    } else {
        ui.surface.text_color()
    };
    let widths = [16., (ui.available_width() - 24.).max(1.)];
    social::columns(ui, "notice", &widths, 8., |ui, column| {
        if column == 0 {
            let area = ui.allocate(vec2(16., 18.));
            let (icon, tint) = if error {
                (Icon::Info, color)
            } else {
                (Icon::Check, colors::CONTENT_GREEN)
            };
            ui.painter().icon(area.center(), 15., icon, tint);
        } else {
            ui.styled_text(text, TextStyle::new(14.).weight(Weight::Medium), color);
        }
    });
}

#[cfg(all(test, target_os = "macos"))]
#[tokio::test]
async fn settings_keep_member_actions_with_the_right_person() {
    use crate::glass::preview_tests::{preview_app, services};
    use crate::{Message, Screen};
    use rust_glass::{context::HostCommand, headless::Headless, input::Event, App as _};

    let services = services().await;
    let dir = tempfile::tempdir().unwrap();
    for width in [390, 1180] {
        let mut app = preview_app(services.clone());
        let (tx, mut messages) = tokio::sync::mpsc::unbounded_channel();
        app.input = tx;
        let mut host = Headless::new(width, 940, 1.).unwrap();
        host.ctx.set_accessibility(true);
        app.setup(&mut host.ctx);
        let mut press = |state: &str, label: &str| {
            {
                let mut model = app.app.lock();
                model.screen = Screen::Friends;
                model.friends = crate::friends::tests::sample(dir.path(), state);
            }
            host.settle(&mut app, 0.4);
            let nodes = host.ctx.access_nodes();
            assert!(!nodes.iter().any(|n| n.label == "Remove @alex.bsky.social"));
            if state == "member" {
                assert!(!nodes
                    .iter()
                    .any(|n| n.label.starts_with("Remove ") || n.label == "Add Friend"));
            }
            let at = nodes
                .iter()
                .find(|n| n.label == label)
                .unwrap_or_else(|| panic!("Missing {label} at {width}"))
                .rect
                .center();
            for event in [
                Event::PointerMoved(at),
                Event::PointerDown,
                Event::PointerUp,
            ] {
                host.step(&mut app, 1. / 60., &[event]);
            }
            if label == "Copy handle" {
                assert!(host.ctx.host_commands.iter().any(
                    |cmd| matches!(cmd, HostCommand::Copy(handle) if handle=="@cam.bsky.social")
                ));
            }
            std::iter::from_fn(|| messages.try_recv().ok())
                .filter_map(|m| match m {
                    Message::Friends(action) => Some(*action),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert!(
            matches!(press("settings", "Remove @cam.bsky.social").as_slice(), [A::Confirm(Some(id))] if id == "cam")
        );
        assert!(matches!(
            press("remove", "Cancel removal of @bea.bsky.social").as_slice(),
            [A::Confirm(None)]
        ));
        assert!(matches!(
            press("remove", "Remove Friend").as_slice(),
            [A::Request(Op::Remove)]
        ));
        assert!(press("settings", "Add Friend").is_empty());
        assert!(matches!(
            press("add-error", "Add Friend").as_slice(),
            [A::Request(Op::Add)]
        ));
        assert!(press("member", "Copy handle").is_empty());
    }
    services.engine.shutdown();
}
