//! What the three Social pages share: a title over a line of status, tabs set
//! in words, hairline rules, small capitals over a section, links with no
//! bubble around them, and a serif for what people wrote.
//!
//! The accent means one thing here: something the listener has not seen yet.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::OnceLock;

use rust_glass::accessibility::Role;
use rust_glass::context::Cursor;
use rust_glass::prelude::*;
use rust_glass::text::TextLayout;

use crate::theme::{colors, typography};

/// Below this width a page stacks in one column.
pub(super) const NARROW: f32 = 640.0;
/// Between the main column and the one beside it.
pub(super) const GUTTER: f32 = 48.0;
/// The column beside the main one.
pub(super) const RAIL: f32 = 232.0;

/// The serif for words people wrote: the first of these the computer has.
/// Without any of them the interface font stands in.
const SERIFS: [&str; 7] = [
    "New York",
    "Charter",
    "Bitstream Charter",
    "Georgia",
    "Noto Serif",
    "DejaVu Serif",
    "Liberation Serif",
];

pub(super) fn serif(ui: &Ui, size: f32) -> TextStyle {
    static FOUND: OnceLock<Option<&'static str>> = OnceLock::new();
    let family =
        *FOUND.get_or_init(|| SERIFS.into_iter().find(|name| ui.ctx.text.has_family(name)));
    match family {
        Some(family) => TextStyle::new(size).family(family),
        None => TextStyle::new(size),
    }
}

/// The colors of a page, from what it is drawn on.
#[derive(Clone, Copy)]
pub(super) struct Palette {
    pub ink: Color,
    pub soft: Color,
    /// Something new.
    pub accent: Color,
    /// The line over a section.
    pub rule: Color,
    /// The line between two rows.
    pub hair: Color,
    /// Behind a field, or a row under the pointer.
    pub wash: Color,
    /// What is written on a control filled with `ink`.
    pub paper: Color,
}

pub(super) fn palette(ui: &Ui) -> Palette {
    let ink = ui.surface.text_color();
    Palette {
        ink,
        soft: ui.surface.secondary_color(),
        accent: ui.ctx.theme.accent,
        rule: ink.alpha(0.28),
        hair: ink.alpha(0.10),
        wash: ink.alpha(0.07),
        paper: colors::canvas(ui.ctx.theme.dark),
    }
}

pub(super) fn measure(ui: &mut Ui, text: &str, style: TextStyle) -> Vec2 {
    ui.layout_text(text, &style).size
}

/// Draws `text` with its top left corner at `at` and returns its size.
pub(super) fn put(ui: &mut Ui, at: Vec2, text: &str, style: TextStyle, color: Color) -> Vec2 {
    let layout = ui.layout_text(text, &style);
    ui.painter().text(at, &layout, color);
    layout.size
}

pub(super) fn kicker_style() -> TextStyle {
    TextStyle::new(11.0).weight(Weight::Semibold)
}

/// A single digit sits in a circle. Longer counts grow toward the label.
/// Return the space to reserve, including the gap before the badge.
pub(super) fn unread_badge(ui: &mut Ui, end: Vec2, count: usize) -> f32 {
    if count == 0 {
        return 0.0;
    }
    let text = ui.layout_text(
        &count.to_string(),
        &TextStyle::new(12.0).weight(Weight::Bold),
    );
    let width = (text.size.x + 10.0).max(20.0);
    let center = end - vec2(width * 0.5, 0.0);
    let area = Rect::from_center_size(center, vec2(width, 20.0));
    let fill = ui.ctx.theme.accent;
    ui.painter().fill(area, Corner::Capsule, fill);
    ui.painter()
        .text(center - text.size * 0.5, &text, Color::WHITE);
    width + 8.0
}

/// Small capitals: the source over a headline, the name of a section.
pub(super) fn kicker(ui: &mut Ui, at: Vec2, text: &str, color: Color) -> Vec2 {
    put(ui, at, &text.to_uppercase(), kicker_style(), color)
}

thread_local! {
    /// Where a text was cut to fit its lines, so it is only searched for once.
    static CUTS: RefCell<HashMap<u64, usize>> = RefCell::new(HashMap::new());
}

