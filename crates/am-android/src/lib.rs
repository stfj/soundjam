//! The entry point on Android, phones and TVs: what `am-app` does on a computer, without the
//! command line.
#![cfg(target_os = "android")]

use std::ffi::{c_char, c_int, CString};
use std::sync::{Arc, Once, OnceLock};
use std::time::Duration;

use am_audio::{Engine, EngineConfig};
use am_catalog::Catalog;
use am_config::{Config, Paths};
use am_core::Storefront;
use am_db::Db;
use am_ui::Services;
use anyhow::{Context as _, Result};
use jni::objects::{JClass, JObject, JString};
use jni::sys::{jboolean, jint, jlong};
use jni::JNIEnv;
use rust_glass::winit::platform::android::activity::AndroidApp;

/// Refresh the developer token this long before it expires.
const TOKEN_SKEW: Duration = Duration::from_secs(600);

#[link(name = "log")]
extern "C" {
    fn __android_log_write(priority: c_int, tag: *const c_char, text: *const c_char) -> c_int;
}

/// Sends the log to `adb logcat`.
struct Logcat;

impl std::io::Write for Logcat {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let text = CString::new(String::from_utf8_lossy(bytes).replace('\0', " "))?;
        // SAFETY: both texts end with a null and live until the call returns.
        unsafe { __android_log_write(4, c"AppleMusicRust".as_ptr(), text.as_ptr()) };
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct AndroidState {
    _runtime: tokio::runtime::Runtime,
    session: am_ui::AndroidSession,
}

static LOG_INIT: Once = Once::new();
static STATE: OnceLock<AndroidState> = OnceLock::new();

#[no_mangle]
fn android_main(app: AndroidApp) {
    LOG_INIT.call_once(|| {
        tracing_subscriber::fmt()
            .with_env_filter("info")
            .with_ansi(false)
            .with_writer(|| Logcat)
            .init();
        std::panic::set_hook(Box::new(|panic| tracing::error!("{panic}")));
    });
    if let Some(home) = app.internal_data_path() {
        // The only place the app may write; the configuration paths start here.
        std::env::set_var("HOME", &home);
        std::env::set_var("TMPDIR", &home);
    }
    am_platform::set_android_activity(app.vm_as_ptr(), app.activity_as_ptr());
    rust_glass::app::set_android_app(app);
    if let Err(error) = run() {
        tracing::error!("could not start: {error:#}");
    }
}

fn init_state() -> Result<AndroidState> {
    let paths = Paths::resolve().context("cannot resolve configuration paths")?;
    paths.ensure().context("cannot create the folders")?;
    let (mut config, warnings) = Config::load(&paths.config_file);
    for warning in &warnings {
        tracing::warn!("{warning}");
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let _guard = runtime.enter();

    let session_store = am_applemusic::SessionStore::new(paths.data_dir.join("session.json"));
    session_store
        .seal()
        .context("cannot encrypt the old session")?;
    am_auth::provision::seal_device_files(&paths.data_dir)
        .context("cannot encrypt the device files")?;
    let db = runtime.block_on(Db::open(&paths.data_dir.join("library.sqlite")))?;
    let session = session_store.load();
    let storefront = session
        .as_ref()
        .and_then(|s| s.storefront.clone())
        .or_else(|| config.apple_music.storefront.clone())
        .map(Storefront::new)
        .unwrap_or_default();
    config.apple_music.storefront = Some(storefront.0.clone());
    // Android has no exclusive output to choose.
    config.audio.device = None;

    let apple = session.as_ref().and_then(|session| {
        let client = am_applemusic::AppleClient::new(am_applemusic::ClientConfig {
            storefront: storefront.clone(),
            language: config.apple_music.language.clone(),
            ..Default::default()
        })
        .map_err(|error| tracing::warn!(%error, "cannot build the Apple client"))
        .ok()?;
        client.set_credentials(session.credentials());
        if session.needs_refresh(TOKEN_SKEW) {
            if let Err(error) = runtime.block_on(client.sign_in()) {
                tracing::warn!(%error, "token refresh failed");
            }
        }
        Some(Arc::new(client))
    });

    let key_source = Arc::new(am_applemusic::FpsKeySource::new(
        reqwest::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .build()?,
        session_store.clone(),
        paths.data_dir.join("fps_cert.der"),
    ));
    let (engine, events) = Engine::spawn(EngineConfig {
        mode: am_output::OpenMode::Shared,
        device: None,
        buffer_frames: config.audio.buffer_frames,
        volume: config.audio.volume,
        debug: config.ui.debug,
        allow_fallback: true,
    })
    .context("cannot start the audio engine")?;

    let apple_slot = Arc::new(parking_lot::RwLock::new(apple));
    let services = Arc::new(Services {
        catalog: Catalog::with_shared(db, apple_slot.clone()),
        engine,
        events: parking_lot::Mutex::new(events),
        ram_cache: Arc::new(am_applemusic::RamCachePolicy::new(
            config.apple_music.cache_track_in_ram,
        )),
        config: parking_lot::Mutex::new(config),
        paths,
        artwork_http: reqwest::Client::builder()
            .pool_max_idle_per_host(8)
            .build()?,
        platform: am_platform::PlatformInfo::current(),
        key_source,
        apple: apple_slot,
        session: session_store,
        storefront: parking_lot::Mutex::new(storefront),
    });
    let ui_session = am_ui::start_android_session(services, None)
        .map_err(|error| anyhow::anyhow!("session: {error}"))?;
    Ok(AndroidState {
        _runtime: runtime,
        session: ui_session,
    })
}

fn run() -> Result<()> {
    let state = match STATE.get() {
        Some(state) => state,
        None => {
            let created = init_state()?;
            STATE.get_or_init(|| created)
        }
    };
    am_ui::run_android_ui(&state.session, None).map_err(|error| anyhow::anyhow!("ui: {error}"))
}

#[no_mangle]
pub extern "system" fn Java_dev_applemusicrust_PlaybackService_nativeAttachService(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    service: JObject<'_>,
) {
    am_ui::android_media::attach_service(&mut env, service);
}

#[no_mangle]
pub extern "system" fn Java_dev_applemusicrust_PlaybackService_nativeDetachService(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
) {
    am_ui::android_media::detach_service();
}

#[no_mangle]
pub extern "system" fn Java_dev_applemusicrust_PlaybackService_nativeMediaCommand(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    command: jint,
) {
    am_ui::android_media::handle_command(command);
}

#[no_mangle]
pub extern "system" fn Java_dev_applemusicrust_PlaybackService_nativeSeekTo(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    position_ms: jlong,
) {
    am_ui::android_media::handle_seek(position_ms);
}

#[no_mangle]
pub extern "system" fn Java_dev_applemusicrust_PlaybackService_nativeSetDuck(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    ducked: jboolean,
) {
    let ducked = ducked != 0;
    am_ui::android_media::set_ducked(ducked);
    if let Some(state) = STATE.get() {
        state.session.set_ducked(ducked);
    }
}

#[no_mangle]
pub extern "system" fn Java_dev_applemusicrust_PlaybackService_nativePauseNow(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
) {
    if let Some(state) = STATE.get() {
        state.session.pause_now();
    }
}

#[no_mangle]
pub extern "system" fn Java_dev_applemusicrust_PlaybackService_nativeAudioRouteChanged(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
) {
    am_output::shared::clear_device_cache();
}

#[no_mangle]
pub extern "system" fn Java_dev_applemusicrust_MainActivity_nativeCommitText(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    text: JString<'_>,
) {
    if let Ok(s) = env.get_string(&text) {
        rust_glass::app::android_commit_text(s.into());
    }
}

#[no_mangle]
pub extern "system" fn Java_dev_applemusicrust_MainActivity_nativeImeKey(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    keycode: jint,
) {
    rust_glass::app::android_ime_key(keycode);
}

#[no_mangle]
pub extern "system" fn Java_dev_applemusicrust_PlaybackService_nativeShutdown(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
) {
    if let Some(state) = STATE.get() {
        state.session.shutdown();
    }
}
