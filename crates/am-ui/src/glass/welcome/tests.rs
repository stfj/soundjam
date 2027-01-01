use std::sync::Arc;

use rust_glass::headless::Headless;
use rust_glass::input::Event;
use tokio::sync::mpsc::UnboundedReceiver;

use super::super::preview_tests::{preview_app, services};
use super::*;

const FRAME: f64 = 1.0 / 60.0;

struct Stage {
    app: GlassApp,
    messages: UnboundedReceiver<Message>,
    headless: Headless,
    size: (u32, u32),
    density: f32,
}

impl Stage {
    async fn new(width: u32, height: u32, density: f32) -> Self {
        let mut app = preview_app(services().await);
        let (input, messages) = tokio::sync::mpsc::unbounded_channel();
        app.input = input;
        app.welcome = Welcome::default();
        app.app.lock().now = None;
        let size = (
            (width as f32 * density) as u32,
            (height as f32 * density) as u32,
        );
        let mut headless = Headless::new(size.0, size.1, density).expect("GPU headless renderer");
        rust_glass::App::setup(&mut app, &mut headless.ctx);
        Self {
            app,
            messages,
            headless,
            size,
            density,
        }
    }

    /// Runs frames, applying to the app what the interface asks for. The
    /// sign-in itself is never started.
    fn step(&mut self, events: &[Event]) -> Vec<String> {
        self.headless.step(&mut self.app, FRAME, events);
        let mut sent = Vec::new();
        while let Ok(message) = self.messages.try_recv() {
            match message {
                Message::ApproveLibrary(_) => sent.push("authorize".into()),
                Message::DisconnectAccount => sent.push("decline".into()),
                Message::LoginSubmit => sent.push("submit".to_string()),
                Message::LoginCodeSubmit => sent.push("code".to_string()),
                Message::LoginSendSms => sent.push("sms".to_string()),
                Message::ConnectWeb(_) => sent.push("web".to_string()),
                Message::Spotify(_)
                | Message::TogglePlay
                | Message::SetLanguage(_)
                | Message::LoginEmailChanged(_)
                | Message::LoginPasswordChanged(_)
                | Message::LoginCodeChanged(_)
                | Message::SetAppearance(_)
                | Message::SignInAgain
                | Message::LoginCancelled
                | Message::Navigate(_) => drop(self.app.app.lock().update(message)),
                _ => {}
            }
        }
        sent
    }

    fn wait(&mut self, seconds: f64) {
        for _ in 0..(seconds / FRAME) as usize {
            self.step(&[]);
        }
    }

    /// Clicks the widget with this name, as a screen reader would find it.
    fn click(&mut self, label: &str) -> Vec<String> {
        self.headless.ctx.set_accessibility(true);
        self.step(&[]);
        let node = self
            .headless
            .ctx
            .access_nodes()
            .iter()
            .rev()
            .find(|node| node.label == label)
            .unwrap_or_else(|| panic!("no widget called {label}"));
        let at = node.rect.center();
        let mut sent = self.step(&[Event::PointerMoved(at)]);
        sent.extend(self.step(&[Event::PointerDown]));
        sent.extend(self.step(&[Event::PointerUp]));
        sent.extend(self.step(&[]));
        sent
    }

    /// Drags from the bottom of the window up by `distance`, slowly.
    fn drag(&mut self, distance: f32) {
        let (x, y) = (
            self.size.0 as f32 / self.density * 0.5,
            self.size.1 as f32 / self.density - 40.0,
        );
        self.step(&[Event::PointerMoved(vec2(x, y))]);
        self.step(&[Event::PointerDown]);
        for step in 1..=60 {
            let up = distance * step as f32 / 60.0;
            self.step(&[Event::PointerMoved(vec2(x, y - up))]);
        }
        // The pointer rests, so only the distance counts.
        self.wait(0.5);
    }