/// `text` wrapped at `width`, ending in an ellipsis after `lines` lines.
pub(super) fn clamped(
    ui: &mut Ui,
    text: &str,
    style: TextStyle,
    width: f32,
    lines: usize,
) -> Rc<TextLayout> {
    let style = style.wrap(width.max(1.0));
    let whole = ui.layout_text(text, &style);
    let one = TextStyle {
        wrap: None,
        ..style
    };
    let limit = ui.layout_text("Ag", &one).size.y * lines as f32 + 1.0;
    if lines == 0 || whole.size.y <= limit {
        return whole;
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (text, style.family, style.italic, lines).hash(&mut hasher);
    (
        style.size.to_bits(),
        width.round() as i32,
        style.weight as u8,
    )
        .hash(&mut hasher);
    let key = hasher.finish();
    let known = CUTS.with(|cuts| cuts.borrow().get(&key).copied());
    let cut = known.unwrap_or_else(|| {
        let ends: Vec<usize> = text
            .char_indices()
            .filter(|(_, letter)| letter.is_whitespace())
            .map(|(index, _)| index)
            .collect();
        let (mut low, mut high) = (0, ends.len());
        while low < high {
            let middle = (low + high).div_ceil(2);
            let piece = format!("{}…", text[..ends[middle - 1]].trim_end());
            if ui.layout_text(&piece, &style).size.y <= limit {
                low = middle;
            } else {
                high = middle - 1;
            }
        }
        let cut = if low == 0 { 0 } else { ends[low - 1] };
        CUTS.with(|cuts| {
            let mut cuts = cuts.borrow_mut();
            if cuts.len() > 4096 {
                cuts.clear();
            }
            cuts.insert(key, cut);
        });
        cut
    });
    let kept = text[..cut].trim_end_matches(|letter: char| {
        letter.is_whitespace() || matches!(letter, ',' | ';' | ':' | '.' | '—' | '-')
    });
    ui.layout_text(&format!("{kept}…"), &style)
}

/// Wrapped text in the flow of a column, at most `lines` lines of it.
pub(super) fn flow(ui: &mut Ui, text: &str, style: TextStyle, color: Color, lines: usize) -> Rect {
    let width = ui.available_width();
    let layout = clamped(ui, text, style, width, lines);
    let area = ui.allocate(vec2(width, layout.size.y));
    ui.painter().text(area.min, &layout, color);
    area
}

/// One line in the flow of a column, ending in an ellipsis where it is cut.
pub(super) fn line(ui: &mut Ui, text: &str, style: TextStyle, color: Color) -> Rect {
    let width = ui.available_width();
    let layout = ui.layout_text(text, &style.truncate(width));
    let area = ui.allocate(vec2(width, layout.size.y));
    ui.painter().text(area.min, &layout, color);
    area
}

/// The line over a section when `strong`, else the one between two rows.
pub(super) fn rule(ui: &mut Ui, strong: bool) {
    let p = palette(ui);
    let width = ui.available_width();
    let area = ui.allocate(vec2(width, 1.0));
    ui.painter()
        .fill(area, 0.0, if strong { p.rule } else { p.hair });
}

/// Something the page draws itself and that is pressed: it takes the focus,
/// shows the hand and has a name for a screen reader.
pub(super) fn hit(
    ui: &mut Ui,
    id: Id,
    area: Rect,
    label: &str,
    corner: impl Into<Corner>,
) -> Response {
    let response = ui.interact(id, area, Sense::Click);
    ui.focusable(id);
    if let Some(node) = ui.access(id, Role::Button, area) {
        node.label(label);
    }
    if response.hovered {
        ui.ctx.cursor = Cursor::Pointer;
    }
    ui.focus_ring(id, area, corner);
    response
}

pub(super) fn link_style() -> TextStyle {
    TextStyle::new(13.0).weight(Weight::Medium)
}

/// Words that are pressed, with nothing drawn around them. `underlined` ones
/// lead somewhere: the others are underlined only under the pointer.
pub(super) fn link_at(
    ui: &mut Ui,
    id: Id,
    at: Vec2,
    label: &str,
    style: TextStyle,
    color: Color,
    underlined: bool,
) -> Response {
    let layout = ui.layout_text(label, &style);
    let area = Rect::from_min_size(at, layout.size);
    let response = hit(ui, id, area.expand2(vec2(4.0, 5.0)), label, 6.0);
    let ink = ui.surface.text_color();
    let shown = if response.hovered { ink } else { color };
    ui.painter().text(at, &layout, shown);
    if underlined || response.hovered {
        let y = (at.y + layout.baseline + 3.0).round();
        let line = rect(at.x, y, layout.size.x, 1.0);
        let strength = if response.hovered { 0.9 } else { 0.4 };
        ui.painter().fill(line, 0.0, shown.fade(strength));
    }
    response
}

/// A link in the flow of a column or of a row.
pub(super) fn link(
    ui: &mut Ui,
    key: impl Hash,
    label: &str,
    style: TextStyle,
    color: Color,
    underlined: bool,
) -> Response {
    let size = measure(ui, label, style);
    let area = ui.allocate(size);
    let id = ui.make_id(key);
    link_at(ui, id, area.min, label, style, color, underlined)
}

/// An icon that is pressed: a circle appears behind it under the pointer.
pub(super) fn icon_at(
    ui: &mut Ui,
    id: Id,
    center: Vec2,
    icon: Icon,
    size: f32,
    label: &str,
    color: Color,
) -> Response {
    let area = Rect::from_center_size(center, Vec2::splat(28.0));
    let response = hit(ui, id, area, label, Corner::Capsule);
    let p = palette(ui);
    if response.hovered {
        ui.painter().fill(area, Corner::Capsule, p.wash);
    }
    let shown = if response.hovered { p.ink } else { color };
    ui.painter().icon(center, size, icon, shown);
    response
}

/// The one button of a page that stands out: filled with the color of the
/// text, whatever the song has done to the accent.
pub(super) fn pill_at(ui: &mut Ui, id: Id, at: Vec2, label: &str, icon: Option<Icon>) -> Response {
    let text = ui.layout_text(label, &TextStyle::new(14.0).weight(Weight::Semibold));
    let lead = if icon.is_some() { 33.0 } else { 16.0 };
    let area = Rect::from_min_size(at, vec2(lead + text.size.x + 16.0, PILL));
    let response = hit(ui, id, area, label, Corner::Capsule);
    let p = palette(ui);
    let strength = if response.held {
        0.78
    } else if response.hovered {
        0.9
    } else {
        1.0
    };
    ui.painter()
        .fill(area, Corner::Capsule, p.ink.fade(strength));
    let middle = area.center().y;
    if let Some(icon) = icon {
        ui.painter()
            .icon(vec2(area.min.x + 19.5, middle), 13.0, icon, p.paper);
    }
    let words = vec2(area.min.x + lead, middle - text.size.y * 0.5);
    ui.painter().text(words, &text, p.paper);
    response
}

/// Height of [`pill_at`].
pub(super) const PILL: f32 = 34.0;

/// A round button with an icon: filled like the pill, or a quiet disc.
pub(super) fn round_at(
    ui: &mut Ui,
    id: Id,
    center: Vec2,
    diameter: f32,
    icon: Icon,
    label: &str,
    filled: bool,
) -> Response {
    let area = Rect::from_center_size(center, Vec2::splat(diameter));
    let response = hit(ui, id, area, label, Corner::Capsule);
    let p = palette(ui);
    let (fill, ink) = if filled {
        (
            p.ink.fade(if response.hovered { 0.88 } else { 1.0 }),
            p.paper,
        )
    } else {
        (
            p.ink.alpha(if response.hovered { 0.2 } else { 0.12 }),
            p.ink,
        )
    };
    ui.painter().fill(area, Corner::Capsule, fill);
    // The triangle looks centered a little to the right of its box.
    let nudge = if icon == Icon::Play {
        diameter * 0.04
    } else {
        0.0
    };
    ui.painter()
        .icon(center + vec2(nudge, 0.0), diameter * 0.42, icon, ink);
    response
}

/// Places quiet controls on one line, from the right edge towards the left.
pub(super) struct Trailing {
    /// The right edge of what comes next.
    pub x: f32,
    /// The middle of the line.
    pub y: f32,
    pub gap: f32,
}

impl Trailing {
    pub fn link(&mut self, ui: &mut Ui, key: impl Hash, label: &str, color: Color) -> Response {
        let size = measure(ui, label, link_style());
        self.x -= size.x;
        let at = vec2(self.x, self.y - size.y * 0.5);
        let id = ui.make_id(key);
        let response = link_at(ui, id, at, label, link_style(), color, false);
        self.x -= self.gap;
        response
    }

    pub fn icon(&mut self, ui: &mut Ui, key: impl Hash, icon: Icon, label: &str) -> Response {
        self.x -= 20.0;
        let soft = ui.surface.secondary_color();
        let id = ui.make_id(key);
        let center = vec2(self.x + 10.0, self.y);
        let response = icon_at(ui, id, center, icon, 17.0, label, soft);
        self.x -= self.gap;
        response
    }

    /// The round arrow that checks again. The icons have none, so it is drawn
    /// here from an arc and the two strokes of its head.
    pub fn refresh(&mut self, ui: &mut Ui, key: impl Hash, label: &str) -> Response {
        self.x -= 20.0;
        let center = vec2(self.x + 10.0, self.y);
        let id = ui.make_id(key);
        let area = Rect::from_center_size(center, Vec2::splat(28.0));
        let response = hit(ui, id, area, label, Corner::Capsule);
        let p = palette(ui);
        if response.hovered {
            ui.painter().fill(area, Corner::Capsule, p.wash);
        }
        let color = if response.hovered { p.ink } else { p.soft };
        // On the 24 unit grid of the other icons, 17 points wide.
        let unit = 17.0 / 24.0;
        let corner = center + vec2(8.0, -4.5) * unit;
        let mut painter = ui.painter();
        painter.arc(center, 8.0 * unit, 1.7, 0.0, 5.49, color, color);
        painter.line(center + vec2(8.0, -8.5) * unit, corner, 1.7, color);
        painter.line(corner, center + vec2(4.0, -4.5) * unit, 1.7, color);
        self.x -= self.gap;
        response
    }

    /// Words with a small chevron after them: they open a menu.
    pub fn chooser(&mut self, ui: &mut Ui, key: impl Hash, label: &str, color: Color) -> Response {
        let words = ui.layout_text(label, &link_style());
        let wide = words.size.x + 14.0;
        self.x -= wide;
        let area = rect(self.x, self.y - words.size.y * 0.5, wide, words.size.y);
        let id = ui.make_id(key);
        let response = hit(ui, id, area.expand2(vec2(4.0, 5.0)), label, 6.0);
        let ink = ui.surface.text_color();
        let shown = if response.hovered { ink } else { color };
        ui.painter().text(area.min, &words, shown);
        let chevron = vec2(area.max.x - 5.0, self.y + 0.5);
        ui.painter().icon(chevron, 10.0, Icon::ChevronDown, shown);
        self.x -= self.gap;
        response
    }

    /// One of the two ways to show a list: its rows, or its covers side by
    /// side. The one in use is drawn in the color of the text.
    pub fn view(
        &mut self,
        ui: &mut Ui,
        key: impl Hash,
        covers: bool,
        on: bool,
        label: &str,
    ) -> Response {
        self.x -= 18.0;
        let center = vec2(self.x + 9.0, self.y);
        let id = ui.make_id(key);
        let area = Rect::from_center_size(center, Vec2::splat(26.0));
        let response = hit(ui, id, area, label, 6.0);
        let p = palette(ui);
        if response.hovered {
            ui.painter().fill(area, 6.0, p.wash);
        }
        let color = if on || response.hovered {
            p.ink
        } else {
            p.soft
        };
        if covers {
            ui.painter().icon(center, 15.0, Icon::Grid, color);
        } else {
            for step in [-5.0, 0.0, 5.0] {
                let (from, to) = (center + vec2(-6.5, step), center + vec2(6.5, step));
                ui.painter().line(from, to, 1.7, color);
            }
        }
        self.x -= self.gap;
        response
    }

    pub fn text(&mut self, ui: &mut Ui, label: &str, color: Color) {
        let size = measure(ui, label, TextStyle::new(13.0));
        self.x -= size.x;
        let at = vec2(self.x, self.y - size.y * 0.5);
        put(ui, at, label, TextStyle::new(13.0), color);
        self.x -= self.gap;
    }

    /// Room for something the page lays out itself, such as a field.
    pub fn take(&mut self, width: f32, height: f32) -> Rect {
        self.x -= width;
        let area = rect(self.x, self.y - height * 0.5, width, height);
        self.x -= self.gap;
        area
    }
}

/// The title of a page over one line of what there is to know about it. The
/// parts of that line marked `true` are news. Returns where the small tools of
/// the page go, which are `tools` points wide together: at the right of that
/// line, or on a narrow page beside the title when they are few, and under the
/// line when they are many.
pub(super) fn masthead(
    ui: &mut Ui,
    title: &str,
    dateline: &[(String, bool)],
    tools: f32,
) -> Trailing {
    let p = palette(ui);
    let width = ui.available_width();
    let narrow = width < NARROW;
    let below = narrow && tools > 120.0;
    let height = if below { 124.0 } else { 80.0 };
    let area = ui.allocate(vec2(width, height));
    let beside = if narrow && !below { tools } else { 0.0 };
    let style = TextStyle::new(typography::TITLE_LARGE)
        .weight(Weight::Bold)
        .truncate((width - beside).max(1.0));
    let size = put(ui, area.min, title, style, p.ink);
    let id = ui.make_id(("masthead", title));
    if let Some(node) = ui.access(id, Role::Heading, Rect::from_min_size(area.min, size)) {
        node.label(title);
    }
    let limit = if narrow {
        area.max.x
    } else {
        area.max.x - tools - 24.0
    };
    let (mut x, y) = (area.min.x, area.min.y + 48.0);
    for (index, (text, news)) in dateline.iter().enumerate() {
        if index > 0 {
            x += kicker(ui, vec2(x, y), "·", p.soft).x + 8.0;
        }
        let room = limit - x;
        if room < 32.0 {
            break;
        }
        let words = text.to_uppercase();
        let color = if *news { p.accent } else { p.soft };
        x += put(ui, vec2(x, y), &words, kicker_style().truncate(room), color).x + 8.0;
    }
    Trailing {
        x: area.max.x,
        y: area.min.y
            + if below {
                91.0
            } else if narrow {
                22.0
            } else {
                49.0
            },
        gap: 16.0,
    }
}

/// One of the [`tabs`].
pub(super) struct Tab<'a> {
    pub label: &'a str,
    /// How many there are, shown when it is not zero.
    pub count: usize,
    /// The count is of new things.
    pub news: bool,
    pub on: bool,
}

