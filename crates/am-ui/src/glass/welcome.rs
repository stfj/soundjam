//! The first screens of someone who is not signed in, after the setup of an
//! iPhone: a greeting written by hand in many languages, dragged up with the
//! mouse, then the language, appearance and music service.

use rust_glass::accessibility::Role;
use rust_glass::context::{Cursor, HostCommand};
use rust_glass::geometry::{lerp, smoothstep};
use rust_glass::input::Key;
use rust_glass::paint::Painter;
use rust_glass::prelude::*;
use rust_glass::text::TextAlign;
use zeroize::Zeroize;

use super::{logo, GlassApp};
use crate::chrome::TITLE_BAR;
use crate::theme::colors;
use crate::{App, LibraryLink, Message, Screen};

mod appearance;
mod ink;
mod texts;
pub(super) mod web;

use appearance as look;
pub(crate) use texts::LANGUAGES;
use texts::{Language, GREETINGS};

/// Seconds a finished greeting stays, and seconds it takes to fade.
const HOLD: f64 = 1.5;
const FADE: f64 = 0.55;
/// Share of the window the greeting has to be dragged to open.
const OPEN_AT: f32 = 0.25;
/// Upward speed, in windows a second, that opens it whatever the distance.
const OPEN_SPEED: f32 = 0.9;
/// Size of the wallpaper, stretched over the window.
const WALLPAPER: (u32, u32) = (512, 320);
/// Widest column of text and fields, in points.
const COLUMN: f32 = 400.0;
/// Seconds the app stays closed at the start while Apple does not say whether
/// the account works.
const CHECK_LIMIT: f64 = 30.0;
/// Digits of a verification code.
const CODE_LENGTH: usize = 6;
/// Where a forgotten password is reset and a new account created.
const ACCOUNT_URL: &str = "https://account.apple.com/";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Step {
    #[default]
    Greeting,
    Language,
    /// Light or dark.
    Theme,
    Service,
    Account,
}

#[derive(Default)]
pub(super) struct Welcome {
    step: Step,
    /// Never shown: the tests of the other pages have no account.
    off: bool,
    /// The first check of the account is over: the app, or what is missing, shows.
    let_in: bool,
    /// When that check began.
    check_at: Option<f64>,
    /// The sign-in is asked, rather than another try with the saved account.
    asks_sign_in: bool,
    /// The screens were wanted in the last frame.
    wanted: bool,
    /// Nothing of the app shows behind them.
    pub(super) covers: bool,
    /// Some of them is on screen, even while they leave.
    pub(super) shown: bool,
    wallpaper: Option<ImageId>,
    greeting: usize,
    ink: Option<ink::Ink>,
    /// When the current greeting, and the current page, started.
    greeting_at: Option<f64>,
    page_at: Option<f64>,
    /// How far the greeting is up, in windows.
    lift: Spring,
    speed: f32,
    opened: bool,
    language: usize,
    email: String,
    password: String,
    asks_password: bool,
    /// The password field takes the focus as soon as it is drawn.
    focus_password: bool,
    code: String,
    /// The code was sent: its page stays until Apple has answered.
    verifying: bool,
    /// When a request was last sent. The app takes a moment to report it.
    sent_at: Option<f64>,
    attempted: bool,
    /// The temporary way in, on the web, is shown in place of the sign-in.
    web: bool,
    /// Apple's page is open to sign in on.
    browser: bool,
    /// This computer can't show Apple's page: the token is pasted instead.
    no_browser: bool,
    token: String,
}

impl Welcome {
    #[cfg(test)]
    pub(super) fn dismissed() -> Self {
        Self {
            off: true,
            ..Default::default()
        }
    }

    /// Back to the start, forgetting what was typed. Who has already signed in
    /// once goes straight to the account, in the language of the `catalog`.
    fn restart(&mut self, signed_in: bool, catalog: &str) {
        let short = |tag: &str| tag.split('-').next().map(str::to_lowercase);
        let language = LANGUAGES
            .iter()
            .position(|language| language.tag == catalog)
            .or_else(|| {
                LANGUAGES
                    .iter()
                    .position(|language| short(language.tag) == short(catalog))
            })
            .filter(|_| signed_in);
        *self = Self {
            step: if signed_in {
                Step::Account
            } else {
                Step::Greeting
            },
            language: language.unwrap_or(self.language),
            wallpaper: self.wallpaper,
            ..Default::default()
        };
    }

    /// The wallpaper is made again at the next frame that shows it.
    pub(super) fn forget_images(&mut self) {
        self.wallpaper = None;
    }

    pub(super) fn service_picker(&mut self) {
        self.password.zeroize();
        self.code.zeroize();
        self.token.zeroize();
        *self = Self {
            wanted: true,
            let_in: true,
            step: Step::Service,
            language: self.language,
            wallpaper: self.wallpaper,
            ..Default::default()
        };
    }

    fn texts(&self) -> &'static Language {
        &LANGUAGES[self.language.min(LANGUAGES.len() - 1)]
    }
}

/// Soft colors of the wallpaper: position from 0 to 1, and color.
const LIGHTS: [(f32, f32, u32); 11] = [
    (0.08, 0.05, 0x3E7F96),
    (0.50, 0.08, 0x3A7CA6),
    (0.95, 0.02, 0x2E6B9A),
    (0.72, 0.34, 0x1D66E0),
    (0.98, 0.50, 0x173F9E),
    (0.26, 0.42, 0x4F86A6),
    (0.05, 0.68, 0xD08672),
    (0.24, 0.64, 0x8F7382),
    (0.56, 0.70, 0x12276E),
    (0.16, 1.00, 0x140E26),
    (0.72, 1.00, 0x070A24),
];