    fn save(&self, name: &str) {
        let directory =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-previews");
        std::fs::create_dir_all(&directory).expect("preview directory");
        image::save_buffer(
            directory.join(format!("{name}.png")),
            &self.headless.pixels(),
            self.size.0,
            self.size.1,
            image::ColorType::Rgba8,
        )
        .expect("save UI preview");
    }

    /// As if the account had just been connected. Nothing goes to the network.
    fn sign_in(&mut self) {
        let client = am_applemusic::AppleClient::new(Default::default()).expect("client");
        let app = self.app.app.lock();
        *app.services.apple.write() = Some(Arc::new(client));
    }

    fn finish(self) {
        let services = Arc::clone(&self.app.app.lock().services);
        services.engine.shutdown();
    }
}

#[tokio::test]
#[ignore = "requires a GPU"]
async fn the_cloud_authorization_requires_a_current_explicit_click() {
    let mut stage = Stage::new(1200, 800, 1.0).await;
    stage.sign_in();
    let store = am_auth::store::StoreSession::new("device", "account", "token", "us");
    let reply = plist::to_value(&serde_json::json!({"dialog": {
        "kind": "authorization", "message": "Allow library access?",
        "okButtonAction": {"kind":"Goto", "url":"https://buy.itunes.apple.com/approve"}
    }}))
    .unwrap();
    let Err(am_cloudsync::CloudSyncError::AuthorizationRequired(request)) =
        am_cloudsync::account::library_reply(&reply, &store)
    else {
        panic!("missing prompt")
    };
    {
        let mut app = stage.app.app.lock();
        app.library_authorization = Some(request);
        app.library_link = LibraryLink::AuthorizationRequired;
        assert!(app.start_daap_watch().is_none());
        drop(app.update(Message::RetryLibraryLink));
        let stale = app.daap_watch_generation.wrapping_add(1);
        drop(app.update(Message::ApproveLibrary(stale)));
        assert!(app.library_authorization.is_some());
        assert!(!app.daap_watch_running);
    }
    for _ in 0..90 {
        assert!(stage.step(&[]).is_empty());
    }
    assert!(stage.app.welcome.covers);
    assert!(stage.step(&[Event::Key(Key::Enter)]).is_empty());
    // Stage captures each choice without executing the returned task.
    assert_eq!(stage.click("Decline and Sign Out"), ["decline"]);
    assert_eq!(stage.click("Authorize Device"), ["authorize"]);
    {
        let mut app = stage.app.app.lock();
        let generation = app.daap_watch_generation;
        drop(app.update(Message::ApproveLibrary(generation)));
        assert!(app.library_authorization.is_none());
        assert!(app.daap_watch_running);
        assert_eq!(app.library_link, LibraryLink::Checking);
    }
    stage.finish();
}

#[tokio::test]
#[ignore = "requires a GPU"]
async fn the_greeting_opens_only_when_dragged_far_enough() {
    let mut stage = Stage::new(1200, 800, 1.0).await;
    stage.wait(0.5);
    assert!(stage.app.welcome.covers);

    stage.drag(100.0);
    assert!((stage.app.welcome.lift.value - 0.125).abs() < 0.01);
    stage.step(&[Event::PointerUp]);
    stage.wait(1.5);
    assert_eq!(stage.app.welcome.step, Step::Greeting);
    assert!(stage.app.welcome.lift.value < 0.01);

    stage.drag(320.0);
    stage.step(&[Event::PointerUp]);
    stage.wait(1.5);
    assert_eq!(stage.app.welcome.step, Step::Language);
    stage.finish();
}

#[tokio::test]
#[ignore = "requires a GPU"]
async fn spotify_compact_layout() {
    let mut stage = Stage::new(390, 600, 1.0).await;
    stage.app.app.lock().dark = true;
    stage.wait(0.2);
    stage.app.welcome.step = Step::Service;
    stage.wait(1.);
    stage.click("Spotify");
    stage.wait(0.2);
    stage.save("spotify-small-setup");
    let dir = tempfile::tempdir().unwrap();
    stage.app.app.lock().spotify = crate::spotify::Spotify::fixture(dir.path());
    stage.wait(0.2);
    stage.save("spotify-small-player");
    stage.step(&[Event::Key(Key::Space)]);
    assert!(stage.app.app.lock().spotify.controlling);
    stage.click("Albums");
    stage.wait(0.2);
    assert_eq!(
        stage.app.app.lock().spotify.page.view,
        crate::spotify::View::Albums
    );
    stage.finish();
}

