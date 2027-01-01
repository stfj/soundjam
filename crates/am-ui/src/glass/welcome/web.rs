//! The temporary way in for who can't sign in: Apple's own web player, where
//! the listener signs in, and from which the app takes the token of the
//! account. What the player of Apple's apps can do is not there.

use std::sync::Arc;

use parking_lot::Mutex;
use rust_glass::context::HostCommand;
use rust_glass::input::Key;
use rust_glass::prelude::*;
use zeroize::Zeroize;

use super::super::GlassApp;
use super::{
    account_badge, appearance as look, column, paragraph, proceed_button, text_button, COLUMN,
};
use crate::chrome::TITLE_BAR;
use crate::theme::colors;
use crate::{App, Message};

const WEB_PLAYER: &str = "https://music.apple.com/";
/// Height of the strip above Apple's page, where the way back is.
const HEADER: f32 = TITLE_BAR + 44.0;

/// Apple's page, over the window, until the listener is signed in on it.
pub(crate) struct SignInView {
    /// The token the page has found, if it has.
    token: Arc<Mutex<Option<String>>>,
    page: page::Page,
}

impl GlassApp {
    pub(super) fn open_web(&mut self) {
        self.welcome.web = true;
        self.welcome.browser = false;
        // The words of the sign-in that failed stay behind.
        self.welcome.attempted = false;
        self.welcome.password.zeroize();
    }

    pub(super) fn draw_web(&mut self, ui: &mut Ui, app: &App, area: Rect, active: bool) {
        if self.welcome.browser {
            return self.draw_browser(ui, app, area, active);
        }
        let texts = self.welcome.texts();
        let busy = self.welcome_busy(ui.ctx, app);
        let paste = !page::AVAILABLE || self.welcome.no_browser;
        let (mut open, mut connect) = (false, false);
        column(ui, area, "welcome-web", COLUMN, |ui| {
            ui.space(((area.height() - 620.0) * 0.4).clamp(4.0, 90.0));
            account_badge(ui);
            ui.space(18.0);
            paragraph(ui, texts.web_title, 28.0, Weight::Bold, look::text());
            ui.space(12.0);
            paragraph(ui, texts.web_text, 16.0, Weight::Regular, look::text());
            ui.space(22.0);
            if let Some(error) = app
                .error
                .as_deref()
                .filter(|_| self.welcome.attempted && !busy)
            {
                paragraph(ui, error, 14.0, Weight::Medium, colors::DANGER);
                ui.space(12.0);
            }
            if paste {
                paragraph(
                    ui,
                    texts.web_paste,
                    14.0,
                    Weight::Regular,
                    look::secondary(),
                );
                ui.space(6.0);
                if text_button(ui, "music.apple.com", 15.0) {
                    ui.ctx
                        .host_commands
                        .push(HostCommand::OpenUrl(WEB_PLAYER.into()));
                }
                ui.space(10.0);
                let width = ui.available_width();
                ui.add(
                    TextEdit::new(&mut self.welcome.token)
                        .hint("media-user-token")
                        .password()
                        .width(width)
                        .flat(13.0, look::cell()),
                );
                ui.space(16.0);
                let ready = !self.welcome.token.trim().is_empty();
                connect = proceed_button(ui, texts.proceed, ready && !busy, busy);
                connect |= ready && !busy && active && ui.ctx.input.take_key(Key::Enter);
            } else {
                open = proceed_button(ui, texts.web_open, !busy, busy);
            }
            ui.space(20.0);
        });
        let back = self.back_button(ui, area);
        if !active || busy {
            return;
        }
        if open {
            self.welcome.browser = true;
            ui.ctx.request_repaint();
        } else if connect {
            let token = std::mem::take(&mut self.welcome.token);
            self.connect_web(ui.ctx.time, token.trim().to_string());
        } else if back {
            self.welcome.web = false;
            self.welcome.token.zeroize();
            ui.ctx.set_focus(None);
        }
    }

    fn connect_web(&mut self, now: f64, token: String) {
        self.welcome.sent_at = Some(now);
        self.welcome.attempted = true;
        self.send(Message::ConnectWeb(token.into()));
    }