fn wallpaper() -> Vec<u8> {
    let (width, height) = WALLPAPER;
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let (u, v) = (x as f32 / width as f32, y as f32 / height as f32);
            let mut sum = [0.0f32; 3];
            let mut total = 0.0;
            for (at_u, at_v, hex) in LIGHTS {
                let distance = (u - at_u).powi(2) + (v - at_v).powi(2);
                let weight = (-distance / 0.035).exp() + 1e-5;
                let color = Color::hex(hex);
                for (sum, channel) in sum.iter_mut().zip([color.r, color.g, color.b]) {
                    *sum += channel * weight;
                }
                total += weight;
            }
            // Ordered noise under one level, so the dark part shows no bands.
            let noise = ((x * 7 + y * 13) % 16) as f32 / 16.0;
            for channel in sum {
                pixels.push((channel / total * 255.0 + noise).clamp(0.0, 255.0) as u8);
            }
            pixels.push(255);
        }
    }
    pixels
}

/// Names a widget for screen readers.
fn describe(ui: &mut Ui, id: Id, role: Role, area: Rect, label: &str) {
    if let Some(node) = ui.access(id, role, area) {
        node.label(label);
    }
}

fn paragraph(ui: &mut Ui, text: &str, size: f32, weight: Weight, color: Color) {
    let style = TextStyle::new(size)
        .weight(weight)
        .wrap(ui.available_width())
        .align(TextAlign::Center);
    let layout = ui.layout_text(text, &style);
    let area = ui.allocate(vec2(ui.available_width(), layout.size.y));
    let id = ui.next_id();
    describe(ui, id, Role::Label, area, text);
    ui.painter().text(area.min, &layout, color);
}

/// Centered text that reacts to a click.
fn text_button(ui: &mut Ui, text: &str, size: f32) -> bool {
    let style = TextStyle::new(size)
        .weight(Weight::Semibold)
        .wrap(ui.available_width())
        .align(TextAlign::Center);
    let layout = ui.layout_text(text, &style);
    let response = ui.allocate_response(
        vec2(ui.available_width(), layout.size.y + 12.0),
        Sense::Click,
    );
    ui.ctx.focusable(response.id);
    describe(ui, response.id, Role::Button, response.rect, text);
    if response.hovered {
        ui.ctx.cursor = Cursor::Pointer;
    }
    let color = colors::SYSTEM_BLUE.fade(if response.held { 0.4 } else { 1.0 });
    ui.painter()
        .text(response.rect.min + vec2(0.0, 6.0), &layout, color);
    ui.focus_ring(response.id, response.rect, 8.0);
    response.clicked
}

fn spinner(ui: &mut Ui, center: Vec2, color: Color) {
    let turn = (ui.ctx.time * 5.5) as f32 % std::f32::consts::TAU;
    ui.painter()
        .arc(center, 9.0, 2.4, turn, 4.4, color.alpha(0.1), color);
    ui.ctx.request_repaint();
}

/// The large button at the bottom of a page.
fn proceed_button(ui: &mut Ui, text: &str, enabled: bool, busy: bool) -> bool {
    let size = vec2(ui.available_width(), 50.0);
    let response = ui.allocate_response(size, Sense::Click);
    let on = ui
        .ctx
        .animate_bool(response.id.with("on"), enabled, Tuning::SNAP);
    let mut fill = look::cell().lerp(colors::SYSTEM_BLUE, on);
    if response.held && enabled {
        fill = fill.lerp(Color::BLACK, 0.18);
    }
    ui.painter().fill(response.rect, 13.0, fill);
    if busy {
        spinner(ui, response.rect.center(), look::secondary());
        return false;
    }
    let layout = ui.layout_text(text, &TextStyle::new(17.0).weight(Weight::Semibold));
    ui.painter().text_centered(
        response.rect,
        &layout,
        look::disabled().lerp(Color::WHITE, on),
        1.0,
    );
    if !enabled {
        return false;
    }
    ui.ctx.focusable(response.id);
    describe(ui, response.id, Role::Button, response.rect, text);
    ui.focus_ring(response.id, response.rect, 13.0);
    if response.hovered {
        ui.ctx.cursor = Cursor::Pointer;
    }
    response.clicked
}

/// The globe above the languages, drawn line after line as on the iPhone.
fn globe(painter: &mut Painter, center: Vec2, radius: f32, drawn: f32) {
    let (color, width) = (colors::SYSTEM_BLUE, 3.0);
    let part = |from: f32, to: f32| ((drawn - from) / (to - from)).clamp(0.0, 1.0);
    let mut path = |share: f32, point: &dyn Fn(f32) -> Vec2| {
        const PIECES: usize = 40;
        for piece in 0..PIECES {
            let (from, to) = (
                piece as f32 / PIECES as f32,
                (piece + 1) as f32 / PIECES as f32,
            );
            if from >= share {
                break;
            }
            painter.line(point(from), point(to.min(share)), width, color);
        }
    };
    let turn = std::f32::consts::TAU;
    path(part(0.0, 0.6), &|t| {
        let angle = t * turn - turn * 0.25;
        center + vec2(angle.cos(), angle.sin()) * radius
    });
    path(part(0.2, 0.8), &|t| {
        let angle = t * turn - turn * 0.25;
        center + vec2(angle.cos() * radius * 0.46, angle.sin() * radius)
    });
    path(part(0.35, 0.7), &|t| {
        center + vec2(0.0, lerp(-radius, radius, t))
    });
    path(part(0.45, 0.85), &|t| {
        center + vec2(lerp(-radius, radius, t), 0.0)
    });
    for side in [-1.0, 1.0] {
        let y = side * radius * 0.5;
        let half = (radius * radius - y * y).sqrt();
        path(part(0.55, 1.0), &|t| center + vec2(lerp(-half, half, t), y));
    }
}