#[tokio::test]
#[ignore = "requires a GPU"]
async fn spotify_starts_without_an_apple_account_and_can_go_back() {
    let mut stage = Stage::new(980, 740, 1.0).await;
    stage.wait(0.2);
    stage.app.welcome.step = Step::Service;
    stage.wait(1.2);
    stage.save("spotify-picker");
    stage.click("Spotify");
    stage.wait(0.4);
    assert!(stage.app.app.lock().spotify.visible);
    stage.save("spotify-setup");
    stage.click("Continue in Browser");
    assert!(stage.app.app.lock().spotify.error.is_some());
    assert!(!stage.app.app.lock().spotify.authorizing());
    stage.click("Back");
    stage.wait(0.4);
    assert!(!stage.app.app.lock().spotify.visible);
    assert_eq!(stage.app.welcome.step, Step::Service);
    assert!(stage.app.app.lock().services.apple.read().is_none());
    let dir = tempfile::tempdir().unwrap();
    stage.app.app.lock().spotify = crate::spotify::Spotify::fixture(dir.path());
    stage.wait(0.5);
    stage.save("spotify-player");
    stage.click("Search");
    stage.wait(0.2);
    assert!(matches!(
        stage.app.app.lock().spotify.page.view,
        crate::spotify::View::Search(..)
    ));
    stage.save("spotify-search");
    stage.click("Sign Out");
    stage.wait(0.3);
    stage.click("Sign Out");
    stage.wait(0.5);
    assert!(!stage.app.app.lock().spotify.visible);
    assert_eq!(stage.app.welcome.step, Step::Service);
    stage.finish();
}

