//! Soundjam branding and the Apple account mark.

use crate::glyphs::Glyph;
use rust_glass::prelude::*;

pub(super) const HEIGHT: f32 = 32.0;

// Keep the service mark on the Apple account sign-in page.
const APPLE: &str = "M16.078 6.56c-2.164-.16-4 1.214-5.027 1.214-1.04 0-2.645-1.18-4.344-1.148-2.23.035-4.289 1.305-5.441 3.309-2.317 4.039-.59 10.023 1.668 13.3 1.105 1.602 2.421 3.407 4.152 3.344 1.668-.066 2.297-1.082 4.312-1.082 2.012 0 2.579 1.082 4.34 1.047 1.793-.031 2.93-1.633 4.028-3.242 1.27-1.86 1.789-3.66 1.82-3.754-.04-.016-3.496-1.348-3.531-5.344-.032-3.34 2.718-4.945 2.843-5.023-1.558-2.305-3.968-2.559-4.82-2.621m-1.336-2.164c.922-1.114 1.54-2.668 1.371-4.215-1.324.054-2.925.886-3.875 2-.851.988-1.597 2.57-1.394 4.082 1.476.117 2.98-.75 3.898-1.867";
const APPLE_VIEW: (f32, f32) = (21.75, 26.6);

/// Draws the logo with its top left corner at `position`.
pub(super) fn draw(ui: &mut Ui, position: Vec2, color: Color) {
    icon(ui, position + Vec2::splat(HEIGHT * 0.5), HEIGHT, 1.0);
    let style = TextStyle::new(23.0).weight(Weight::Bold);
    let word = ui.layout_text("Soundjam", &style);
    let at = position + vec2(HEIGHT + 6.0, (HEIGHT - word.size.y) * 0.5);
    ui.painter().text(at, &word, color);
}

/// The icon of the app, `size` points wide, centered on `center`.
pub(super) fn icon(ui: &mut Ui, center: Vec2, size: f32, alpha: f32) {
    let key = Id::new("soundjam-icon");
    let image = match ui.ctx.try_get::<Option<ImageId>>(key) {
        Some(image) => image,
        None => {
            let image = crate::app_icon::load()
                .map(|icon| ui.ctx.add_image(icon.width, icon.height, icon.rgba));
            ui.ctx.set(key, image);
            image
        }
    };
    if let Some(image) = image {
        ui.painter().image(
            Rect::from_center_size(center, vec2(size, size)),
            Corner::Radius(0.0),
            image,
            rect(0.0, 0.0, 1.0, 1.0),
            Color::white(alpha),
        );
    }
}

/// Draws the apple `width` points wide, centered on `center`.
pub(super) fn draw_apple(ui: &mut Ui, center: Vec2, width: f32, color: Color) {
    let height = width * APPLE_VIEW.1 / APPLE_VIEW.0;
    let corner = center - vec2(width, height) * 0.5;
    Glyph::new("apple-mark", APPLE_VIEW, APPLE).draw(ui, corner, height, color);
}