/// The Apple logo in its ring of dots.
fn account_badge(ui: &mut Ui) {
    let area = ui.allocate(vec2(ui.available_width(), 104.0));
    let center = area.center();
    const DOTS: usize = 20;
    for (radius, dot, shift) in [(47.0, 3.9, 0.0), (37.0, 2.5, 0.5)] {
        for index in 0..DOTS {
            let angle = (index as f32 + shift) / DOTS as f32 * std::f32::consts::TAU;
            let at = center + vec2(angle.cos(), angle.sin()) * radius;
            // Lighter towards the top, as if lit from above.
            let color = colors::SYSTEM_BLUE.lerp(Color::hex(0x8CC4F5), 0.55 - 0.45 * angle.sin());
            ui.painter().fill(
                Rect::from_center_size(at, Vec2::splat(dot * 2.0)),
                Corner::Capsule,
                color,
            );
        }
    }
    logo::draw_apple(ui, center - vec2(0.0, 1.0), 32.0, colors::SYSTEM_BLUE);
}

/// Two people side by side, the mark Apple puts next to what it does with
/// personal data.
fn privacy_mark(ui: &mut Ui) {
    let area = ui.allocate(vec2(ui.available_width(), 26.0));
    for (x, color) in [
        (-8.0, colors::SYSTEM_BLUE),
        (8.0, colors::SYSTEM_BLUE.lerp(Color::WHITE, 0.45)),
    ] {
        ui.painter()
            .icon(area.center() + vec2(x, 0.0), 22.0, Icon::User, color);
    }
}

impl GlassApp {
    /// Draws the welcome when nobody is signed in, or when the library of the
    /// account does not answer: the app needs both. Returns `true` while it
    /// hides the whole app, which then need not be drawn.
    pub(super) fn draw_welcome(&mut self, ctx: &mut Context, app: &App) -> bool {
        let signed_in = app.services.apple.read().is_some();
        let link = app.library_link;
        let account_page = matches!(app.screen, Screen::Account);
        if self.draw_first_check(ctx, app, signed_in) {
            return true;
        }
        // A new sign-in waits here for the library.
        let waiting = link == LibraryLink::Checking && self.welcome.wanted;
        let wanted = !self.welcome.off && (!signed_in || link.blocked() || waiting);
        if wanted && !self.welcome.wanted {
            let catalog = app.config().apple_music.language;
            self.welcome.restart(signed_in, &catalog);
        }
        if !signed_in || link == LibraryLink::SignInNeeded {
            self.welcome.asks_sign_in = true;
        } else if matches!(
            link,
            LibraryLink::Unreachable | LibraryLink::AuthorizationRequired
        ) {
            self.welcome.asks_sign_in = false;
        }
        if self.welcome.wanted && (!wanted || link == LibraryLink::AuthorizationRequired) {
            self.welcome.password.zeroize();
            self.welcome.code.zeroize();
            self.welcome.token.zeroize();
        }
        if !wanted && self.welcome.wanted {
            ctx.set_focus(None);
            if signed_in && account_page {
                self.send(Message::Navigate(Screen::Home));
            }
        }
        self.welcome.wanted = wanted;
        if !(wanted && self.welcome.web && self.welcome.browser) {
            self.web_signin = None;
        }
        let present = ctx.animate_bool(Id::new("welcome"), wanted, Tuning::new(0.6, 1.0));
        self.welcome.shown = present > 0.003;
        self.welcome.covers = wanted && present > 0.998;
        if !self.welcome.shown {
            if let Some(image) = self.welcome.wallpaper.take() {
                ctx.remove_image(image);
            }
            return false;
        }

        let theme = ctx.theme.clone();
        let darkness = ctx.animate_bool(Id::new("welcome-dark"), app.dark, Tuning::SMOOTH);
        look::set_darkness(darkness.clamp(0.0, 1.0));
        ctx.theme.dark = app.dark;
        ctx.theme.accent = colors::SYSTEM_BLUE;
        ctx.theme.body_size = 17.0;
        ctx.theme.control_height = 50.0;
        ctx.theme.spacing = 0.0;
        // Below the window buttons and the notifications.
        let layer = ctx.layer(Id::new("welcome"), Order::Window);
        let area = ctx
            .screen
            .translate(vec2(0.0, (present - 1.0) * ctx.screen.height()));
        let mut ui = Ui::new(ctx, layer, Id::new("welcome"), area);
        ui.interact(Id::new("welcome-floor"), area, Sense::Hover);
        self.draw_welcome_pages(&mut ui, app, area, wanted);
        if self.welcome.step == Step::Greeting {
            self.draw_greeting(&mut ui, area, wanted);
        }
        ctx.theme = theme;
        self.welcome.covers
    }

    /// The page shown when the app starts, until the saved account is known to
    /// work: neither the home nor the sign-in appears for nothing. Returns
    /// `true` while it hides the app.
    fn draw_first_check(&mut self, ctx: &mut Context, app: &App, signed_in: bool) -> bool {
        let since = *self.welcome.check_at.get_or_insert(ctx.time);
        let unknown = matches!(
            app.library_link,
            LibraryLink::Checking | LibraryLink::Delayed(_)
        );
        let checking = !self.welcome.off
            && !self.welcome.let_in
            && signed_in
            && unknown
            && ctx.time - since < CHECK_LIMIT;
        self.welcome.let_in |= !checking;
        // It dissolves over the app; the sign-in takes its place at once.
        let present = ctx.animate_bool(Id::new("first-check"), checking, Tuning::new(0.35, 1.0));
        if !checking && (present < 0.003 || !signed_in || app.library_link.blocked()) {
            return false;
        }
        look::set_darkness(if app.dark { 1.0 } else { 0.0 });
        let layer = ctx.layer(Id::new("first-check"), Order::Window);
        let area = ctx.screen;
        let mut ui = Ui::new(ctx, layer, Id::new("first-check"), area);
        if checking {
            ui.interact(Id::new("first-check-floor"), area, Sense::Hover);
        }
        ui.painter().fill(area, 0.0, look::page().alpha(present));
        let center = area.center();
        logo::icon(&mut ui, center - vec2(0.0, 26.0), 84.0, present);
        // Most of the times the answer comes before there is something to wait for.
        if checking && ui.ctx.time - since > 0.6 {
            spinner(&mut ui, center + vec2(0.0, 40.0), look::secondary());
        }
        ui.ctx.request_repaint();
        checking
    }