#[tokio::test]
#[ignore = "requires a GPU"]
async fn a_language_leads_to_the_sign_in_and_its_code() {
    let mut stage = Stage::new(1200, 800, 1.0).await;
    stage.wait(0.2);
    stage.step(&[Event::Key(Key::Enter)]);
    stage.wait(1.5);
    assert_eq!(stage.app.welcome.step, Step::Language);

    stage.click("Français");
    stage.wait(1.2);
    assert_eq!(stage.app.welcome.step, Step::Theme);
    stage.click("Sombre");
    stage.wait(0.6);
    assert!(stage.app.app.lock().dark);
    stage.click("Automatique");
    let config = stage.app.app.lock().config();
    assert!(config.ui.follow_system_theme);
    stage.click("Clair");
    let config = stage.app.app.lock().config();
    assert!(!config.ui.follow_system_theme && !config.ui.dark);
    stage.step(&[Event::Key(Key::Enter)]);
    stage.wait(1.2);
    assert_eq!(stage.app.welcome.step, Step::Service);
    stage.click("Apple Music");
    stage.wait(1.2);
    assert_eq!(stage.app.welcome.step, Step::Account);
    let language = stage.app.app.lock().config().apple_music.language;
    assert_eq!(language, "fr-FR");

    // Nothing is sent before both the address and the password are there.
    stage.click("E-mail");
    stage.step(&[Event::Text("nom@example.com".into())]);
    assert!(stage.step(&[Event::Key(Key::Enter)]).is_empty());
    stage.wait(0.2);
    assert!(stage.app.welcome.asks_password);
    stage.step(&[Event::Text("secret".into())]);
    assert_eq!(stage.app.welcome.password, "secret");
    assert_eq!(stage.step(&[Event::Key(Key::Enter)]), ["submit"]);
    {
        let app = stage.app.app.lock();
        assert_eq!(app.login_email, "nom@example.com");
        assert_eq!(app.login_password, "secret");
    }
    // A second Enter does not start a second sign-in.
    assert!(stage.step(&[Event::Key(Key::Enter)]).is_empty());

    stage.app.app.lock().error = Some("mot de passe refusé".into());
    stage.wait(1.0);
    stage.save("welcome-error");
    stage.app.app.lock().pending_2fa = Some(am_auth::PendingTwoFactor {
        identity_token: String::new(),
        validate_url: String::new(),
        code_sent: true,
        sms: None,
    });
    stage.wait(1.2);
    assert!(stage.step(&[Event::Text("12 34".into())]).is_empty());
    stage.wait(0.2);
    stage.save("welcome-code");
    // The code did not arrive: it can be asked by SMS.
    assert_eq!(stage.click("Aucun code reçu ? Envoyer un SMS"), ["sms"]);
    assert!(stage.app.welcome.code.is_empty());
    if let Some(pending) = stage.app.app.lock().pending_2fa.as_mut() {
        pending.sms = Some(am_auth::PhoneNumber {
            id: 1,
            number: "+39 ••• ••• ••42".into(),
            mode: "sms".into(),
        });
    }
    stage.wait(1.0);
    stage.save("welcome-code-sms");
    assert!(stage.step(&[Event::Text("1234".into())]).is_empty());
    assert_eq!(stage.step(&[Event::Text("56".into())]), ["code"]);
    assert_eq!(stage.app.app.lock().login_code, "123456");

    // The accepted code: the page waits there for the account to connect.
    let accepted = Message::LoginStarted(Ok(am_auth::Outcome::Done(am_auth::SignedIn {
        media_user_token: "token".into(),
        storefront: None,
        display_name: None,
        store: None,
        store_windows: None,
        store_warning: None,
    })));
    drop(stage.app.app.lock().update(accepted));
    assert!(stage.app.app.lock().pending_2fa.is_none());
    stage.wait(1.2);
    assert!(stage.app.app.lock().account_busy);
    assert_eq!(stage.app.welcome.code, "123456");
    stage.save("welcome-code-sent");

    // The connection fails: back to the password, with the reason.
    {
        let mut app = stage.app.app.lock();
        app.account_busy = false;
        app.error = Some("sign-in failed".into());
    }
    stage.wait(1.2);
    assert!(stage.app.welcome.code.is_empty() && !stage.app.welcome.verifying);
    stage.save("welcome-code-failed");

    // Connected after a code: the app takes over.
    stage.app.welcome.verifying = true;
    stage.sign_in();
    stage.app.app.lock().library_link = LibraryLink::Ready;
    stage.wait(2.0);
    assert!(!stage.app.welcome.shown);
    assert!(stage.app.welcome.password.is_empty());
    stage.finish();
}

#[tokio::test]
#[ignore = "requires a GPU"]
async fn the_app_stays_closed_without_the_library() {
    let mut stage = Stage::new(1200, 800, 1.0).await;
    stage
        .app
        .app
        .lock()
        .services
        .config
        .lock()
        .apple_music
        .language = "it-IT".into();
    stage.sign_in();
    // While the first connection is made neither the app nor the sign-in shows,
    // not even when Apple asks to wait.
    stage.wait(1.0);
    assert!(!stage.app.welcome.let_in && !stage.app.welcome.shown);
    stage.save("first-check");
    stage.app.app.lock().library_link = LibraryLink::Delayed(1);
    stage.wait(1.0);
    assert!(!stage.app.welcome.let_in);

    stage.app.app.lock().library_link = LibraryLink::Unreachable;
    stage.wait(1.5);
    assert!(stage.app.welcome.covers);
    stage.save("welcome-unreachable");
    stage.click("Accedi di nuovo");
    assert_eq!(stage.app.app.lock().library_link, LibraryLink::SignInNeeded);
    stage.wait(0.5);
    stage.save("welcome-expired");

    // The new account is there: it still waits for the library.
    stage.app.app.lock().library_link = LibraryLink::Checking;
    stage.wait(1.0);
    assert!(stage.app.welcome.covers);
    // Overloaded, it does not keep out who has just signed in.
    stage.app.app.lock().library_link = LibraryLink::Delayed(1);
    stage.wait(2.0);
    assert!(!stage.app.welcome.shown);
    stage.finish();
}