impl<'a> Tab<'a> {
    pub fn new(label: &'a str, on: bool) -> Self {
        Self {
            label,
            count: 0,
            news: false,
            on,
        }
    }

    pub fn count(mut self, count: usize, news: bool) -> Self {
        self.count = count;
        self.news = news;
        self
    }
}

/// Tabs set in words between two rules. Returns the one pressed, and where the
/// controls of the list go, at the right of the same line.
pub(super) fn tabs(ui: &mut Ui, key: &str, items: &[Tab<'_>]) -> (Option<usize>, Trailing) {
    let p = palette(ui);
    let width = ui.available_width();
    let area = ui.allocate(vec2(width, 44.0));
    ui.painter()
        .fill(rect(area.min.x, area.min.y, width, 1.0), 0.0, p.rule);
    ui.painter()
        .fill(rect(area.min.x, area.max.y - 1.0, width, 1.0), 0.0, p.hair);
    let number = TextStyle::new(12.0).weight(Weight::Bold);
    let cells: Vec<_> = items
        .iter()
        .map(|tab| {
            let weight = if tab.on {
                Weight::Semibold
            } else {
                Weight::Medium
            };
            let label = ui.layout_text(tab.label, &TextStyle::new(14.0).weight(weight));
            let count = (tab.count > 0).then(|| ui.layout_text(&tab.count.to_string(), &number));
            let wide = label.size.x + count.as_ref().map_or(0.0, |count| count.size.x + 6.0);
            (label, count, wide)
        })
        .collect();
    // Tabs that do not fit stand closer together before they are cut.
    let words: f32 = cells.iter().map(|cell| cell.2).sum();
    let between = (items.len().max(2) - 1) as f32;
    let gap = ((width - words) / between).clamp(10.0, 28.0);
    let mut x = area.min.x;
    let mut pressed = None;
    for (index, (tab, (label, count, wide))) in items.iter().zip(cells).enumerate() {
        let cell = rect(x, area.min.y + 1.0, wide, 42.0);
        let id = ui.make_id((key, index));
        let response = ui.interact(id, cell.expand2(vec2(gap * 0.5, 0.0)), Sense::Click);
        ui.focusable(id);
        if let Some(node) = ui.access(id, Role::Tab, cell) {
            let name = match (tab.count, tab.news) {
                (0, _) => tab.label.to_string(),
                (count, true) => format!("{}, {count} new", tab.label),
                (count, false) => format!("{}, {count}", tab.label),
            };
            node.label(name).selected(tab.on);
        }
        if response.hovered {
            ui.ctx.cursor = Cursor::Pointer;
        }
        let color = if tab.on || response.hovered {
            p.ink
        } else {
            p.soft
        };
        let middle = cell.center().y;
        ui.painter()
            .text(vec2(x, middle - label.size.y * 0.5), &label, color);
        if let Some(count) = count {
            let at = vec2(x + label.size.x + 6.0, middle - count.size.y * 0.5 + 0.5);
            let color = if tab.news { p.accent } else { p.soft };
            ui.painter().text(at, &count, color);
        }
        if tab.on {
            ui.painter()
                .fill(rect(x, area.max.y - 2.0, wide, 2.0), 0.0, p.ink);
        }
        ui.focus_ring(id, cell.expand2(vec2(6.0, -6.0)), 6.0);
        if response.clicked {
            pressed = Some(index);
        }
        x += wide + gap;
    }
    let trailing = Trailing {
        x: area.max.x,
        y: area.center().y,
        gap: 20.0,
    };
    (pressed, trailing)
}

/// A strong rule and, under it, the name of what follows in small capitals.
/// Returns where the few words at the right of that name go.
pub(super) fn section(ui: &mut Ui, label: &str) -> Trailing {
    let p = palette(ui);
    let width = ui.available_width();
    let area = ui.allocate(vec2(width, 40.0));
    ui.painter()
        .fill(rect(area.min.x, area.min.y, width, 1.0), 0.0, p.rule);
    let at = area.min + vec2(0.0, 13.0);
    let size = kicker(ui, at, label, p.ink);
    let id = ui.make_id(("section", label));
    if let Some(node) = ui.access(id, Role::Heading, Rect::from_min_size(at, size)) {
        node.label(label);
    }
    Trailing {
        x: area.max.x,
        y: area.min.y + 20.0,
        gap: 16.0,
    }
}

/// Lays out `f` once for each of `widths`, side by side with `gap` between
/// them, and takes the height of the tallest.
pub(super) fn columns(
    ui: &mut Ui,
    key: impl Hash + Copy,
    widths: &[f32],
    gap: f32,
    mut f: impl FnMut(&mut Ui, usize),
) {
    let start = ui.next_pos();
    let (mut x, mut tallest) = (start.x, 0.0_f32);
    for (index, width) in widths.iter().enumerate() {
        let area = Rect {
            min: vec2(x, start.y),
            max: vec2(x + width, ui.max_rect.max.y),
        };
        let (_, used) = ui.in_rect_sized((key, index), area, |ui| {
            ui.spacing = 0.0;
            f(ui, index);
        });
        tallest = tallest.max(used.y);
        x += width + gap;
    }
    let width = ui.available_width();
    ui.allocate(vec2(width, tallest));
}

/// The widths of a main column and of a column `rail` wide beside it, or of
/// the main column alone where that would leave it too narrow to read.
pub(super) fn with_rail(width: f32, rail: f32) -> Vec<f32> {
    let main = width - rail - GUTTER;
    if main < 420.0 {
        vec![width]
    } else {
        vec![main, rail]
    }
}

/// The width a page lays itself out in: all there is, less the room the
/// scroll bar of a window takes over what stands at the right edge.
pub(super) fn page_width(ui: &Ui) -> f32 {
    let width = ui.available_width();
    if width < NARROW {
        width
    } else {
        width - 8.0
    }
}

/// A dot before what is new.
pub(super) fn dot(ui: &mut Ui, center: Vec2) {
    let accent = ui.ctx.theme.accent;
    let area = Rect::from_center_size(center, Vec2::splat(7.0));
    ui.painter().fill(area, Corner::Capsule, accent);
}

/// Someone of the group, as the first letter of their name on a color that is
/// always the same for them.
pub(super) fn avatar(ui: &mut Ui, area: Rect, name: &str) {
    const COLORS: [Color; 6] = [
        colors::CONTENT_PINK,
        colors::CONTENT_GREEN,
        colors::CONTENT_YELLOW,
        colors::CONTENT_ORANGE,
        colors::CONTENT_CORAL,
        colors::CONTENT_BLUE,
    ];
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    name.hash(&mut hasher);
    let color = COLORS[(hasher.finish() % COLORS.len() as u64) as usize];
    ui.painter().fill(area, Corner::Capsule, color);
    let letter: String = name
        .chars()
        .find(|letter| letter.is_alphanumeric())
        .map(|letter| letter.to_uppercase().collect())
        .unwrap_or_default();
    let style = TextStyle::new((area.height() * 0.5).round()).weight(Weight::Bold);
    let layout = ui.layout_text(&letter, &style);
    ui.painter()
        .text_centered(area, &layout, colors::CANVAS_DARK, 1.0);
}

/// Two lines that say a date at a glance: a short word and a number. The word
/// is over the number for a month, and under it for a day of the week.
pub(super) fn date_block(ui: &mut Ui, area: Rect, word: &str, number: &str, word_first: bool) {
    let p = palette(ui);
    let word = ui.layout_text(&word.to_uppercase(), &kicker_style());
    let big = TextStyle::new(if word_first { 26.0 } else { 22.0 }).weight(Weight::Bold);
    let number = ui.layout_text(number, &big);
    let tall = word.size.y + number.size.y - 4.0;
    let top = area.center().y - tall * 0.5;
    let middle = area.center().x;
    let (word_y, number_y) = if word_first {
        (top, top + word.size.y - 4.0)
    } else {
        (top + number.size.y - 4.0, top)
    };
    ui.painter()
        .text(vec2(middle - word.size.x * 0.5, word_y), &word, p.soft);
    ui.painter()
        .text(vec2(middle - number.size.x * 0.5, number_y), &number, p.ink);
}

/// A day as people say it: today, yesterday, then the date, with its year
/// when that is not this one.
pub(super) fn day(date: chrono::NaiveDate) -> String {
    use chrono::Datelike;
    let today = chrono::Local::now().date_naive();
    match (today - date).num_days() {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        _ if date.year() == today.year() => date.format("%b %-d").to_string(),
        _ => date.format("%b %-d, %Y").to_string(),
    }
}

/// [`day`] for a time in seconds, empty when there is none.
pub(super) fn day_of(seconds: i64) -> String {
    if seconds <= 0 {
        return String::new();
    }
    chrono::DateTime::from_timestamp(seconds, 0)
        .map(|time| day(time.with_timezone(&chrono::Local).date_naive()))
        .unwrap_or_default()
}

/// How long ago `seconds` was, in a few words.
pub(super) fn ago(seconds: i64) -> String {
    let passed = chrono::Utc::now().timestamp() - seconds;
    match passed {
        i64::MIN..60 => "just now".into(),
        60..3600 => format!("{} min ago", passed / 60),
        3600..86_400 => format!("{} h ago", passed / 3600),
        _ => day_of(seconds),
    }
}

/// A menu that opens under something pressed, such as a link. `f` draws its
/// items and closes it with the id of `trigger` when one is chosen.
pub(super) fn menu(ui: &mut Ui, trigger: &Response, width: f32, f: impl FnMut(&mut Ui)) {
    if trigger.clicked && !ui.ctx.popup_open(trigger.id) {
        ui.ctx.set_popup(trigger.id, true);
    }
    let at = vec2(trigger.rect.min.x + 12.0, trigger.rect.max.y + 2.0);
    popup_from(ui.ctx, trigger.id, PopupFrom::Point(at), width, f);
}