    fn draw_welcome_pages(&mut self, ui: &mut Ui, app: &App, area: Rect, active: bool) {
        ui.painter().fill(area, 0.0, look::page());
        if self.welcome.step == Step::Greeting && self.welcome.lift.value <= 0.001 {
            return;
        }
        if active && !self.welcome_busy(ui.ctx, app) {
            self.welcome.verifying = false;
        }
        let asks_code = (app.pending_2fa.is_some() || self.welcome.verifying)
            && self.welcome.step == Step::Account;
        if !asks_code {
            self.welcome.code.zeroize();
        }
        let current = match self.welcome.step {
            Step::Greeting | Step::Language => 0,
            Step::Theme => 1,
            Step::Service => 2,
            Step::Account if asks_code || self.welcome.web => 4,
            Step::Account => 3,
        };
        let position = ui.ctx.animate(
            Id::new("welcome-page"),
            current as f32,
            Tuning::new(0.5, 1.0),
        );
        for page in 0..5 {
            let away = page as f32 - position;
            if away <= -0.998 || away >= 0.998 {
                continue;
            }
            // The page that leaves moves less than the one that covers it.
            let shift = if away < 0.0 { away * 0.3 } else { away };
            let place = area.translate(vec2(shift * area.width(), 0.0));
            let id = Id::new(("welcome-page", page));
            if away > 0.001 {
                ui.painter()
                    .shadow(place, 0.0, 18.0, Color::black(0.18 * (1.0 - away)));
            }
            ui.painter().fill(place, 0.0, look::page());
            ui.interact(id, place, Sense::Hover);
            let active = active && page == current;
            ui.in_rect(id.0, place, |ui| match page {
                0 => self.draw_languages(ui, place, active),
                1 => self.draw_theme(ui, app, place, active),
                2 => self.draw_services(ui, place, active),
                3 if app.library_link == LibraryLink::AuthorizationRequired => {
                    self.draw_authorization(ui, app, place, active);
                }
                3 if self.welcome.asks_sign_in => self.draw_sign_in(ui, app, place, active),
                3 => self.draw_unreachable(ui, app, place, active),
                _ if self.welcome.web => self.draw_web(ui, app, place, active),
                _ => self.draw_code(ui, app, place, active),
            });
        }
    }

    // ----- greeting -----

    fn draw_greeting(&mut self, ui: &mut Ui, area: Rect, active: bool) {
        let height = area.height().max(1.0);
        let id = Id::new("welcome-greeting");
        let hint = GREETINGS[self.welcome.greeting].hint;

        // The page below rises with the pointer.
        let response = ui.interact(id, area, Sense::Drag);
        ui.ctx.focusable(id);
        describe(ui, id, Role::Button, area, hint);
        let dt = ui.ctx.dt.max(1e-3);
        let state = &mut self.welcome;
        if response.held && !state.opened {
            ui.ctx.cursor = Cursor::Grab;
            let step = -response.delta.y / height;
            let lifted = (state.lift.value + step).clamp(0.0, 1.0);
            state.lift.set(lifted);
            let blend = (dt * 18.0).min(1.0);
            state.speed = lerp(state.speed, step / dt, blend);
        } else {
            if response.released {
                state.opened |= state.lift.value > OPEN_AT || state.speed > OPEN_SPEED;
                state.speed = 0.0;
            }
            if active {
                let keys = [Key::Enter, Key::Space, Key::Up]
                    .into_iter()
                    .any(|key| ui.ctx.input.take_key(key));
                state.opened |= keys || ui.ctx.input.scroll.y < -1.0;
            }
            let target = if state.opened { 1.0 } else { 0.0 };
            if state.lift.step(target, Tuning::new(0.5, 1.0), dt) {
                ui.ctx.request_repaint();
            }
        }
        let lift = state.lift.value;
        if state.opened && lift > 0.996 {
            state.step = Step::Language;
            ui.ctx.set_focus(None);
            ui.ctx.request_repaint();
            return;
        }

        let image = match state.wallpaper {
            Some(image) => image,
            None => {
                let image = ui.ctx.add_image(WALLPAPER.0, WALLPAPER.1, wallpaper());
                state.wallpaper = Some(image);
                image
            }
        };
        let sheet = area.translate(vec2(0.0, -lift * height));
        let everything = rect(0.0, 0.0, 1.0, 1.0);
        if lift > 0.001 {
            ui.painter().shadow(sheet, 0.0, 20.0, Color::black(0.3));
        }
        ui.painter()
            .image(sheet, 0.0, image, everything, Color::WHITE);

        let (written, faded) = self.advance_greeting(ui.ctx);
        let hint = GREETINGS[self.welcome.greeting].hint;
        if let Some(ink) = &self.welcome.ink {
            let scale = ink.scale(vec2(area.width() * 0.62, (height * 0.2).min(170.0)));
            // It runs ahead of the wallpaper and dissolves on the way.
            let center = sheet.center() - vec2(0.0, height * (0.04 + lift * 0.35));
            let gone = faded.max((lift * 2.6).min(1.0));
            if gone < 1.0 {
                ink.draw(&mut ui.painter(), center, scale, written, Color::WHITE);
            }
            if gone > 0.0 && gone < 1.0 {
                // Its pieces overlap, so instead of making them transparent the
                // wallpaper comes back over them.
                let over = ink.area(center, scale).expand(2.0);
                let part = Rect {
                    min: vec2(
                        (over.min.x - sheet.min.x) / sheet.width(),
                        (over.min.y - sheet.min.y) / sheet.height(),
                    ),
                    max: vec2(
                        (over.max.x - sheet.min.x) / sheet.width(),
                        (over.max.y - sheet.min.y) / sheet.height(),
                    ),
                };
                ui.painter()
                    .image(over, 0.0, image, part, Color::white(gone));
            }
        }

        let visible = (1.0 - faded) * (1.0 - (lift * 3.0).min(1.0)) * (written * 6.0).min(1.0);
        let layout = ui.layout_text(hint, &TextStyle::new(15.0).weight(Weight::Semibold));
        let line = rect(sheet.min.x, sheet.max.y - 62.0, sheet.width(), 24.0);
        ui.painter()
            .text_centered(line, &layout, Color::white(0.92 * visible), 1.0);
        let bar =
            Rect::from_center_size(vec2(sheet.center().x, sheet.max.y - 22.0), vec2(140.0, 5.0));
        ui.painter().fill(bar, Corner::Capsule, Color::white(0.95));
    }

