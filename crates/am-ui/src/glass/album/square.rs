//! A compact alternative to the full-bleed artwork on wide album and playlist pages.
use super::*;
use crate::theme::rounded;

// Keep the widest action row in the available space, including Add and Download.
const ACTIONS: f32 = PLAY_WIDTH + 4.0 * (BUTTON + spacing::MD);
const GAP: f32 = 28.0;
const SMALLEST: f32 = 176.0;
pub(super) const MIN_WIDTH: f32 = SMALLEST + GAP + ACTIONS;

fn cover_size(width: f32, height: f32) -> f32 {
    (height * 0.30)
        .clamp(SMALLEST, 288.0)
        .min(width * 0.32)
        .min(width - GAP - ACTIONS)
        .floor()
}

impl GlassApp {
    pub(super) fn square_head(
        &mut self,
        ui: &mut Ui,
        app: &App,
        head: &Head<'_>,
        page: Page,
        loaded: bool,
    ) {
        let origin = ui.next_pos();
        let screen = ui.ctx.screen;
        let width = ui.available_width();
        let side = cover_size(width, screen.height());
        self.page_back(ui, app, page, origin);
        let share = playlist_share_button(ui, app, page, origin);
        let coming = head.release.and_then(Coming::of);
        if let Some(when) = &coming {
            countdown(ui, page, origin, width, when.seconds);
        }
        let controls = share
            || app.can_go_back()
            || matches!(app.screen, crate::Screen::DownloadedGroup(_))
            || coming.is_some();
        let top = origin.y
            + if controls {
                BUTTON + spacing::LG
            } else {
                spacing::SM
            };
        let cover = rect(origin.x, top, side, side);
        self.cover_context(ui, app, head, rect(origin.x, top, width, side));
        // Keep the page tint while scrolling, without any of the wide blur passes.
        let shown = ui
            .ctx
            .animate_bool(
                Id::new(("album-page", head.id)),
                loaded,
                Tuning::new(0.5, 1.0),
            )
            .clamp(0.0, 1.0);
        let area = rect(
            sidebar_width(),
            0.0,
            screen.width() - sidebar_width(),
            screen.height(),
        );
        ui.ctx.background().fill(area, 0.0, page.paper.alpha(shown));
        if cover.intersects(&ui.clip) {
            let image = head
                .motion
                .as_deref()
                .and_then(|key| self.motion_cover(ui.ctx, key, side))
                .or_else(|| self.large_artwork(app.page_artwork()));
            ui.painter().shadow(
                cover.translate(vec2(0.0, 4.0)),
                rounded::COVER,
                14.0,
                Color::black(if app.dark { 0.25 } else { 0.12 }),
            );
            let opacity = ui.opacity;
            if loaded && image.is_some() {
                ui.opacity *= shown;
            }
            widgets::cover(ui, cover, image, rounded::COVER, app.dark);
            ui.opacity = opacity;
        }

        let left = cover.max.x + GAP;
        let anchor = Anchor::Leading(left);
        let room = width - side - GAP;
        let mut y = top;
        if !head.title.is_empty() {
            if let Some(when) = &coming {
                y += release_badge(ui, page, anchor, y, &when.label) + spacing::SM;
            }
            let style = TextStyle::new(28.0).weight(Weight::Bold).wrap(room);
            let title = ui.layout_text(head.title, &style);
            ui.painter().text(vec2(left, y), &title, page.ink);
            y += title.size.y + 4.0;
            if !head.subtitle.is_empty() {
                let subtitle = widgets::fitted(head.subtitle, room, 20.0);
                self.album_artist(ui, head.artist, page, anchor, y, &subtitle);
                y += 32.0;
            }
            y += draw_facts(ui, page, anchor, y, &head.facts);
            // Long titles push the controls and the track list down together.
            y = (y + spacing::LG).max(cover.max.y - BUTTON);
            self.album_buttons(ui, app, page, anchor, y, head);
            y += BUTTON;
        }
        ui.allocate(vec2(width, y.max(cover.max.y) - origin.y));
        ui.space(spacing::XL);
    }
}

#[test]
fn the_cover_leaves_room_for_every_button() {
    for width in [MIN_WIDTH, 640.0, 720.0, 1280.0] {
        for height in [400.0, 844.0, 1080.0, 1440.0] {
            let side = cover_size(width, height);
            assert!(side >= SMALLEST && width - side - GAP >= ACTIONS);
        }
    }
}