#[tokio::test]
#[ignore = "requires a GPU"]
async fn the_first_check_ends_in_the_app_or_in_the_sign_in() {
    let mut stage = Stage::new(1200, 800, 1.0).await;
    stage.sign_in();
    stage.wait(0.5);
    stage.app.app.lock().library_link = LibraryLink::Ready;
    stage.wait(1.0);
    assert!(stage.app.welcome.let_in && !stage.app.welcome.shown);
    stage.finish();

    // Refused: the sign-in is there at once, without the app in between.
    let mut stage = Stage::new(1200, 800, 1.0).await;
    stage.sign_in();
    stage.wait(0.5);
    stage.app.app.lock().library_link = LibraryLink::SignInNeeded;
    stage.step(&[]);
    assert!(stage.app.welcome.covers && stage.app.welcome.asks_sign_in);
    stage.finish();

    // Without an answer it does not wait forever.
    let mut stage = Stage::new(1200, 800, 1.0).await;
    stage.sign_in();
    stage.app.app.lock().library_link = LibraryLink::Delayed(1);
    stage.wait(CHECK_LIMIT + 1.0);
    assert!(stage.app.welcome.let_in && !stage.app.welcome.shown);
    stage.finish();
}

#[tokio::test]
#[ignore = "requires a GPU"]
async fn who_cannot_sign_in_is_offered_the_web_access() {
    crate::lang::tests::only_here("it");
    let mut stage = Stage::new(1200, 800, 1.0).await;
    stage.app.welcome.language = 10;
    stage.app.welcome.step = Step::Account;
    stage.app.welcome.opened = true;
    stage.app.welcome.lift.value = 1.0;
    stage.app.welcome.wanted = true;
    stage.app.welcome.asks_sign_in = true;
    stage.wait(1.0);
    let offer = "Non riesci ad accedere? Usa l’accesso web (temporaneo)";

    // Offered after a sign-in that failed, not before.
    stage.headless.ctx.set_accessibility(true);
    stage.step(&[]);
    let offered = |stage: &Stage| {
        let nodes = stage.headless.ctx.access_nodes();
        nodes.iter().any(|node| node.label == offer)
    };
    assert!(!offered(&stage));
    stage.app.welcome.attempted = true;
    stage.app.app.lock().error = Some(crate::sign_in_error::of_the_device(
        am_auth::AuthError::Unavailable(503),
    ));
    stage.wait(1.0);
    stage.save("web-offer");
    stage.click(offer);
    stage.wait(1.2);
    assert!(stage.app.welcome.web);
    stage.save("web-access");

    // Where Apple's page can't be shown, the token is pasted.
    stage.app.welcome.no_browser = true;
    stage.app.welcome.token = " token ".into();
    stage.wait(0.2);
    assert_eq!(stage.step(&[Event::Key(Key::Enter)]), ["web"]);
    stage.wait(1.0);
    stage.click("Indietro");
    stage.wait(1.0);
    assert!(!stage.app.welcome.web);

    // And where the code never arrives.
    stage.app.app.lock().pending_2fa = Some(am_auth::PendingTwoFactor {
        identity_token: String::new(),
        validate_url: String::new(),
        code_sent: true,
        sms: None,
    });
    stage.wait(1.2);
    stage.save("web-offer-code");
    stage.click(offer);
    stage.wait(1.2);
    assert!(stage.app.welcome.web && stage.app.app.lock().pending_2fa.is_none());
    stage.finish();
}