    /// Moves on to the next moment of the greetings: how much of the current one
    /// is written and how much of it has faded.
    fn advance_greeting(&mut self, ctx: &mut Context) -> (f32, f32) {
        let now = ctx.time;
        let state = &mut self.welcome;
        let start = *state.greeting_at.get_or_insert(now);
        let ink = state
            .ink
            .get_or_insert_with(|| ink::Ink::new(GREETINGS[state.greeting].word));
        let writing = f64::from((ink.length / 480.0).clamp(1.7, 3.4));
        let elapsed = now - start;
        if elapsed < writing {
            ctx.request_repaint();
            // The pen starts and stops gently.
            let t = (elapsed / writing) as f32;
            return (lerp(t, smoothstep(0.0, 1.0, t), 0.6), 0.0);
        }
        let rest = writing + HOLD - elapsed;
        if rest > 0.0 {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(rest));
            return (1.0, 0.0);
        }
        ctx.request_repaint();
        if elapsed >= writing + HOLD + FADE {
            state.greeting = (state.greeting + 1) % GREETINGS.len();
            state.greeting_at = Some(now);
            state.ink = None;
            return (0.0, 1.0);
        }
        (1.0, ((-rest) / FADE) as f32)
    }

    // ----- languages -----

    fn draw_languages(&mut self, ui: &mut Ui, area: Rect, active: bool) {
        let started = self.welcome.step != Step::Greeting;
        let now = ui.ctx.time;
        let drawn = if started {
            let start = *self.welcome.page_at.get_or_insert(now);
            ((now - start) / 0.9) as f32
        } else {
            0.0
        };
        if started && drawn < 1.0 {
            ui.ctx.request_repaint();
        }
        let mut chosen = None;
        column(ui, area, "welcome-languages", COLUMN, |ui| {
            ui.space((area.height() * 0.05).clamp(8.0, 56.0));
            let top = ui.allocate(vec2(ui.available_width(), 72.0));
            globe(&mut ui.painter(), top.center(), 31.0, drawn);
            ui.space(34.0);
            const ROW: f32 = 50.0;
            let width = ui.available_width();
            let list = ui.allocate(vec2(width, ROW * LANGUAGES.len() as f32));
            ui.painter().fill(list, 13.0, look::cell());
            let mask = ui.painter().add_mask(list, 13.0, false, Default::default());
            for (index, language) in LANGUAGES.iter().enumerate() {
                let row = rect(list.min.x, list.min.y + index as f32 * ROW, width, ROW);
                let id = ui.make_id(("language", index));
                let response = ui.interact(id, row, Sense::Click);
                ui.ctx.focusable(id);
                describe(ui, id, Role::Button, row, language.name);
                if response.hovered {
                    ui.ctx.cursor = Cursor::Pointer;
                }
                let lit = if response.held {
                    1.0
                } else if response.hovered {
                    0.4
                } else {
                    0.0
                };
                let lit = ui.ctx.animate(id.with("lit"), lit, Tuning::SNAP);
                ui.painter().with_mask(mask, |painter| {
                    painter.fill(row, 0.0, look::cell().lerp(look::cell_pressed(), lit));
                });
                let layout =
                    ui.layout_text(language.name, &TextStyle::new(17.0).weight(Weight::Medium));
                let text_y = row.center().y - layout.size.y * 0.5;
                ui.painter()
                    .text(vec2(row.min.x + 18.0, text_y), &layout, look::text());
                ui.painter().icon(
                    vec2(row.max.x - 20.0, row.center().y),
                    15.0,
                    Icon::ChevronRight,
                    look::disabled(),
                );
                if index > 0 {
                    let from = vec2(row.min.x + 18.0, row.min.y);
                    ui.painter()
                        .fill(rect(from.x, from.y, width - 18.0, 1.0), 0.0, look::line());
                }
                ui.focus_ring(id, row.shrink(2.0), 10.0);
                if response.clicked && active {
                    chosen = Some(index);
                }
            }
        });
        if let Some(index) = chosen {
            self.welcome.language = index;
            self.welcome.step = Step::Theme;
            ui.ctx.set_focus(None);
            self.send(Message::SetLanguage(LANGUAGES[index].tag.into()));
        }
    }

    // ----- account -----

    /// A request is on its way. The app reports it a few frames later.
    fn welcome_busy(&self, ctx: &Context, app: &App) -> bool {
        let just_sent = self
            .welcome
            .sent_at
            .is_some_and(|sent| ctx.time - sent < 0.4);
        let checking =
            app.library_link == LibraryLink::Checking && app.services.apple.read().is_some();
        app.account_busy || just_sent || checking
    }

    fn draw_authorization(&mut self, ui: &mut Ui, app: &App, area: Rect, active: bool) {
        let Some(request) = &app.library_authorization else {
            return;
        };
        let texts = self.welcome.texts();
        let busy = self.welcome_busy(ui.ctx, app);
        column(ui, area, "welcome-authorization", COLUMN, |ui| {
            ui.space(((area.height() - 460.0) * 0.4).clamp(4.0, 160.0));
            account_badge(ui);
            ui.space(18.0);
            paragraph(ui, texts.authorize_title, 28.0, Weight::Bold, look::text());
            ui.space(12.0);
            paragraph(
                ui,
                texts.authorize_text,
                16.0,
                Weight::Regular,
                look::text(),
            );
            if !request.message.is_empty() {
                ui.space(12.0);
                paragraph(ui, &request.message, 16.0, Weight::Regular, look::text());
            }
            ui.space(26.0);
            if proceed_button(ui, texts.authorize, active && !busy, busy) && active && !busy {
                self.welcome.sent_at = Some(ui.ctx.time);
                self.send(Message::ApproveLibrary(app.daap_watch_generation));
            }
            ui.space(8.0);
            if text_button(ui, texts.decline, 16.0) && active && !busy {
                self.send(Message::DisconnectAccount);
            }
            ui.space(20.0);
        });
    }

    /// The account is there, its library does not answer.
    fn draw_unreachable(&mut self, ui: &mut Ui, app: &App, area: Rect, active: bool) {
        let texts = self.welcome.texts();
        let busy = self.welcome_busy(ui.ctx, app);
        let mut retry = false;
        let mut sign_in = false;
        let mut web = false;
        column(ui, area, "welcome-unreachable", COLUMN, |ui| {
            ui.space(((area.height() - 460.0) * 0.4).clamp(4.0, 160.0));
            account_badge(ui);
            ui.space(18.0);
            let title = texts.unreachable_title;
            paragraph(ui, title, 28.0, Weight::Bold, look::text());
            ui.space(12.0);
            let text = texts.unreachable_text;
            paragraph(ui, text, 16.0, Weight::Regular, look::text());
            ui.space(34.0);
            retry = proceed_button(ui, texts.retry, !busy, busy);
            retry |= !busy && active && ui.ctx.input.take_key(Key::Enter);
            ui.space(8.0);
            sign_in = text_button(ui, texts.sign_in_again, 16.0);
            ui.space(8.0);
            web = text_button(ui, texts.web_offer, 15.0);
            if text_button(ui, "Spotify", 16.0) && active && !busy {
                self.send(crate::spotify::Action::Choose.message());
            }
            ui.space(20.0);
        });
        if !active || busy {
            return;
        }
        if web {
            self.send(Message::SignInAgain);
            self.open_web();
        } else if sign_in {
            self.send(Message::SignInAgain);
        } else if retry {
            self.welcome.sent_at = Some(ui.ctx.time);
            self.send(Message::RetryLibraryLink);
            ui.ctx.request_repaint();
        }
    }

    fn draw_services(&mut self, ui: &mut Ui, area: Rect, active: bool) {
        let mut apple = false;
        let mut spotify = false;
        column(ui, area, "welcome-service", COLUMN, |ui| {
            ui.space(((area.height() - 440.0) * 0.42).max(8.0));
            let badge = ui.allocate(vec2(ui.available_width(), 88.0));
            logo::icon(ui, badge.center(), 84.0, 1.0);
            ui.space(22.0);
            paragraph(
                ui,
                self.welcome.texts().service_title,
                28.0,
                Weight::Bold,
                look::text(),
            );
            ui.space(10.0);
            paragraph(
                ui,
                self.welcome.texts().service_hint,
                16.0,
                Weight::Regular,
                look::secondary(),
            );
            ui.space(30.0);
            apple = proceed_button(ui, "Apple Music", true, false);
            ui.space(12.0);
            spotify = proceed_button(ui, "Spotify", true, false);
            ui.space(24.0);
        });
        let back = self.back_button(ui, area);
        if !active {
            return;
        }
        if apple {
            self.welcome.step = Step::Account;
        } else if spotify {
            self.send(crate::spotify::Action::Choose.message());
        } else if back {
            self.welcome.step = Step::Theme;
        } else {
            return;
        }
        ui.ctx.set_focus(None);
        ui.ctx.request_repaint();
    }

    fn draw_sign_in(&mut self, ui: &mut Ui, app: &App, area: Rect, active: bool) {
        let texts = self.welcome.texts();
        let busy = self.welcome_busy(ui.ctx, app);
        let mut submit = false;
        let signed_in = app.services.apple.read().is_some();
        // Offered to who has trouble getting in.
        let trouble = signed_in || (self.welcome.attempted && app.error.is_some() && !busy);
        let mut web = false;
        let subtitle = if signed_in {
            texts.expired
        } else {
            texts.subtitle
        };
        column(ui, area, "welcome-account", COLUMN, |ui| {
            ui.space(((area.height() - 720.0) * 0.4).clamp(4.0, 90.0));
            account_badge(ui);
            ui.space(18.0);
            paragraph(ui, "Apple Account", 32.0, Weight::Bold, look::text());
            ui.space(12.0);
            paragraph(ui, subtitle, 16.0, Weight::Regular, look::text());
            ui.space(24.0);

            let width = ui.available_width();
            let state = &mut self.welcome;
            let email = ui.add(
                TextEdit::new(&mut state.email)
                    .hint(texts.email)
                    .width(width)
                    .flat(13.0, look::cell()),
            );
            // Another address needs its own password.
            if email.changed() && state.asks_password {
                state.asks_password = false;
                state.password.zeroize();
            }
            if state.asks_password {
                ui.space(10.0);
                let password = ui.add(
                    TextEdit::new(&mut state.password)
                        .hint(texts.password)
                        .password()
                        .width(width)
                        .flat(13.0, look::cell()),
                );
                if std::mem::take(&mut state.focus_password) {
                    ui.ctx.set_focus(Some(password.id));
                    ui.ctx.request_repaint();
                }
            }
            if let Some(error) = app
                .error
                .as_deref()
                .filter(|_| self.welcome.attempted && !busy)
            {
                ui.space(12.0);
                paragraph(ui, error, 14.0, Weight::Medium, colors::DANGER);
            }
            ui.space(10.0);
            if trouble {
                web = text_button(ui, texts.web_offer, 15.0);
            }
            if signed_in && text_button(ui, "Spotify", 16.0) && active && !busy {
                self.send(crate::spotify::Action::Choose.message());
            }
            if text_button(ui, texts.help, 15.0) {
                ui.ctx
                    .host_commands
                    .push(HostCommand::OpenUrl(ACCOUNT_URL.into()));
            }
            ui.space(22.0);
            privacy_mark(ui);
            ui.space(6.0);
            paragraph(ui, texts.privacy, 12.0, Weight::Regular, look::secondary());
            ui.space(26.0);

            let ready = self.welcome.email.contains('@')
                && (!self.welcome.asks_password || !self.welcome.password.is_empty());
            submit = proceed_button(ui, texts.proceed, ready && !busy, busy);
            submit |= ready && !busy && active && ui.ctx.input.take_key(Key::Enter);
            ui.space(20.0);
        });
        let back = self.back_button(ui, area);
        if !active {
            return;
        }
        if web && !busy {
            self.open_web();
            ui.ctx.set_focus(None);
        } else if submit && !self.welcome.asks_password {
            self.welcome.asks_password = true;
            self.welcome.focus_password = true;
            ui.ctx.request_repaint();
        } else if submit {
            self.welcome.sent_at = Some(ui.ctx.time);
            self.welcome.attempted = true;
            self.send(Message::LoginEmailChanged(self.welcome.email.clone()));
            self.send(Message::LoginPasswordChanged(
                self.welcome.password.clone().into(),
            ));
            self.send(Message::LoginSubmit);
        }
        if back && !busy {
            if signed_in {
                // Back to the account there was: maybe it answers now.
                self.send(Message::RetryLibraryLink);
            } else {
                self.send(Message::LoginCancelled);
                self.welcome.service_picker();
            }
            ui.ctx.set_focus(None);
        }
    }

    // ----- theme -----

    fn draw_theme(&mut self, ui: &mut Ui, app: &App, area: Rect, active: bool) {
        let texts = self.welcome.texts();
        let mut chosen = None;
        let mut proceed = false;
        column(ui, area, "welcome-theme", 700.0, |ui| {
            ui.space(((area.height() - 640.0) * 0.4).clamp(4.0, 90.0));
            paragraph(ui, texts.theme_title, 32.0, Weight::Bold, look::text());
            ui.space(12.0);
            let theme_text = if cfg!(windows) {
                texts.theme_text
            } else {
                texts
                    .theme_text
                    .find(". ")
                    .map_or(texts.theme_text, |i| &texts.theme_text[..=i])
            };
            paragraph(ui, theme_text, 16.0, Weight::Regular, look::text());
            ui.space(30.0);
            chosen = look::choices(ui, texts, app.appearance());
            ui.space(36.0);
            // As wide as on the other pages, below the wider row.
            let row = ui.allocate(vec2(ui.available_width(), 50.0));
            let button =
                Rect::from_center_size(row.center(), vec2(row.width().min(COLUMN), row.height()));
            proceed = ui.in_rect("proceed", button, |ui| {
                proceed_button(ui, texts.proceed, true, false)
            });
            ui.space(20.0);
        });
        let back = self.back_button(ui, area);
        if !active {
            return;
        }
        if let Some(appearance) = chosen {
            self.send(Message::SetAppearance(appearance));
        }
        // A choice reached with Tab takes the Enter for itself.
        let entered = chosen.is_none() && ui.ctx.input.take_key(Key::Enter);
        if proceed || entered {
            self.welcome.step = Step::Service;
            ui.ctx.set_focus(None);
            ui.ctx.request_repaint();
        } else if back {
            self.welcome.step = Step::Language;
        }
    }

    fn draw_code(&mut self, ui: &mut Ui, app: &App, area: Rect, active: bool) {
        let texts = self.welcome.texts();
        let busy = self.welcome_busy(ui.ctx, app);
        let before = self.welcome.code.len();
        let sms = app.pending_2fa.as_ref().and_then(|p| p.sms.as_ref());
        let mut by_sms = false;
        let mut web = false;
        if active && !busy {
            let typed = std::mem::take(&mut ui.ctx.input.text);
            let code = &mut self.welcome.code;
            code.extend(typed.chars().filter(char::is_ascii_digit));
            code.truncate(CODE_LENGTH);
            if ui.ctx.input.take_key(Key::Backspace) {
                code.pop();
            }
        }
        // A TV has no keys for the digits until its keyboard is up.
        let short = self.welcome.code.len() < CODE_LENGTH;
        if active && !busy && ui.ctx.remote && short && ui.ctx.input.take_key(Key::Enter) {
            ui.ctx.open_remote_keyboard();
        }
        let complete = self.welcome.code.len() == CODE_LENGTH;
        // The last digit sends the code by itself.
        let mut submit = complete && before < CODE_LENGTH;
        let mut code_row = Rect::NOTHING;
        column(ui, area, "welcome-code", COLUMN, |ui| {
            ui.space(((area.height() - 560.0) * 0.4).clamp(4.0, 120.0));
            account_badge(ui);
            ui.space(18.0);
            paragraph(ui, texts.code_title, 28.0, Weight::Bold, look::text());
            ui.space(12.0);
            match sms {
                Some(phone) => {
                    paragraph(ui, texts.sms_text, 16.0, Weight::Regular, look::text());
                    if !phone.number.is_empty() {
                        ui.space(6.0);
                        let number = phone.number.as_str();
                        paragraph(ui, number, 16.0, Weight::Semibold, look::text());
                    }
                }
                None => paragraph(ui, texts.code_text, 16.0, Weight::Regular, look::text()),
            }
            ui.space(28.0);

            let row = ui.allocate(vec2(ui.available_width(), 58.0));
            code_row = row;
            const GAP: f32 = 9.0;
            let width = ((row.width() + GAP) / CODE_LENGTH as f32 - GAP).min(48.0);
            let total = (width + GAP) * CODE_LENGTH as f32 - GAP;
            let left = row.center().x - total * 0.5;
            let id = ui.next_id();
            if let Some(node) = ui.access(id, Role::TextInput, row) {
                node.label(texts.code_title)
                    .value(self.welcome.code.clone());
            }
            let mut digits = self.welcome.code.chars();
            for index in 0..CODE_LENGTH {
                let cell = rect(
                    left + index as f32 * (width + GAP),
                    row.min.y,
                    width,
                    row.height(),
                );
                ui.painter().fill(cell, 11.0, look::cell());
                if index == before.min(CODE_LENGTH - 1) && !busy {
                    ui.painter().stroke(cell, 11.0, 2.0, colors::SYSTEM_BLUE);
                }
                if let Some(digit) = digits.next() {
                    let layout = ui.layout_text(
                        digit.encode_utf8(&mut [0; 4]),
                        &TextStyle::new(26.0).weight(Weight::Semibold),
                    );
                    ui.painter().text_centered(cell, &layout, look::text(), 1.0);
                }
            }
            ui.space(34.0);
            submit |= proceed_button(ui, texts.proceed, complete && !busy, busy);
            submit |= complete && active && ui.ctx.input.take_key(Key::Enter);
            if sms.is_none() {
                ui.space(10.0);
                by_sms = text_button(ui, texts.sms_button, 15.0) && !busy;
            }
            ui.space(6.0);
            web = text_button(ui, texts.web_offer, 15.0) && !busy;
            ui.space(20.0);
        });
        // A phone has no field here to tap: the cells of the digits do it.
        if active
            && !busy
            && ui.ctx.screen_keyboard
            && ui.ctx.input.released
            && ui.ctx.input.pointer.is_some_and(|p| code_row.contains(p))
        {
            ui.ctx.open_remote_keyboard();
        }
        let back = self.back_button(ui, area);
        if !active || busy {
            return;
        }
        if web {
            self.welcome.code.zeroize();
            self.send(Message::LoginCancelled);
            self.open_web();
        } else if submit {
            self.welcome.sent_at = Some(ui.ctx.time);
            self.welcome.verifying = true;
            self.send(Message::LoginCodeChanged(self.welcome.code.clone().into()));
            self.send(Message::LoginCodeSubmit);
            ui.ctx.request_repaint();
        } else if by_sms {
            self.welcome.code.zeroize();
            self.send(Message::LoginSendSms);
        } else if back {
            self.send(Message::LoginCancelled);
        }
    }

    fn back_button(&self, ui: &mut Ui, area: Rect) -> bool {
        let text = self.welcome.texts().back;
        let layout = ui.layout_text(text, &TextStyle::new(17.0).weight(Weight::Medium));
        let place = rect(
            area.min.x + 12.0,
            area.min.y + TITLE_BAR + 2.0,
            layout.size.x + 38.0,
            34.0,
        );
        let id = ui.make_id("back");
        let response = ui.interact(id, place, Sense::Click);
        ui.ctx.focusable(id);
        describe(ui, id, Role::Button, place, text);
        if response.hovered {
            ui.ctx.cursor = Cursor::Pointer;
        }
        let color = colors::SYSTEM_BLUE.fade(if response.held { 0.4 } else { 1.0 });
        let middle = place.center().y;
        let mut painter = ui.painter();
        painter.icon(
            vec2(place.min.x + 14.0, middle),
            20.0,
            Icon::ChevronLeft,
            color,
        );
        painter.text(
            vec2(place.min.x + 26.0, middle - layout.size.y * 0.5),
            &layout,
            color,
        );
        ui.focus_ring(id, place, 8.0);
        response.clicked
    }
}

/// The scrolling column of a page, below the strip that moves the window.
fn column(ui: &mut Ui, area: Rect, id: &'static str, widest: f32, f: impl FnOnce(&mut Ui)) {
    const TOP: f32 = TITLE_BAR + 36.0;
    let view = Rect {
        min: area.min + vec2(0.0, TOP),
        max: area.max,
    };
    let width = (area.width() - 48.0).clamp(120.0, widest);
    ui.in_rect(id, view, |ui| {
        ScrollArea::new()
            .id(id)
            .content_width(width)
            .insets(4.0, 24.0)
            .fade(16.0, 24.0)
            .show(ui, |ui| {
                ui.spacing = 0.0;
                f(ui);
            });
    });
}

#[cfg(test)]
mod tests;