    /// The strip with the way back, and Apple's page below it.
    fn draw_browser(&mut self, ui: &mut Ui, app: &App, area: Rect, active: bool) {
        if self.back_button(ui, area) && active {
            self.welcome.browser = false;
            self.web_signin = None;
            return;
        }
        // Placed once the page has stopped sliding.
        if !active || (area.min.x - ui.ctx.screen.min.x).abs() > 0.5 {
            ui.ctx.request_repaint();
            return;
        }
        let scale = ui.ctx.pixels_per_point;
        let bounds = [
            (area.min.x * scale).round() as i32,
            ((area.min.y + HEADER) * scale).round() as i32,
            (area.width() * scale).round() as i32,
            ((area.height() - HEADER).max(1.0) * scale).round() as i32,
        ];
        match &mut self.web_signin {
            Some(view) => {
                view.page.place(bounds);
                let token = view.token.lock().take();
                if let Some(token) = token {
                    self.welcome.browser = false;
                    self.web_signin = None;
                    self.connect_web(ui.ctx.time, token);
                    ui.ctx.request_repaint();
                }
            }
            None => {
                let token = Arc::new(Mutex::new(None));
                let found = token.clone();
                let waker = self.waker.clone();
                let tell = move |value| {
                    *found.lock() = Some(value);
                    if let Some(waker) = waker.lock().as_ref() {
                        waker.wake();
                    }
                };
                let data = app.services.paths.cache_dir.join("web-sign-in");
                let page = match self.window {
                    Some(window) => page::Page::new(window, bounds, data, tell),
                    None => Err("no window".into()),
                };
                match page {
                    Ok(page) => self.web_signin = Some(SignInView { token, page }),
                    Err(error) => {
                        tracing::warn!(%error, "Apple's page can't be shown");
                        self.welcome.browser = false;
                        self.welcome.no_browser = true;
                        ui.ctx.request_repaint();
                    }
                }
            }
        }
    }
}

#[cfg(windows)]
mod page {
    use std::path::PathBuf;

    use rust_glass::winit::raw_window_handle::{HandleError, HasWindowHandle, WindowHandle};
    use wry::dpi::{PhysicalPosition, PhysicalSize};
    use wry::{NewWindowResponse, WebContext, WebView, WebViewBuilder};

    pub const AVAILABLE: bool = true;

    /// Tells the app the token of the account as soon as the player has one.
    const SCRIPT: &str = r"(() => {
        if (location.hostname !== 'music.apple.com') return;
        const timer = setInterval(() => {
            const cookie = document.cookie.match(/(?:^|; )media-user-token=([^;]+)/);
            let token = cookie && cookie[1];
            if (!token) {
                try { token = window.MusicKit.getInstance().musicUserToken; } catch (_) {}
            }
            if (token) {
                clearInterval(timer);
                window.ipc.postMessage(token);
            }
        }, 500);
    })();";

    pub struct Page {
        // Dropped before the context it was made with.
        view: WebView,
        _context: WebContext,
        bounds: [i32; 4],
    }

    struct Parent(crate::chrome::WindowHandle);

    impl HasWindowHandle for Parent {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            self.0.borrowed()
        }
    }

    fn area([x, y, width, height]: [i32; 4]) -> wry::Rect {
        wry::Rect {
            position: PhysicalPosition::new(x, y).into(),
            size: PhysicalSize::new(width, height).into(),
        }
    }

    /// Pages of Apple only, the ones of its sign-in too.
    fn of_apple(address: &str) -> bool {
        address == "about:blank"
            || url::Url::parse(address).is_ok_and(|url| {
                url.scheme() == "https"
                    && url
                        .host_str()
                        .is_some_and(|host| host == "apple.com" || host.ends_with(".apple.com"))
            })
    }

    impl Page {
        pub fn new(
            window: crate::chrome::WindowHandle,
            bounds: [i32; 4],
            data: PathBuf,
            tell: impl Fn(String) + 'static,
        ) -> Result<Self, String> {
            let mut context = WebContext::new(Some(data));
            let view = WebViewBuilder::new_with_web_context(&mut context)
                .with_bounds(area(bounds))
                // Nothing of the sign-in stays on the disk.
                .with_incognito(true)
                .with_focused(true)
                .with_devtools(false)
                .with_initialization_script(SCRIPT)
                .with_navigation_handler(|url| of_apple(&url))
                .with_new_window_req_handler(|url, _| {
                    if of_apple(&url) {
                        NewWindowResponse::Allow
                    } else {
                        NewWindowResponse::Deny
                    }
                })
                .with_ipc_handler(move |message| {
                    if message.uri().host() == Some("music.apple.com") {
                        tell(message.body().clone());
                    }
                })
                .with_url(super::WEB_PLAYER)
                .build_as_child(&Parent(window))
                .map_err(|error| error.to_string())?;
            Ok(Self {
                view,
                _context: context,
                bounds,
            })
        }

        pub fn place(&mut self, bounds: [i32; 4]) {
            if self.bounds != bounds {
                self.bounds = bounds;
                let _ = self.view.set_bounds(area(bounds));
            }
        }
    }

    impl Drop for Page {
        fn drop(&mut self) {
            // The keys go back to the window of the app.
            let _ = self.view.focus_parent();
        }
    }
}

#[cfg(not(windows))]
mod page {
    use std::path::PathBuf;

    pub const AVAILABLE: bool = false;

    pub struct Page;

    impl Page {
        pub fn new(
            _: crate::chrome::WindowHandle,
            _: [i32; 4],
            _: PathBuf,
            _: impl Fn(String) + 'static,
        ) -> Result<Self, String> {
            Err("not supported on this system".into())
        }

        pub fn place(&mut self, _: [i32; 4]) {}
    }
}