#[tokio::test]
#[ignore = "requires a GPU; writes visual previews under target/ui-previews"]
async fn render_welcome_previews() {
    for (width, height, name) in [(1200u32, 800u32, "welcome"), (390, 600, "welcome-small")] {
        let mut stage = Stage::new(width, height, 1.5).await;
        stage.wait(1.0);
        stage.save(&format!("{name}-1-writing"));
        stage.wait(1.4);
        stage.save(&format!("{name}-2-hello"));
        stage.drag(height as f32 * 0.2);
        stage.save(&format!("{name}-3-drag"));
        stage.drag(height as f32 * 0.4);
        stage.step(&[Event::PointerUp]);
        stage.wait(0.95);
        stage.save(&format!("{name}-4-globe"));
        stage.wait(1.5);
        stage.save(&format!("{name}-5-languages"));

        // Straight to Italian, which is below the fold in a small window.
        stage.app.welcome.language = LANGUAGES
            .iter()
            .position(|language| language.tag == "it")
            .unwrap();
        stage.app.welcome.step = Step::Theme;
        stage.wait(0.8);
        stage.save(&format!("{name}-theme-light"));
        stage.click("Auto");
        stage.wait(0.8);
        stage.save(&format!("{name}-theme-auto"));
        stage.click("Dark");
        stage.wait(0.8);
        stage.save(&format!("{name}-theme-dark"));
        stage.click("Light");
        stage.step(&[Event::Key(Key::Enter)]);
        stage.wait(0.12);
        stage.save(&format!("{name}-6-turning"));
        stage.wait(1.2);
        stage.save(&format!("{name}-service"));
        stage.click("Apple Music");
        stage.wait(1.2);
        stage.save(&format!("{name}-7-email"));
        stage.app.welcome.email = "name@example.com".into();
        stage.app.welcome.asks_password = true;
        stage.app.welcome.password = "secret".into();
        stage.wait(0.6);
        stage.save(&format!("{name}-8-password"));
        stage.app.app.lock().account_busy = true;
        stage.wait(0.4);
        stage.save(&format!("{name}-9-busy"));
        stage.app.app.lock().account_busy = false;
        stage.wait(0.1);
        stage.app.welcome.off = true;
        stage.wait(0.25);
        stage.save(&format!("{name}-leaving"));
        stage.finish();
    }
}

#[tokio::test]
#[ignore = "requires a GPU; writes visual previews under target/ui-previews"]
async fn render_every_greeting() {
    let mut stage = Stage::new(900, 600, 1.0).await;
    for index in 0..GREETINGS.len() {
        stage.app.welcome.greeting = index;
        stage.app.welcome.ink = None;
        stage.app.welcome.greeting_at = None;
        // Fully written, before it starts to fade.
        stage.app.welcome.greeting_at = None;
        while stage.app.welcome.ink.is_none() {
            stage.step(&[]);
        }
        let length = stage.app.welcome.ink.as_ref().map_or(0.0, |ink| ink.length);
        stage.wait(f64::from((length / 480.0).clamp(1.7, 3.4)) + 0.5);
        stage.save(&format!("welcome-greeting-{index:02}"));
    }
    stage.finish();
}

/// A finger swipes up from `from` to `to`, as the window reports it, with
/// `per_frame` reports between two frames: a slow device has many.
async fn swipe(per_frame: usize) -> Step {
    let mut stage = Stage::new(411, 890, 1.0).await;
    stage.wait(1.0);
    let (from, to) = (vec2(205.0, 712.0), vec2(205.0, 267.0));
    let mut reports = vec![vec![Event::PointerMoved(from), Event::TouchDown]];
    for i in 1..=20 {
        reports.push(vec![Event::PointerMoved(
            from + (to - from) * (i as f32 / 20.0),
        )]);
    }
    reports.push(vec![
        Event::PointerMoved(to),
        Event::PointerUp,
        Event::PointerLeft,
    ]);
    for frame in reports.chunks(per_frame) {
        stage.step(&frame.concat());
    }
    stage.wait(3.0);
    stage.app.welcome.step
}

#[tokio::test(flavor = "multi_thread")]
async fn a_finger_opens_the_greeting_at_any_frame_rate() {
    for per_frame in [1, 4, 11, 30] {
        assert_eq!(
            swipe(per_frame).await,
            Step::Language,
            "{per_frame} reports a frame"
        );
    }
}
