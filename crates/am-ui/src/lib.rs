//! rust-glass desktop interface with Tokio-powered asynchronous tasks.
//!
//! ## Boundaries
//!
//! The UI owns no playback state of its own: transport, position and path verdict all
//! arrive from `am-audio` events and are rendered as they come. That is deliberate —
//! the interface can never show "playing" while the engine is stopped, or a bit-perfect
//! badge the engine did not confirm.
//!
//! ## Layout
//!
//! Content stays in the foreground while refractive navigation, controls and the
//! mini player float above it. Wide windows use a glass sidebar; compact windows
//! use the native liquid tab bar and keep the mini player above it.

mod app_icon;
mod apple_fonts;
mod artist;
mod artist_pictures;
mod artwork_disk;
mod blocking;
mod chrome;
mod collection_menu;
mod collections;
mod connect;
mod data_move;
mod discord;
mod discovery;
mod download_groups;
mod downloads;
mod following;
mod fonts;
mod friends;
mod glass;
mod glyphs;
mod home;
mod lang;
mod lastfm;
mod library_artists;
mod library_cache;
mod library_items;
mod library_lists;
pub mod link_handler;
mod links;
mod listening_time;
mod loading;
mod local_editor;
mod media_session;
mod navigation;
#[cfg(any(target_os = "android", target_os = "tvos"))]
mod no_clipboard;
mod pictures;
mod playlist_assistant;
mod playlist_cover;
mod playlist_edit;
mod playlist_folders;
mod playlist_load;
mod playlist_refresh;
mod playlist_view;
mod preferences;
mod queue;
mod search;
mod session;
mod settings;
mod settings_reset;
mod sign_in_error;
mod smart_playlists;
mod song_sound;
mod song_tone;
mod spotify;
mod stations;
mod sync_refusals;
mod system_theme;
mod task;
mod taskbar;
mod theme;
mod track_drag;
mod track_edits;
mod track_menu;
mod track_sync;
mod transition;
mod tray;
mod update;
mod video;
mod volume;
mod widgets;

pub(crate) use collections::{
    local_playlist_id, Collections, CreatedPlaylist, NewPlaylist, NewPlaylistMessage,
};
pub(crate) use playlist_cover::CoverMessage;
pub use session::SidebarSection;
pub use session::{HistoryLimit, HistoryMode};
pub use settings::{Listening, ListeningReport, Storage};

pub use spotify::clear_spotify_session;
pub use task::Task;
pub use update::{clean_up as clean_up_update, take_restart, UpdateMessage};

use crate::lang::{fill, tr};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use zeroize::Zeroize;

use am_audio::{Engine, Event, PathReport, Transport};
use am_catalog::{Catalog, LibraryAlbum, SearchResults};
use am_config::{Config, Paths};
use am_core::{Album, Artwork, Id, Playlist, QualityTier, Track};
use am_output::DeviceInfo;
use am_platform::PlatformInfo;
use parking_lot::Mutex;
use rust_glass::icon::Icon;
use serde::{Deserialize, Serialize};

/// What to say, in the user's language, when the app can't save its files because of
/// the folder it was opened from. Shown before the interface exists.
/// It asks for a copy: a moved file keeps the limits of the folder it came from.
pub fn copy_app_notice(language: Option<&str>, folder: &str) -> String {
    lang::set(lang::selected(language));
    [
        tr("Copy the app to another folder.").to_string(),
        fill(
            "Windows doesn’t let it save anything from “{0}”: signing in, signing out and playing songs would not work.",
            &[&folder],
        ),
        tr("Copy it to Documents or the Desktop, for example, and open the copy. Moving it is not enough.").to_string(),
    ]
    .join("\n\n")
}

/// Shared slot used to carry a decoded source through a `Clone`-able message.
#[derive(Clone, Default)]
pub struct SourceSlot(Arc<Mutex<Option<Box<dyn am_audio::TrackSource>>>>);

impl std::fmt::Debug for SourceSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SourceSlot")
    }
}

impl SourceSlot {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn put(&self, source: Box<dyn am_audio::TrackSource>) {
        *self.0.lock() = Some(source);
    }

    pub fn take(&self) -> Option<Box<dyn am_audio::TrackSource>> {
        self.0.lock().take()
    }
}

/// Where the animated cover of a song lands once downloaded. The slot can be
/// cancelled when its card leaves the viewport, so an in-flight download does
/// not retain a video (or its decoder) after it is no longer visible.
#[derive(Clone)]
pub struct MotionSlot {
    value: Arc<Mutex<Option<Vec<u8>>>>,
    cancelled: Arc<std::sync::atomic::AtomicBool>,
    cancel_tx: Arc<tokio::sync::watch::Sender<bool>>,
}

impl Default for MotionSlot {
    fn default() -> Self {
        let (cancel_tx, _) = tokio::sync::watch::channel(false);
        Self {
            value: Arc::new(Mutex::new(None)),
            cancelled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            cancel_tx: Arc::new(cancel_tx),
        }
    }
}

impl std::fmt::Debug for MotionSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MotionSlot")
    }
}

impl MotionSlot {
    pub fn lock(&self) -> parking_lot::MutexGuard<'_, Option<Vec<u8>>> {
        self.value.lock()
    }

    pub fn cancel(&self) {
        self.cancelled
            .store(true, std::sync::atomic::Ordering::Release);
        self.cancel_tx.send_replace(true);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Resolves when `cancel` is called, including when it happened earlier.
    pub async fn cancelled(&self) {
        if self.is_cancelled() {
            return;
        }
        let mut receiver = self.cancel_tx.subscribe();
        if self.is_cancelled() || *receiver.borrow() {
            return;
        }
        while receiver.changed().await.is_ok() {
            if self.is_cancelled() || *receiver.borrow() {
                return;
            }
        }
    }
}

/// Asks for an animated cover until Apple answers: `None` only when there is
/// none. A network that is down, or an account still signing in, must not leave
/// a cover still for as long as it is on screen. The caller drops this when the
/// cover is gone.
async fn keep_trying<F, R, T>(
    apple: Arc<parking_lot::RwLock<Option<Arc<am_applemusic::AppleClient>>>>,
    ask: F,
) -> Option<T>
where
    F: Fn(Arc<am_applemusic::AppleClient>) -> R,
    R: std::future::Future<Output = am_applemusic::Result<Option<T>>>,
{
    let mut wait = Duration::from_secs(1);
    loop {
        let client = apple.read().clone();
        if let Some(client) = client {
            match ask(client).await {
                Ok(video) => return video,
                Err(error) if is_final(&error) => {
                    tracing::warn!(%error, "no animated cover");
                    return None;
                }
                Err(error) => tracing::warn!(%error, "animated cover asked again"),
            }
            wait = (wait * 2).min(Duration::from_secs(30));
        }
        tokio::time::sleep(wait).await;
    }
}

/// Whether asking again would get the same refusal.
fn is_final(error: &am_applemusic::AppleError) -> bool {
    use am_applemusic::AppleError;
    let refused = |status: u16| matches!(status, 400 | 403 | 404 | 410);
    match error {
        AppleError::Rejected { status, .. } => refused(*status),
        AppleError::Http(error) => error
            .status()
            .is_some_and(|status| refused(status.as_u16())),
        AppleError::Json(_) | AppleError::Url(_) => true,
        _ => false,
    }
}

/// Songs whose artists and album are remembered before starting over.
const LINKS_KEPT: usize = 500;
const TALL_COVERS_KEPT: usize = 200;

/// Live numbers shown by the debug panel.
#[derive(Debug, Clone)]
pub struct LiveStats {
    pub source: am_core::SourceQuality,
    pub sink: Option<am_output::DeviceFormat>,
    pub bit_perfect: bool,
    pub ring_bytes: u64,
    pub consumed_frames: u64,
    pub underruns: u64,
    pub frames_written: u64,
    pub volume: f32,
}

pub struct Services {
    pub catalog: Catalog,
    pub engine: Arc<Engine>,
    pub events: Mutex<std::sync::mpsc::Receiver<Event>>,
    pub config: Mutex<Config>,
    pub paths: Paths,
    /// Shared connection pool for artwork downloads.
    pub artwork_http: reqwest::Client,
    pub platform: PlatformInfo,
    pub key_source: Arc<dyn am_applemusic::KeySource>,
    /// Shared live switch for slow-connection RAM caching, read by every stream.
    pub ram_cache: Arc<am_applemusic::RamCachePolicy>,
    /// Shared with the catalog, so connecting an account is visible everywhere.
    pub apple: Arc<parking_lot::RwLock<Option<Arc<am_applemusic::AppleClient>>>>,
    pub session: am_applemusic::SessionStore,
    pub storefront: Mutex<am_core::Storefront>,
}

pub use download_groups::DownloadGroup;

pub(crate) const ARTWORK_THUMBNAIL_SIZE: u32 = 256;
/// Large enough for the cards and headers of a scaled display.
pub(crate) const ARTWORK_DETAIL_SIZE: u32 = 800;
const ARTWORK_DOWNLOAD_CONCURRENCY: usize = 8;
const ARTWORK_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(15);

/// Returns the stable key used for an artwork in memory and on disk.
///
/// Custom covers can be served from blobstore with a fresh AWS signature on
/// every API response. The signature is required for HTTP, but it must not
/// turn the same object into a new cache entry.
pub(crate) fn artwork_cache_key(url: &str) -> String {
    if let Some(key) = url.strip_prefix(library_cache::DISK_ART) {
        return key.to_owned();
    }
    let Ok(mut parsed) = reqwest::Url::parse(url) else {
        return url.to_string();
    };
    let blobstore = parsed.host_str().is_some_and(|host| {
        host == "blobstore.apple.com" || host.ends_with(".blobstore.apple.com")
    });
    if !blobstore {
        return url.to_string();
    }
    let mut retained = Vec::new();
    let mut signed = false;
    for (key, value) in parsed.query_pairs() {
        if is_aws_signature(&key) {
            signed = true;
        } else {
            retained.push((key.into_owned(), value.into_owned()));
        }
    }
    if !signed {
        return url.to_string();
    }
    retained.sort();
    parsed.set_query(None);
    if !retained.is_empty() {
        let mut query = parsed.query_pairs_mut();
        for (key, value) in retained {
            query.append_pair(&key, &value);
        }
    }
    parsed.set_fragment(None);
    parsed.to_string()
}

fn is_aws_signature(key: &str) -> bool {
    key.starts_with("X-Amz-") || matches!(key, "AWSAccessKeyId" | "Signature" | "Expires")
}

/// The light or dark look of the interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Appearance {
    Light,
    Dark,
    /// The one chosen in Windows.
    System,
}

const THEME_CHECK_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Screen {
    /// The form of a local track.
    ImportTrack,
    /// A larger player used to be a page.
    #[serde(alias = "full_player")]
    Home,
    Stations,
    Browse,
    Radio,
    Search,
    Library,
    Album(String),
    Artist(String),
    RecentlyAdded,
    Favourites,
    History,
    Albums,
    Artists,
    Songs,
    /// The songs of this computer, on the account or not.
    LocalSongs,
    ManualPlay,
    Friends,
    Following,
    /// Persistent offline downloads, including failed and in-progress records.
    Downloaded,
    /// A downloaded playlist or album.
    DownloadedGroup(String),
    Playlists,
    NewPlaylist,
    /// The local rule editor (None) or a saved Smart Playlist.
    SmartPlaylist(Option<u64>),
    Playlist(String),
    Queue,
    Lyrics,
    /// The outputs used to have a page of their own.
    #[serde(alias = "devices")]
    Settings,
    Diagnostics,
    Account,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Repeat {
    #[default]
    Off,
    All,
    One,
}

/// Sign-in fields travel through the UI queue. Keep them out of diagnostics
/// and wipe unused copies when a queued message is dropped.
#[derive(Clone)]
pub struct SignInInput(zeroize::Zeroizing<String>);

impl From<String> for SignInInput {
    fn from(text: String) -> Self {
        Self(zeroize::Zeroizing::new(text))
    }
}

impl SignInInput {
    fn into_text(mut self) -> String {
        std::mem::take(&mut *self.0)
    }
}

impl std::fmt::Debug for SignInInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[REDACTED]")
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    Navigate(Screen),
    Discovery(Box<discovery::Action>),
    Friends(Box<friends::Action>),
    Spotify(Box<spotify::Action>),
    Following(following::Action),
    PlaylistAssistant(Box<playlist_assistant::Action>),
    PauseSharing(bool),
    SetDiscord(am_config::DiscordConfig),
    DiscordStatus(String, discord::Status),
    OpenSettings(preferences::Page, Option<&'static str>),
    ResetSettings(preferences::Page),

    Update(UpdateMessage),
    Connect(connect::ConnectAction),
    LastFm(lastfm::Action),
    DataMove(data_move::DataMoveMessage),
    Editor(local_editor::EditorMessage),
    /// Confirmed in the dialog: removes the local song and its cloud twin.
    RemoveTrackFromLibrary(Box<Track>),
    TrackRemovalFinished {
        account: u64,
        id: String,
        result: Result<String, String>,
    },
    Back,
    /// The page left with `Back`.
    Forward,
    SearchChanged(String),
    SearchSubmitted,
    /// The searched term and what was found.
    SearchDone(String, Result<SearchResults, String>),
    Search(search::SearchMsg),
    QualitiesLoaded(Vec<(String, QualityTier)>),
    ProbeLocalQuality(String),
    LocalQualityLoaded {
        id: String,
        result: Result<QualityTier, String>,
    },
    LoadPlaylists,
    LoadHome,
    HomeLoaded(u64, Result<Vec<am_applemusic::home::HomeSection>, String>),
    BrowseLoaded(Result<Vec<am_applemusic::browse::BrowseBlock>, String>),
    RadioLoaded(Result<Vec<am_applemusic::browse::BrowseBlock>, String>),
    /// A channel or a show of the radio, which is a single stream.
    PlayRadio(Box<am_applemusic::home::HomeItem>),
    DownloadGroupsLoaded(Result<(Vec<DownloadGroup>, bool), String>),
    /// A playlist or an album is about to be downloaded.
    DownloadGroupFound(DownloadGroup),
    DownloadGroupDetails(Option<(String, Option<am_core::Album>, Option<String>)>),
    OldDownloadsMatched(Vec<DownloadGroup>),
    RemoveDownloadGroup(String),
    DownloadGroupRemoved(Result<(), String>),
    /// Opens a page of Apple's site in the system browser.
    OpenLink(String),
    HomePage {
        index: usize,
        first: usize,
    },
    PlayStation(String),
    /// Creates and saves a station from the selected seed track.
    CreateStation(Box<Track>),
    StationCreated {
        track: Box<Track>,
        result: Result<am_applemusic::home::StationDetails, String>,
    },
    /// Starts a saved station definition by its persistent id.
    PlaySavedStation(String),
    DeleteStation(String),
    StationDeleted {
        id: String,
        result: Result<(), String>,
    },
    LoadNativeStations,
    NativeStationsLoaded(Result<Vec<am_cloudsync::daap::PlaylistRef>, String>),
    /// Loads the persistent offline-download registry.
    LoadDownloads,
    DownloadsLoaded {
        generation: u64,
        result: Result<Vec<am_db::DownloadRecord>, String>,
    },
    /// Metadata cached under the existing `track_meta:` keys.
    DownloadMetadataLoaded(Result<HashMap<String, Track>, String>),
    /// Real metadata obtained while starting a download.
    DownloadMetadataUpdated(Track),
    /// A track finished inside a playlist; update the visible registry at once.
    DownloadRecordUpdated(am_db::DownloadRecord),
    /// Downloads an Apple track for offline playback.
    DownloadTrack(Box<Track>),
    DownloadTrackProgress {
        id: String,
        bytes: u64,
        total: Option<u64>,
    },
    DownloadFinished {
        id: String,
        result: Result<am_db::DownloadRecord, String>,
    },
    /// Downloads every page of an Apple Music playlist, sequentially.
    DownloadPlaylist(String),
    PlaylistDownloadProgress {
        playlist: String,
        generation: u64,
        loading: bool,
        completed: usize,
        total: usize,
        current: Option<String>,
        bytes: u64,
        total_bytes: Option<u64>,
    },
    PlaylistDownloadFinished {
        playlist: String,
        generation: u64,
        result: Result<usize, String>,
    },
    RemoveDownload(String),
    RemoveDownloadFinished {
        id: String,
        result: Result<(), String>,
    },
    /// Plays an open playlist or starts it when all its pages are in.
    PlayPlaylist {
        id: String,
        shuffle: bool,
    },
    /// Adds the track at a random place of a playlist kept here.
    AddToPlaylistRandom {
        playlist: i64,
        track: Box<Track>,
    },
    TrackMenu(track_menu::TrackMenuMessage),
    StationLoaded {
        id: String,
        generation: u64,
        result: Result<am_applemusic::home::StationPage, String>,
    },
    PlaylistsLoaded(u64, Result<Vec<am_core::Playlist>, String>),
    /// The pins or the folders of those playlists, read after them.
    PlaylistExtrasLoaded(playlist_load::PlaylistExtras),
    LibraryCache(Box<library_cache::Update>),
    SetLibraryCache(bool),
    /// A page of the library was opened.
    OpenLibraryPage,
    LibraryListRead(Box<library_lists::ListRead>),
    SyncAccount,
    /// Reads the whole library of the account, whatever the page.
    SyncNow,
    /// Minutes between two automatic reads of it, 0 for none.
    SetSyncMinutes(u32),
    /// One step of the DAAP change listener has finished.
    DaapWatchStep {
        generation: u64,
        handoff: WatchHandoff,
    },
    /// Connect to the library again, after a failure.
    RetryLibraryLink,
    /// Consent to the specific pending cloud authorization, once.
    ApproveLibrary(u64),
    /// Give up on the saved credentials and ask for new ones.
    SignInAgain,
    /// The `media-user-token` of a sign-in on the web: the temporary way in.
    ConnectWeb(SignInInput),
    AccountSyncLoaded {
        generation: u64,
        result: Result<AccountSyncSnapshot, String>,
    },
    RefreshLibrary,
    LibraryLoaded(Box<LibrarySnapshot>),
    OpenAlbum(String),
    /// An action on a whole album or playlist.
    Collection(collection_menu::CollectionMessage),
    LoadTrackLinks(String),
    LoadAvatar,
    /// San Francisco is missing: it is taken from Apple.
    LoadFonts,
    FontsLoaded(Result<(), String>),
    /// Apple's emoji are missing: they are looked for in the downloads.
    FindEmoji,
    EmojiFound(Option<PathBuf>),
    /// Font family of the text, or `None` for San Francisco.
    SetFont(Option<String>),
    /// Font family of the emoji, or `None` for Apple's, if there.
    SetEmoji(Option<String>),
    /// Asks for a font file, for the emoji or for the text.
    PickFont {
        emoji: bool,
    },
    FontPicked {
        emoji: bool,
        file: Option<Result<PathBuf, String>>,
    },
    AvatarLoaded(usize, Result<am_applemusic::AccountProfile, String>),
    TrackLinksLoaded {
        id: String,
        result: Result<am_applemusic::client::SongLinks, String>,
    },
    ArtistLoaded {
        name: String,
        result: Result<Box<am_applemusic::artist::ArtistPage>, String>,
    },
    /// First card shown of one row of an artist page.
    ArtistRow {
        artist: String,
        row: usize,
        first: usize,
    },
    /// More cards of that row, from where Apple had cut it.
    ArtistCardsLoaded {
        artist: String,
        row: usize,
        from: String,
        result: Result<(Vec<am_applemusic::artist::ArtistCard>, Option<String>), String>,
    },
    /// Shows or hides what the "i" of an artist page tells.
    ArtistInfo(String),
    /// The star of an artist page.
    ToggleFavouriteArtist(String),
    ArtistFavourited {
        name: String,
        favourite: bool,
        result: Result<(), String>,
    },
    /// A link another program has passed to the app.
    OutsideLink(String),
    /// A song a link leads to, with its album.
    LinkedSong(Result<(String, Option<String>), String>),
    /// The name of the artist a link leads to.
    LinkedArtist {
        id: String,
        result: Result<String, String>,
    },
    Video(video::VideoMsg),
    Sound(song_sound::SoundMsg),
    OpenArtistPage {
        id: String,
        name: String,
    },
    AlbumLoaded {
        id: String,
        generation: u64,
        result: Result<(Album, Vec<Track>), Arc<am_catalog::CatalogError>>,
    },
    OpenPlaylist(String),
    /// Opens a playlist card from Home. Apple can represent its generated
    /// radio station as a playlist resource rather than a station resource.
    OpenHomePlaylist(String),
    PlaylistLoaded {
        id: String,
        result: Result<(Playlist, Vec<Track>, Option<String>), String>,
    },
    LoadPlaylistPage {
        generation: u64,
        id: String,
        next: String,
    },
    PlaylistPageLoaded {
        generation: u64,
        id: String,
        result: Result<(Vec<Track>, Option<String>), String>,
    },
    PlayTrack(Box<Track>),
    /// Plays a song found with the search, then songs like it.
    PlayFound {
        tracks: Vec<Track>,
        start: usize,
    },
    PlayTracks {
        tracks: Vec<Track>,
        start: usize,
    },
    QueueAdd(Vec<Track>),
    QueueAddFirst(Track),
    QueueAddRandom(Track),
    QueueRemove(String),
    QueueEdit(queue::EditCommand),
    RemoveQueueRow(queue::Row),
    PlayQueueRow(queue::Row),
    MoveQueueRow {
        from: queue::Row,
        to: queue::Row,
    },
    /// Takes every song to come out of the queue.
    QueueClear,
    /// Opens a playlist draft without changing the active queue.
    QueueToPlaylist,
    TrackReady {
        track: Box<Track>,
        source: SourceSlot,
    },
    LocalPathReady {
        track: Box<Track>,
        path: PathBuf,
    },
    /// The song after the current one is ready to begin over its end.
    NextSongOpened {
        request: loading::Wanted,
        id: String,
        result: Result<(), String>,
        source: SourceSlot,
    },
    SetTransition(am_config::Transition),
    ToggleGapless,
    SetPreloadCount(u8),
    /// AutoMix listened to two songs and chose how to pass from the one to the
    /// other.
    MixChosen {
        request: loading::Wanted,
        from: String,
        id: String,
        result: Result<(), String>,
        choice: transition::ChoiceSlot,
    },
    /// The mix of the current song with the next one is ready, or failed.
    MixMade {
        request: loading::Wanted,
        from: String,
        id: String,
        result: Result<(), String>,
        mix: transition::MixSlot,
    },
    /// Seconds two songs overlap.
    SetFade(f32),
    SetMixLength(am_config::MixLength),
    /// Apple is too busy to give the song; it may say when to ask again.
    TrackRefused {
        track: Box<Track>,
        retry_after: Option<Duration>,
    },
    TrackFailed {
        track: Box<Track>,
        error: String,
    },
    Play,
    TogglePlay,
    Pause,
    Next,
    Previous,
    Seek(f32),
    SeekReleased,
    /// Moves the volume to a position of the slider, from 0 to 1.
    SetVolume(f32),
    SetVolumeStep(f32),
    ToggleSlowNetwork,
    ToggleShuffle,
    SetArtistSpacing(bool),
    PlayShuffled(Vec<Track>),
    CycleRepeat,
    /// Asked for by the system, which says what it wants instead of the next state.
    SetShuffle(bool),
    SetRepeat(Repeat),
    /// Similar songs after the end of the queue.
    ToggleAutoplay,
    /// Moves an upcoming song; both places count from the next one.
    MoveQueued {
        from: usize,
        to: usize,
    },
    SetAppearance(Appearance),
    /// Size of everything in the window: 1 is the usual one.
    SetScale(f32),
    ToggleSidebarSection(SidebarSection),
    LoadDevices,
    DevicesLoaded(Result<Vec<DeviceInfo>, String>),
    #[cfg(target_os = "macos")]
    AirPlayChoice(Result<bool, &'static str>),
    SelectDevice(Option<String>),
    ToggleBitPerfect,
    /// The outputs of the mode just chosen, with the key and the name of the one in use.
    OutputsChanged {
        mode: am_output::OpenMode,
        key: Option<String>,
        name: Option<String>,
        result: Result<Vec<DeviceInfo>, String>,
    },
    LoadLyrics(String),
    LyricsLoaded {
        id: String,
        result: Result<Vec<am_applemusic::lyrics::LyricLine>, String>,
    },
    Tick,
    WindowResized(f32, f32),
    RestoreSession,
    Engine(Event),
    ScrubberMoved(f32),
    SetFormat(am_core::AudioFormat),
    /// The song of now, open in the format just chosen.
    FormatOpened {
        id: String,
        format: am_core::AudioFormat,
        source: SourceSlot,
        error: Option<String>,
    },
    /// Whether the queue of the last time is there again at the next start.
    ToggleResume,
    ToggleRestartOnPrevious,
    /// Asks the system for a folder of songs to add.
    PickFolder,
    /// Looks for new songs in the folders already added.
    RescanFolders,
    MeasureStorage,
    StorageMeasured(Storage),
    ClearCovers,
    OpenLogs,
    SetHistoryMode(HistoryMode),
    SetHistoryLimit(HistoryLimit),
    ClearHistory,
    LoadListening,
    PlayHighlights(u64),
    ListeningLoaded {
        request: u64,
        result: Result<Box<ListeningReport>, String>,
    },
    HistoryCleared(Result<(), String>),
    Scanned(Result<String, String>),
    ImportFolder,
    FolderPicked(Option<PathBuf>),
    FolderChanged(String),
    PrefetchArtworks(Vec<Artwork>),
    ArtworkLoaded {
        url: String,
        bytes: Vec<u8>,
    },
    ArtworksLoaded(Vec<(String, Vec<u8>)>),
    /// The interface freed these images; they can be loaded again.
    ArtworksEvicted(Vec<String>),
    /// Downloads into the slot the music video of a song, or its animated cover
    /// when it has none.
    LoadClip(String, MotionSlot),
    /// The animated cover of a card: its key and the width wanted.
    LoadCardMotion(String, u32, MotionSlot),
    /// The upright version of the cover behind this key, for the lyrics.
    LoadTallCover(String),
    /// `None` when there was no answer.
    TallCoverLoaded(String, Option<am_applemusic::motion::TallCover>),
    /// The large version of one cover.
    LoadArtwork(Artwork),
    OpenAccount,
    LoginEmailChanged(String),
    LoginPasswordChanged(SignInInput),
    LoginCodeChanged(SignInInput),
    LoginSubmit,
    LoginStarted(Result<am_auth::Outcome, String>),
    LoginCodeSubmit,
    /// Asks for the verification code by SMS.
    LoginSendSms,
    /// Goes back from the verification code to the email and password.
    LoginCancelled,
    /// Language asked to the Apple Music catalog.
    SetLanguage(String),
    ConnectAccount,
    AccountConnected(Box<ConnectedAccount>),
    DisconnectAccount,
    KeysPressed(Vec<String>),
    DismissStatus,
    LoadCollections,
    CollectionsLoaded(Result<Box<Collections>, String>),
    PlayRecorded(Result<(), String>),
    RecentLoaded {
        request: u64,
        result: Result<Vec<Track>, String>,
    },
    /// Result of the best-effort MusicKit recent-played telemetry write.
    /// Whether Apple was told of a play, and so has a new "recent" shelf.
    PlayActivitySent(Result<bool, String>),
    ToggleFavourite(Box<Track>),
    /// Apple refused the change: the songs taken out of its favourites, and why.
    FavouriteFailed(Vec<Track>, String),
    OpenArtist(String),
    /// The artist clicked on a track row: looked up by the song id.
    OpenTrackArtist {
        id: String,
        name: String,
    },
    /// The album of an Apple song whose links are not known yet.
    OpenTrackAlbum(String),
    AlbumNotFound(Option<String>),
    NewPlaylist(NewPlaylistMessage),
    SmartPlaylist(smart_playlists::Change),
    PlaylistCover(CoverMessage),
    SetPlaylistSort(String, playlist_view::PlaylistSort),
    /// Prefer Shuffle for a playlist without changing the current queue.
    SetPlaylistShuffle(String, bool),
    SetSongSort(am_config::SongSort),
    SetAlbumSort(am_config::AlbumSort),
    /// Hides a sidebar page, or brings it back.
    ToggleSidebarPage(&'static str),
    Blocking(blocking::Change),
    SetRemainingTime(bool),
    SetSongButton(am_config::SongButton),
    SetPlayerButtons {
        immersive: bool,
        buttons: am_config::PlayerButtons,
    },
    SetDesign(am_config::DesignStyle),
    SetInterface(am_config::InterfaceStyle),
    SetGlassClarity(am_config::GlassClarity),
    SetWindowButtons(am_config::WindowButtons),
    SetMouseButtons(am_config::MouseButtons),
    SetWheelSpeed(am_config::WheelSpeed),
    SetDoubleClickSongs(bool),
    /// Whether the window hides next to the clock when closed and when minimised.
    SetTray {
        closed: bool,
        minimised: bool,
    },
    SetCorners(am_config::Corners),
    SetSquareCovers(bool),
    SetQueueSidebar(bool),
    SetImmersive(am_config::ImmersiveConfig),
    SetMiniPlayer(am_config::MiniPlayerConfig),
    /// Jumps to a place of the queue, which stays as it is.
    PlayQueued(usize),
    CreatePlaylist,
    /// A playlist was created locally: `(row id, name, result of the creation
    /// on Apple's servers)`. The cloud result is the new playlist id or the
    /// error; a cloud failure does not undo the local playlist.
    PlaylistCreated(Result<CreatedPlaylist, String>),
    AddToPlaylist {
        playlist: i64,
        track: Box<Track>,
        front: bool,
    },
    /// A local playlist mutation has been saved. The collections are loaded
    /// first; the cloud reconciliation starts only after a successful write.
    LocalPlaylistChanged {
        playlist: i64,
        collections: Result<Box<Collections>, String>,
        upload_id: Option<String>,
    },
    /// Reconciles a local playlist with its linked Apple playlist. Uploading
    /// missing local tracks is limited to the explicit add/random operations.
    SyncLocalPlaylist {
        playlist: i64,
        upload_id: Option<String>,
    },
    LocalPlaylistSynced {
        playlist: i64,
        result: Result<bool, String>,
    },
    /// Uploads a local track's file into the cloud library and, when the
    /// upload lands, adds it to the account playlist named here.
    UploadToCloudThenAdd {
        playlist: Option<String>,
        track: Box<Track>,
        front: bool,
        random: bool,
    },
    TrackUploadFinished {
        id: String,
        playlist: Option<String>,
        track: Box<Track>,
        front: bool,
        random: bool,
        result: Result<(), String>,
    },
    PlaylistEdit(playlist_edit::PlaylistEdit),
    PlaylistFolder(playlist_folders::FolderMessage),
    ArtistPictures(artist_pictures::ArtistPicturesMessage),
    ArtistCredits(library_artists::CreditsMessage),
}

/// Payload of a successful sign-in.
#[derive(Debug, Clone)]
pub struct ConnectedAccount {
    pub client: Option<Arc<am_applemusic::AppleClient>>,
    pub storefront: String,
    pub failure: Option<String>,
}

impl ConnectedAccount {
    fn failed(reason: String) -> Self {
        Self {
            client: None,
            storefront: String::new(),
            failure: Some(reason),
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct LibrarySnapshot {
    /// The rows currently shown. It contains the local rows plus cloud rows
    /// that do not have a local twin.
    pub tracks: Vec<Track>,
    /// The device-local rows, retained separately during cloud refreshes.
    pub local_tracks: Vec<Track>,
    /// The last successfully read Apple account library.
    pub account_tracks: Vec<Track>,
    /// Those of `local_albums` and of the account together.
    pub albums: Vec<Album>,
    pub local_albums: Vec<Album>,
    /// The albums of the Apple account, `None` until they are read.
    pub account_albums: Option<Vec<LibraryAlbum>>,
    /// The newest albums of the account, the last one first.
    pub recent_albums: Vec<Album>,
    /// The artists of `tracks`.
    pub artists: Vec<am_core::Artist>,
    pub playlists: Vec<Playlist>,
    pub local_folders: Vec<String>,
}

impl LibrarySnapshot {
    /// Offline only. Two editions can have identical names and artists.
    /// Keep the original library rows, before local twins replace them.
    fn saved_album(&self, id: &str) -> Option<(Album, Vec<Track>)> {
        if !id.starts_with("l.") {
            return None;
        }
        let album = &self
            .account_albums
            .as_ref()?
            .iter()
            .find(|item| item.album.id.as_str() == id)?
            .album;
        let mut tracks: Vec<_> = self
            .account_tracks
            .iter()
            .filter(|song| song.album_id.as_ref() == Some(&album.id))
            .cloned()
            .collect();
        if tracks.is_empty() {
            return None;
        }
        // The library is in addition order. Keep the order of unnumbered
        // uploads relative to one another at the end of each disc.
        tracks.sort_by_key(|song| {
            (
                song.disc_number.unwrap_or(1),
                song.track_number.unwrap_or(u32::MAX),
            )
        });
        let mut saved = album.clone();
        saved.track_count = Some(tracks.len() as u32);
        Some((saved, tracks))
    }
}

#[derive(Debug, Clone)]
pub struct AccountPlaylistSnapshot {
    pub id: String,
    pub result: Result<(am_core::Playlist, Vec<Track>, Option<String>), String>,
}

/// Compare the incoming first page without detaching the playlist view's
/// weak reference or cloning the full list for another reader.
fn playlist_prefix_changed(shown: &mut Arc<Vec<Track>>, incoming: &[Track]) -> bool {
    if incoming.len() > shown.len() {
        return true;
    }
    for (index, remote) in incoming.iter().enumerate() {
        let local = &shown[index];
        if local == remote {
            continue;
        }
        if local.id != remote.id || local.artwork == remote.artwork {
            return true;
        }
        // Only an expired URL for the same cover needs an in-place edit.
        let mut artwork = local.artwork.clone();
        playlist_refresh::renew_cover(&mut artwork, &remote.artwork);
        if artwork == local.artwork {
            return true;
        }
        let renewed = &mut Arc::make_mut(shown)[index];
        renewed.artwork = artwork;
        if renewed != remote {
            return true;
        }
    }
    false
}

#[derive(Debug, Clone)]
pub struct AccountSyncSnapshot {
    pub playlists: Vec<am_core::Playlist>,
    /// `None` if they could not be read: the ones on screen stay.
    pub folders: Option<Folders>,
    /// `Err` means that both pin readers failed; it must not erase the pins
    /// already shown while the network is unavailable.
    pub pins: Result<Vec<(String, Option<String>)>, String>,
    /// Library-song pins, refreshed with the same interval as playlist pins.
    pub song_pins: Option<Result<Vec<String>, String>>,
    pub open_playlist: Option<AccountPlaylistSnapshot>,
    /// Incremented by a local edit after this request started. A stale open
    /// playlist snapshot must not undo that edit.
    pub open_playlist_edit_generation: u64,
}

/// What is read besides the playlists: long lists, so only those that the open
/// screen shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct SyncScope {
    songs: bool,
    albums: bool,
    favourites: bool,
}

impl SyncScope {
    fn of(screen: &Screen) -> Self {
        let (songs, albums, favourites) = match screen {
            Screen::Home
            | Screen::Songs
            | Screen::LocalSongs
            | Screen::Artists
            | Screen::NewPlaylist
            | Screen::Search => (true, false, false),
            Screen::Albums | Screen::RecentlyAdded => (false, true, false),
            Screen::Library => (true, true, false),
            Screen::Favourites => (false, false, true),
            Screen::SmartPlaylist(_) => (true, false, true),
            // Its button updates the whole library.
            Screen::Account => (true, true, true),
            _ => (false, false, false),
        };
        Self {
            songs,
            albums,
            favourites,
        }
    }
}

/// Width of the animated cover asked for behind the immersive player, which
/// stretches it over the whole screen. Phones and televisions decode it without
/// help, and theirs stays lighter.
pub(crate) const BACKDROP_WIDTH: u32 = if cfg!(target_os = "android") {
    720
} else {
    1080
};

/// Failed tracks skipped in a row before playback stops.
const MAX_CONSECUTIVE_SKIPS: u32 = 3;
const MAX_HISTORY: usize = 32;
const ACCOUNT_SYNC_INTERVAL: Duration = Duration::from_secs(5);
/// Albums shown in Recently Added.
const RECENT_ALBUMS: usize = 60;
const PINS_SYNC_INTERVAL: Duration = Duration::from_secs(30);
/// While the DAAP change listener works, the account is downloaded again only
/// when Apple reports a change; this is just a safety net.
const WATCHED_SYNC_SAFETY_INTERVAL: Duration = Duration::from_secs(180);
/// Pause before the change listener reconnects after a failure.
const WATCH_RETRY_DELAY: Duration = Duration::from_secs(60);

/// Pause before trying again while the app is closed off for lack of a library.
const LINK_RETRY_DELAY: Duration = Duration::from_secs(15);
/// How many times an overloaded library is tried before the app closes: more
/// than a minute.
const LINK_TRIES: u32 = 9;
/// Longest wait for the first connection, and for a later step of the listener.
const LINK_TIMEOUT: Duration = Duration::from_secs(45);
const WATCH_TIMEOUT: Duration = Duration::from_secs(90);

/// Whether the account's library answers over DAAP. The app needs it: without
/// it only the sign-in or a page to try again is shown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum LibraryLink {
    /// Not known yet: the first connection is under way.
    #[default]
    Checking,
    Ready,
    /// Apple refuses the saved credentials: only the user can help.
    SignInNeeded,
    AuthorizationRequired,
    /// Apple's servers are overloaded, as they can be right after a sign-in.
    /// The app opens anyway while it is tried again: so many times until now.
    Delayed(u32),
    /// It has not answered since the app started.
    Unreachable,
}

impl LibraryLink {
    pub(crate) fn blocked(self) -> bool {
        matches!(
            self,
            Self::SignInNeeded | Self::Unreachable | Self::AuthorizationRequired
        )
    }

    /// The state after a failed connection. A library that has answered once
    /// may drop for a while without closing the app.
    fn failed(self, needs_sign_in: bool, busy: bool) -> Self {
        match self {
            _ if needs_sign_in => Self::SignInNeeded,
            Self::Ready => Self::Ready,
            Self::Checking if busy => Self::Delayed(1),
            Self::Delayed(tries) if busy && tries < LINK_TRIES => Self::Delayed(tries + 1),
            _ => Self::Unreachable,
        }
    }
}

/// Why a step of the change listener failed.
struct WatchFailure {
    authorization: Option<Box<am_cloudsync::account::Authorization>>,
    reason: String,
    needs_sign_in: bool,
    busy: bool,
}

/// Hands the change listener (not `Clone`) from a background task back to the
/// app through a `Message`.
#[derive(Clone)]
pub struct WatchHandoff(Arc<parking_lot::Mutex<Option<Watched>>>);

/// The listener and what it heard.
type Watched = (
    am_cloudsync::daap::DaapWatcher,
    Result<am_cloudsync::daap::WatchOutcome, WatchFailure>,
);

/// Ids of the pinned playlists in pin order, as Apple's servers save them.
type Pins = Vec<(String, Option<String>)>;
type Folders = Vec<am_core::PlaylistFolder>;

impl std::fmt::Debug for WatchHandoff {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WatchHandoff")
    }
}

/// State of a local track whose file is being loaded in the cloud library.
#[derive(Debug, Clone, Copy)]
enum UploadPhase {
    /// The Genius Fiber conversation is running.
    Running,
    /// The server took the track in; the checkmark stays a few seconds.
    Done(std::time::Instant),
}

/// A toast waiting for the next rust-glass frame.
pub(crate) type Notification = (Option<Icon>, String);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ContinuationSource {
    Station,
    Local,
    Daap,
    Playlist {
        personal: bool,
    },
    /// Songs like the one in `next`, until Apple says which station has them.
    Similar,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StationPlayback {
    id: String,
    #[serde(default)]
    hash: Option<String>,
    next: Option<String>,
    generation: u64,
    loading: bool,
    ready: bool,
    play_when_loaded: bool,
    source: ContinuationSource,
    /// Last playlist page returned, used to stop a repeated pagination link.
    last_page_ids: Option<Vec<String>>,
    /// Only older snapshots identify suggestions by song instead of entry.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    similar: Vec<String>,
    /// The song those are like: the next ones are looked for from it again.
    #[serde(default)]
    seed: Option<String>,
}

#[derive(Debug, Clone)]
struct PlaylistContinuation {
    id: String,
    next: String,
    personal: bool,
    last_page_ids: Vec<String>,
}

/// Apple's generated radio stations are localized as “Stazione di …” or
/// “Station of …”. They can be playlist resources even though their track
/// list is open-ended.
pub(crate) fn is_generated_station_title(title: &str) -> bool {
    let title = title.trim().to_lowercase();
    title.starts_with("stazione")
        || title.starts_with("station of ")
        || title.starts_with("station ")
}

#[derive(Debug, Clone)]
struct PendingRestore {
    track_id: String,
    position_ms: u64,
    transport: session::SessionTransport,
    /// True while a source/load request is in flight. A missing Apple client
    /// resets this so a later successful login can retry the restore.
    started: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct PlaylistDownloadState {
    pub playlist: String,
    pub generation: u64,
    pub title: String,
    pub loading: bool,
    pub completed: usize,
    pub total: usize,
    pub current: Option<String>,
    pub bytes: u64,
    pub total_bytes: Option<u64>,
}

pub struct App {
    home: home::Home,
    discovery: discovery::Discovery,
    friends: friends::Friends,
    spotify: spotify::Spotify,
    following: following::Following,
    stations: Vec<stations::StationDefinition>,
    station_create_pending: bool,
    station_native_loading: bool,
    station_delete_pending: HashSet<String>,
    artists: artist::Artists,
    /// The upright covers known so far; `None` while one is on its way.
    tall_covers: HashMap<String, Option<am_applemusic::motion::TallCover>>,
    /// Only completed lookups can be displaced. A pending one prevents a
    /// second request for the same album, even during rapid skips.
    tall_cover_order: std::collections::VecDeque<String>,
    services: Arc<Services>,
    downloads: am_catalog::DownloadManager,
    /// The registry is the single source of truth for persistent download state.
    download_records: Vec<am_db::DownloadRecord>,
    /// Incremented for every registry request so stale responses are ignored.
    download_load_generation: u64,
    /// Track metadata already stored by the collections `track_meta:` cache.
    download_metadata: HashMap<String, Track>,
    /// The playlists and albums the downloads came with, the last one first.
    download_groups: Vec<DownloadGroup>,
    downloads_matched: bool,
    download_groups_asked: bool,
    video: video::VideoState,
    /// The song the link of the open album was about.
    linked_song: Option<String>,
    upcoming_song: Option<transition::Upcoming>,
    handoffs: transition::handoff::Handoffs,
    /// How long the end of a song and the beginning of the next have been heard
    /// together.
    mixing: Option<Duration>,
    /// The last mix made.
    mix: Option<am_audio::Mix>,
    heard: transition::Heard,
    /// Ephemeral byte counters for single-track downloads.
    download_progress: HashMap<String, (u64, Option<u64>)>,
    download_pending: HashSet<String>,
    /// Removals are separate from downloads: they must not show a download
    /// spinner or make an ephemeral download row appear.
    download_removing: HashSet<String>,
    playlist_download: Option<PlaylistDownloadState>,
    playlist_download_generation: u64,
    screen: Screen,
    history: Vec<Screen>,
    /// The pages left with Back, the nearest last.
    ahead: Vec<navigation::Ahead>,
    /// The page on screen was reached with Forward.
    forwarded: bool,
    search: String,
    results: Option<SearchResults>,
    search_state: search::SearchState,
    playlists: Vec<am_core::Playlist>,
    /// The folders the account keeps its playlists in.
    playlist_folders: Folders,
    folder_edits: playlist_folders::FolderEdits,
    /// The account playlists pinned to the top, in pin order: each entry is
    /// the playlist id and the pin's positionUUID, used to move it.
    pinned_playlists: Vec<(String, Option<String>)>,
    /// Library songs the account has pinned.
    pinned_songs: std::collections::HashSet<String>,
    /// Song pin toggles still waiting for Apple's response.
    song_pin_pending: std::collections::HashSet<String>,
    /// What the Properties window asked for, until it takes it.
    properties_loaded: Option<track_menu::PropertiesData>,
    /// The lyrics of Apple Music for the Properties window of a song.
    properties_lyrics: Option<(String, String)>,
    /// The cover just chosen in the Properties window of a song.
    properties_picture: Option<(String, Result<String, String>)>,
    /// What was changed there since the app started.
    track_edits: Vec<track_edits::TrackEdit>,
    /// Playlist to start once its page is loaded, and whether shuffled.
    play_after_load: Option<(String, bool)>,
    account_sync_running: bool,
    account_sync_generation: u64,
    /// Account syncs Apple has refused since the last one that worked.
    sync_refusals: sync_refusals::Refusals,
    last_account_sync: Option<std::time::Instant>,
    /// The reading of the long lists of the account.
    library_lists: library_lists::Lists,
    /// The songs of the account are known, from Apple or an earlier launch.
    account_songs_read: bool,
    library_cache: library_cache::LibraryCache,
    /// Counts the changes of the library, for what is worked out from it.
    library_revision: u64,
    /// Station pages in a row that held only blocked songs.
    blocked_pages: u8,
    /// When the pin list was last downloaded: it needs a full DAAP session.
    last_pins_sync: Option<std::time::Instant>,
    /// Listens for library changes made by other clients (DAAP long-poll).
    daap_watcher: Option<am_cloudsync::daap::DaapWatcher>,
    library_authorization: Option<Box<am_cloudsync::account::Authorization>>,
    daap_watch_running: bool,
    /// The listener answered correctly the last time: periodic polling is off.
    daap_watch_healthy: bool,
    daap_watch_retry_at: Option<std::time::Instant>,
    /// Grows when the account changes: older answers no longer count.
    daap_watch_generation: u64,
    pub(crate) library_link: LibraryLink,
    /// The fonts have just arrived, for the window to take up.
    pub(crate) fonts_arrived: bool,
    /// A font file just added, to be chosen for the emoji or for the text.
    pub(crate) font_picked: Option<(bool, PathBuf)>,
    /// Playlists the DAAP delta reported as changed: the next sync refreshes
    /// only those instead of the whole account.
    pending_changed_playlists: Option<Vec<String>>,
    /// A change without a usable delta is waiting: the next sync is complete.
    pending_full_sync: bool,
    /// Whether the last account snapshot changed data visible in the interface.
    account_sync_changed: bool,
    /// Playlist with a pin, unpin or move operation still running.
    pin_pending: HashSet<String>,
    library: LibrarySnapshot,
    /// The playlist view watches this allocation. Use Arc::make_mut for
    /// in-place edits so even a metadata-only change invalidates its order.
    detail_tracks: Arc<Vec<Track>>,
    detail_title: String,
    /// The open album: artist, formats and the facts of its page.
    detail_album: Option<Album>,
    /// What is known to be in the library of the account.
    library_items: library_items::LibraryItems,
    artist_pictures: artist_pictures::ArtistPictures,
    credits: library_artists::Credits,
    /// Catalog ids behind the names of the current track.
    track_links: HashMap<String, am_applemusic::client::SongLinks>,
    /// The picture of the account; the outer `None` until Apple has answered.
    profile: Option<am_applemusic::AccountProfile>,
    detail_loading: bool,
    /// Size of the open playlist as Apple reports it, before every track is here.
    detail_total: Option<u32>,
    /// Following page of the open playlist, when Apple provides one.
    detail_next: Option<String>,
    /// Continuation links already followed on the first, progressive load.
    detail_pages: HashSet<String>,
    /// Whether this playlist was opened from a Home card.
    detail_from_home: bool,
    /// Playlist whose tracks `detail_tracks` holds, on screen or not.
    detail_owner: Option<String>,
    /// Changes when the list is replaced, so older page requests are dropped.
    detail_generation: u64,
    /// Background pages never replace the visible playlist one block at a time.
    playlist_refresh: Option<playlist_refresh::Refresh>,
    /// Invalidates an in-flight account snapshot after a local playlist edit.
    playlist_edit_generation: u64,
    /// Number of account playlist edits still waiting for their result.
    playlist_edit_pending: usize,
    /// The open playlist: description and the facts under its tracks.
    detail_playlist: Option<am_core::Playlist>,
    queue: Vec<Track>,
    queue_entries: queue::Entries,
    queue_history: queue::History,
    queue_index: usize,
    /// The station whose next page should be requested when its queue ends.
    station: Option<StationPlayback>,
    /// Album or playlist the queue was started from.
    pub(crate) queue_source: Option<String>,
    /// Where the songs added from this computer go: here, or also on the
    /// account. The last choice is proposed again.
    pub(crate) add_only_here: bool,
    collapsed_sections: std::collections::BTreeSet<SidebarSection>,
    /// The songs of this computer that the account has too.
    shared_songs: std::collections::HashSet<String>,
    station_generation: u64,
    /// Logical client size used when the next window is created.
    window_size: Option<(f32, f32)>,
    /// Restores the saved position only for the track that requested it.
    pending_restore: Option<PendingRestore>,
    /// The first session restore waits for the offline registry.
    startup_restore_pending: bool,
    /// A non-playing restored track must not advance the queue on its first
    /// late TrackEnded event.
    suppress_track_end: bool,
    autosave: session::Autosave,
    last_session_save: Option<std::time::Instant>,
    /// Failed tracks skipped since one last played to its end or was chosen by hand.
    skipped: u32,
    loading: loading::Loading,
    preloader: am_applemusic::PreloadManager,
    now: Option<Track>,
    pub(crate) sound: song_sound::SongSound,
    history_mode: HistoryMode,
    listening_time: listening_time::ListeningTime,
    /// Start timestamp and container of the current remote play activity.
    activity_started_at_ms: Option<u64>,
    activity_container: Option<am_applemusic::activity::ActivityContainer>,
    transport: Transport,
    position_ms: u64,
    duration_ms: Option<u64>,
    scrubbing: Option<f32>,
    /// The position of the slider; the configuration and the engine have its gain.
    volume: f32,
    /// The volume before the sound was turned off.
    unmuted: f32,
    debug: bool,
    stats: Option<LiveStats>,
    shuffle: bool,
    space_artists: bool,
    /// Stable while a transition and its preload are being prepared.
    shuffle_draw: usize,
    /// The queue in its own order, while shuffle is on.
    unshuffled: Option<Vec<Track>>,
    repeat: Repeat,
    /// The song of now was gone back to: the player turns the other way.
    pub(crate) turned_back: bool,
    turning_back: bool,
    dark: bool,
    /// When the theme of the system was last looked up.
    theme_checked: Instant,
    path: PathReport,
    #[cfg(target_os = "macos")]
    airplay: bool,
    devices: Vec<DeviceInfo>,
    lyrics: Vec<am_applemusic::lyrics::LyricLine>,
    /// Apple answered that the current song has no lyrics.
    lyrics_missing: bool,
    /// Addresses whose image the interface already holds.
    artwork_loaded: HashSet<String>,
    recently_added: Vec<Track>,
    artwork_pending: HashSet<String>,
    detail_artwork: Option<Artwork>,
    status: Option<String>,
    error: Option<String>,
    /// Toast notifications waiting for the next rust-glass frame.
    notifications: Vec<Notification>,
    progress: Option<(u64, Option<u64>)>,
    cookie_input: String,
    /// The account connected next is signed in on the web only.
    web_connect: bool,
    login_email: String,
    login_password: String,
    login_code: String,
    pending_2fa: Option<am_auth::PendingTwoFactor>,
    /// Store session returned by the password sign-in, persisted with the catalog session.
    pending_store: Option<am_auth::store::StoreSession>,
    pending_store_windows: Option<am_auth::store::StoreSession>,
    account_busy: bool,
    account_note: Option<String>,
    folder_input: String,
    /// Measured tier per track id, filled in the background after a search.
    quality_hint: HashMap<String, QualityTier>,
    /// Quality measured from the actual local audio file. Local rows do not
    /// use the catalog's advertised badge until this probe has completed.
    local_quality: HashMap<String, QualityTier>,
    local_quality_pending: HashSet<String>,
    favourites: Vec<Track>,
    /// Favourites stored in this device's database, kept separate from the
    /// account ratings so a cloud refresh cannot delete local rows.
    local_favourites: Vec<Track>,
    /// Last successfully read Apple ratings; `None` means not loaded yet.
    account_favourites: Option<Vec<Track>>,
    account_favourites_complete: bool,
    favourite_ids: HashSet<String>,
    /// Recently played tracks, newest first.
    played: Vec<Track>,
    recent: collections::History,
    local_playlists: Vec<am_db::Playlist>,
    /// The library generation that supplied the local playlist links.
    local_playlist_generation: u64,
    smart: smart_playlists::Playlists,
    /// Visible account playlist ID to the local copy made at creation.
    playlist_links: HashMap<String, i64>,
    /// Local tracks on their way to (or just arrived in) the cloud library.
    uploads: std::collections::HashMap<String, UploadPhase>,
    /// ID of tracks whose removal from the library is still running.
    removal_pending: HashSet<String>,
    local_covers: HashMap<i64, Artwork>,
    cover_uploads: HashMap<String, playlist_cover::Upload>,
    local_editor: local_editor::LocalEditor,
    pub(crate) new_playlist: NewPlaylist,
    playlist_assistant: playlist_assistant::Assistant,
    /// Room taken on the disk, once measured.
    pub(crate) storage: Option<Storage>,
    pub(crate) listening: Option<[Listening; 3]>,
    pub(crate) listening_week: Option<Box<am_db::listening::Week>>,
    listening_request: u64,
    /// What `config.toml` last received, to write it only when a setting changes.
    saved_config: Config,
    discord_status: discord::Status,
    preferences: preferences::Destination,
    updater: update::Updater,
    lastfm: lastfm::LastFm,
    connect: connect::ConnectState,
    /// Asked after the program was moved to another disk.
    data_move: Option<data_move::Ask>,
}

impl App {
    pub fn new(services: Arc<Services>) -> (Self, Task<Message>) {
        let config = services.config.lock().clone();
        // With web access there is no library service to wait for.
        let account = services.session.load();
        let web_only = account.as_ref().is_some_and(|saved| saved.web_only);
        let library_cache = library_cache::LibraryCache::new(
            &services,
            account.as_ref(),
            !config.library.disable_snapshots,
        );
        let restore_library = library_cache.restore();
        let smart = smart_playlists::Playlists::load(&services, account.as_ref());
        drop(account);
        let library_link = if web_only {
            LibraryLink::Ready
        } else {
            LibraryLink::default()
        };
        lang::set(lang::selected(config.ui.language.as_deref()));
        let mut session = session::load(&services.paths.data_dir);
        let (stations, station_error) = match stations::load(&services.paths.data_dir) {
            Ok(stations) => (stations, None),
            Err(error) => {
                tracing::warn!(%error, "the stations can't be read");
                (Vec::new(), Some(fill("Stations not read: {0}", &[&error])))
            }
        };
        let resume = config.audio.resume_last_queue;
        // Opening the client must never autoplay: keep the saved position and
        // queue, but restore the current track in Paused state.
        let startup_transport = session::SessionTransport::Paused;
        if resume {
            session.queue_entries = session
                .queue_entries
                .restored(&session.queue, session.unshuffled.as_deref());
            if let Some(station) = session.station.as_mut() {
                session.queue_entries.migrate_suggestions(
                    &station.similar,
                    &session.queue,
                    session.unshuffled.as_deref(),
                );
                station.similar.clear();
            }
        }
        let pending_restore = if resume {
            session.current_track.as_ref().map(|track| PendingRestore {
                track_id: track.id.0.clone(),
                position_ms: session.position_ms,
                transport: startup_transport,
                started: false,
            })
        } else {
            None
        };
        let covers = services.paths.artwork_cache.clone();
        std::thread::spawn(move || artwork_disk::prune(&covers, artwork_disk::LIMIT));
        // The queue can outlive the process. Keep its open-ended source too,
        // otherwise a restored station queue stops at its last saved track.
        let restored_station = if resume {
            session.station.clone().and_then(|mut station| {
                if session.queue.is_empty() || station.id.is_empty() {
                    return None;
                }
                station.generation = 1;
                station.loading = false;
                station.ready = true;
                station.play_when_loaded = false;
                if matches!(&station.source, ContinuationSource::Station) {
                    // MusicKit's next-tracks action is stateful; its response
                    // link can be identical for every batch.
                    station.next = Some(format!("/v1/me/stations/next-tracks/{}", station.id));
                } else if matches!(&station.source, ContinuationSource::Local) {
                    if !stations
                        .iter()
                        .any(|definition| definition.id.as_str() == station.id.as_str())
                    {
                        return None;
                    }
                    if station.next.is_none() {
                        station.next = Some(crate::stations::initial_local_cursor());
                    }
                } else if station.next.is_none() {
                    return None;
                }
                Some(station)
            })
        } else {
            None
        };
        let station_generation = if restored_station.is_some() { 1 } else { 0 };
        let downloads = services.catalog.downloads(services.paths.downloads_dir());
        let mut lastfm = lastfm::LastFm::load(&services.paths.data_dir);
        lastfm.set_sharing_paused(config.paused_sharing);
        let has_apple = services.session.path().exists() || services.apple.read().is_some();
        let mut app = Self {
            home: Default::default(),
            lastfm,
            discovery: discovery::Discovery::load(&services.paths.data_dir),
            friends: friends::Friends::load(&services.paths.data_dir),
            spotify: spotify::Spotify::load(&services.paths.data_dir, has_apple),
            following: following::Following::load(&services.paths.data_dir),
            stations,
            station_create_pending: false,
            station_native_loading: false,
            station_delete_pending: HashSet::new(),
            artists: Default::default(),
            tall_covers: HashMap::new(),
            tall_cover_order: Default::default(),
            services,
            downloads,
            download_records: Vec::new(),
            download_load_generation: 0,
            download_metadata: HashMap::new(),
            download_groups: Vec::new(),
            // Known once the groups are read.
            downloads_matched: true,
            download_groups_asked: false,
            mixing: None,
            mix: None,
            heard: Default::default(),
            video: Default::default(),
            sound: Default::default(),
            linked_song: None,
            upcoming_song: None,
            handoffs: Default::default(),
            download_progress: HashMap::new(),
            download_pending: HashSet::new(),
            download_removing: HashSet::new(),
            playlist_download: None,
            playlist_download_generation: 0,
            screen: session.screen.clone(),
            history: Vec::new(),
            ahead: Vec::new(),
            forwarded: false,
            search: String::new(),
            results: None,
            search_state: Default::default(),
            playlists: Vec::new(),
            playlist_folders: Vec::new(),
            folder_edits: Default::default(),
            pinned_playlists: Vec::new(),
            pinned_songs: Default::default(),
            song_pin_pending: std::collections::HashSet::new(),
            properties_loaded: None,
            properties_lyrics: None,
            properties_picture: None,
            track_edits: Vec::new(),
            play_after_load: None,
            account_sync_running: false,
            account_sync_generation: 0,
            sync_refusals: Default::default(),
            last_account_sync: None,
            library_lists: Default::default(),
            account_songs_read: false,
            library_cache,
            library_revision: 0,
            blocked_pages: 0,
            last_pins_sync: None,
            daap_watcher: Some(am_cloudsync::daap::DaapWatcher::new()),
            library_authorization: None,
            daap_watch_running: false,
            daap_watch_healthy: false,
            daap_watch_retry_at: None,
            daap_watch_generation: 0,
            library_link,
            fonts_arrived: false,
            font_picked: None,
            pending_changed_playlists: None,
            pending_full_sync: false,
            account_sync_changed: false,
            pin_pending: HashSet::new(),
            library: LibrarySnapshot::default(),
            detail_tracks: Arc::default(),
            detail_title: String::new(),
            detail_album: None,
            library_items: Default::default(),
            artist_pictures: Default::default(),
            credits: Default::default(),
            track_links: HashMap::new(),
            profile: None,
            detail_loading: false,
            detail_total: None,
            detail_next: None,
            detail_pages: HashSet::new(),
            detail_from_home: false,
            detail_owner: None,
            detail_generation: 0,
            playlist_refresh: None,
            playlist_edit_generation: 0,
            playlist_edit_pending: 0,
            detail_playlist: None,
            queue: if resume {
                session.queue.clone()
            } else {
                Vec::new()
            },
            queue_entries: if resume {
                session.queue_entries.clone()
            } else {
                Default::default()
            },
            queue_history: Default::default(),
            queue_index: if resume { session.queue_index } else { 0 },
            station: restored_station,
            queue_source: session.queue_source.clone().filter(|_| resume),
            add_only_here: session.add_only_here,
            collapsed_sections: session.collapsed_sections.clone(),
            shared_songs: std::collections::HashSet::new(),
            station_generation,
            window_size: session.window_size,
            pending_restore,
            startup_restore_pending: true,
            suppress_track_end: false,
            autosave: session::Autosave::new(session.clone()),
            last_session_save: None,
            skipped: 0,
            loading: loading::Loading::default(),
            preloader: am_applemusic::PreloadManager::new(),
            now: if resume {
                session.current_track.clone()
            } else {
                None
            },
            history_mode: session.history_mode,
            listening_time: Default::default(),
            activity_started_at_ms: None,
            activity_container: None,
            transport: if resume && session.current_track.is_some() {
                startup_transport.into()
            } else if resume {
                session.transport.into()
            } else {
                Transport::Idle
            },
            position_ms: if resume { session.position_ms } else { 0 },
            duration_ms: if resume {
                session
                    .current_track
                    .as_ref()
                    .and_then(|track| track.duration_ms)
            } else {
                None
            },
            scrubbing: None,
            volume: volume::position(config.audio.volume),
            unmuted: volume::position(config.audio.volume),
            debug: config.ui.debug,
            stats: None,
            shuffle: if resume { session.shuffle } else { false },
            space_artists: session.space_artists,
            shuffle_draw: rand::random(),
            unshuffled: if resume {
                session.unshuffled.clone()
            } else {
                None
            },
            repeat: if resume { session.repeat } else { Repeat::Off },
            turned_back: false,
            turning_back: false,
            dark: system_theme::prefers_dark()
                .filter(|_| config.ui.follow_system_theme)
                .unwrap_or(config.ui.dark),
            theme_checked: Instant::now(),
            path: PathReport::empty(),
            #[cfg(target_os = "macos")]
            airplay: false,
            devices: Vec::new(),
            lyrics: Vec::new(),
            lyrics_missing: false,
            artwork_loaded: HashSet::new(),
            recently_added: Vec::new(),
            artwork_pending: HashSet::new(),
            detail_artwork: None,
            status: None,
            error: station_error,
            notifications: Vec::new(),
            progress: None,
            cookie_input: String::new(),
            web_connect: false,
            login_email: String::new(),
            login_password: String::new(),
            login_code: String::new(),
            pending_2fa: None,
            pending_store: None,
            pending_store_windows: None,
            account_busy: false,
            account_note: None,
            folder_input: String::new(),
            quality_hint: HashMap::new(),
            local_quality: HashMap::new(),
            local_quality_pending: HashSet::new(),
            favourites: Vec::new(),
            local_favourites: Vec::new(),
            account_favourites: None,
            account_favourites_complete: false,
            favourite_ids: HashSet::new(),
            played: Vec::new(),
            recent: collections::History::with_limit(session.history_limit),
            local_playlists: Vec::new(),
            local_playlist_generation: 0,
            smart,
            playlist_links: HashMap::new(),
            removal_pending: HashSet::new(),
            uploads: std::collections::HashMap::new(),
            local_covers: HashMap::new(),
            cover_uploads: HashMap::new(),
            local_editor: Default::default(),
            new_playlist: NewPlaylist::default(),
            playlist_assistant: Default::default(),
            storage: None,
            listening: None,
            listening_week: None,
            listening_request: 0,
            updater: Default::default(),
            connect: Default::default(),
            data_move: None,
            discord_status: discord::Status::default(),
            saved_config: config,
            preferences: Default::default(),
        };
        if app.spotify.connected() {
            let task = app.spotify.start();
            return (app, task);
        }
        let saved = app.load_song_sound();
        (
            app,
            Task::batch([
                saved,
                restore_library,
                Task::done(Message::RefreshLibrary),
                Task::done(Message::LoadDownloads),
                Task::done(Message::LoadAvatar),
                Task::done(Message::LoadHome),
                Task::done(Message::LoadNativeStations),
            ]),
        )
    }

    /// Writes the settings to disk as soon as they differ from the last write.
    /// Runs on every tick, so dragging a slider costs one write per tick at most.
    pub(crate) fn save_config_if_changed(&mut self) {
        let snapshot = {
            let current = self.services.config.lock();
            if *current == self.saved_config {
                return;
            }
            current.clone()
        };
        // TOML accepts NaN, which compares unequal even to itself. Keep the
        // previous comparison for that case so it never triggers a write loop.
        if !snapshot.eq(&snapshot) && format!("{snapshot:?}") == format!("{:?}", self.saved_config)
        {
            return;
        }
        // Recorded even on failure, so one bad write is not retried every tick.
        self.saved_config = snapshot;
        let path = &self.services.paths.config_file;
        // A file that does not parse was loaded as defaults: keep a copy of it.
        if path.exists() && am_config::Config::load_strict(path).is_err() {
            if let Err(error) = std::fs::copy(path, path.with_extension("toml.bak")) {
                self.error = Some(fill("Settings not saved: {0}", &[&error]));
                return;
            }
        }
        if let Err(error) = self.saved_config.save(path) {
            self.error = Some(fill("Settings not saved: {0}", &[&error]));
        }
    }

    fn session_state(&self) -> session::SessionState {
        let mut state = session::SessionState {
            window_size: self.window_size,
            screen: self.screen.clone(),
            queue: self.queue.clone(),
            queue_entries: self.queue_entries.clone(),
            queue_index: self.queue_index,
            current_track: self.now.clone(),
            position_ms: self.position_ms(),
            progress_id: None,
            shuffle: self.shuffle,
            space_artists: self.space_artists,
            unshuffled: self.unshuffled.clone(),
            repeat: self.repeat,
            transport: self.transport.into(),
            station: self.station.clone(),
            queue_source: self.queue_source.clone(),
            add_only_here: self.add_only_here,
            history_mode: self.history_mode,
            history_limit: self.recent.limit(),
            collapsed_sections: self.collapsed_sections.clone(),
        };
        // The queue of the device under control is not of this one.
        if let Some(aside) = self.connect.aside() {
            state.queue = aside.queue.clone();
            state.queue_entries = aside.queue_entries.clone();
            state.queue_index = aside.queue_index;
            state.current_track = aside.now.clone();
            state.position_ms = aside.position_ms;
            state.shuffle = aside.shuffle;
            state.unshuffled = aside.unshuffled.clone();
            state.repeat = aside.repeat;
            state.transport = session::SessionTransport::Paused;
            state.station = aside.station.clone();
            state.queue_source = aside.queue_source.clone();
        }
        state
    }

    /// Writes the complete interface state, including the final playback
    /// position. The volume remains in `config.toml`, where it was already
    /// persisted by `SetVolume`.
    pub(crate) fn save_session_state(&mut self) {
        self.autosave.finish(true);
        let state = self.session_state().normalized();
        self.last_session_save = Some(std::time::Instant::now());
        match session::save(&self.services.paths.data_dir, &state) {
            Ok(()) => self.autosave.saved = Some(state),
            Err(error) => {
                tracing::warn!(%error, "saving the UI state failed");
                self.error = Some(fill("Window state not saved: {0}", &[&error]));
            }
        }
    }

    /// Compare the live queues by reference before making an owned copy.
    /// Do the small comparisons first, so a changed route or song is cheap.
    fn same_session_base(&self, state: &session::SessionState) -> bool {
        state.window_size == session::window_size(self.window_size)
            && state.screen == self.screen
            && state.collapsed_sections == self.collapsed_sections
            && state.queue_index == session::queue_index(self.queue_index, self.queue.len())
            && state.shuffle == self.shuffle
            && state.space_artists == self.space_artists
            && state.repeat == self.repeat
            && state.add_only_here == self.add_only_here
            && state.history_mode == self.history_mode
            && state.history_limit == self.recent.limit()
            && state.queue_source == self.queue_source
            && state.current_track == self.now
            && state.station == self.station
            && state.queue_entries == self.queue_entries
            && state.queue == self.queue
            && state.unshuffled == self.unshuffled
    }

    /// Avoids a disk write on every engine position event. The close path
    /// calls `save_session_state` directly and therefore never loses the last
    /// few milliseconds.
    fn session_write_if_changed(&mut self) -> Option<session::Write> {
        if self
            .last_session_save
            .is_some_and(|last| last.elapsed() < Duration::from_secs(2))
            // Already saved, and it doesn't change until the control ends.
            || self.is_remote_controlling()
        {
            return None;
        }
        if !self.autosave.finish(false) {
            return None;
        }
        // A check that found no change also starts a new interval. Otherwise
        // the next 80 ms tick would compare a paused queue all over again.
        self.last_session_save = Some(std::time::Instant::now());
        let position = self.position_ms();
        let transport = self.transport.into();
        // Move the last snapshot into a progress write. Only a change to the
        // underlying session needs a new copy of the queues.
        let state = match self.autosave.saved.take() {
            Some(mut saved) if self.same_session_base(&saved) => {
                if saved.position_ms == position && saved.transport == transport {
                    self.autosave.saved = Some(saved);
                    return None;
                }
                saved.position_ms = position;
                saved.transport = transport;
                saved
            }
            _ => self.session_state().normalized(),
        };
        Some(self.autosave.prepare(&self.services.paths.data_dir, state))
    }

    fn navigate(&mut self, screen: Screen) -> Task<Message> {
        if self.screen == screen {
            // Re-selecting the current route must not duplicate requests.
            return Task::none();
        }
        if Self::is_detail_screen(&self.screen) && !Self::is_detail_screen(&screen) {
            self.invalidate_detail();
        }
        self.ahead.clear();
        self.forwarded = false;
        self.remember_page();
        if self.screen == Screen::Friends {
            self.friends.stop_matching();
        }
        self.screen = screen.clone();
        self.load_screen(&screen)
    }

    fn load_screen(&mut self, screen: &Screen) -> Task<Message> {
        match screen {
            Screen::Home => Task::batch([
                Task::done(Message::LoadAvatar),
                Task::done(Message::LoadPlaylists),
                Task::done(Message::LoadHome),
            ]),
            Screen::Browse => self.load_browse(),
            Screen::Radio => self.load_radio(),
            Screen::Library
            | Screen::RecentlyAdded
            | Screen::Albums
            | Screen::Artists
            | Screen::Songs
            | Screen::LocalSongs => Task::batch([
                Task::done(Message::RefreshLibrary),
                Task::done(Message::OpenLibraryPage),
            ]),
            Screen::SmartPlaylist(_) => Task::batch([
                Task::done(Message::RefreshLibrary),
                Task::done(Message::LoadCollections),
                Task::done(Message::OpenLibraryPage),
            ]),
            Screen::Favourites => Task::batch([
                Task::done(Message::LoadCollections),
                Task::done(Message::OpenLibraryPage),
            ]),
            Screen::History | Screen::Playlists => Task::done(Message::LoadCollections),
            Screen::Downloaded => Task::done(Message::LoadDownloads),
            Screen::DownloadedGroup(id) => Task::batch([
                Task::done(Message::LoadDownloads),
                self.load_group_details(id),
                self.look_up_library(
                    "albums",
                    id.strip_prefix(collection_menu::ALBUM_DOWNLOAD)
                        .unwrap_or_default()
                        .to_string(),
                ),
            ]),
            Screen::Stations => Task::done(Message::LoadNativeStations),
            Screen::Settings => self.load_preferences(),
            Screen::Account => Task::batch([
                Task::done(Message::LoadAvatar),
                Task::done(Message::LoadCollections),
                self.update_settings(Message::LoadListening),
            ]),
            Screen::NewPlaylist => {
                self.new_playlist.folder = None;
                let collections = Task::done(Message::LoadCollections);
                if self.library_lists.songs_are_fresh() {
                    collections
                } else {
                    Task::batch([collections, Task::done(Message::OpenLibraryPage)])
                }
            }
            Screen::Search if !self.library_lists.songs_are_fresh() => Task::batch([
                Task::done(Message::Search(search::SearchMsg::LoadCategories)),
                Task::done(Message::OpenLibraryPage),
            ]),
            Screen::Search => Task::done(Message::Search(search::SearchMsg::LoadCategories)),
            _ => Task::none(),
        }
    }

    /// Reopens the saved page without adding a spurious Back entry.
    fn restore_screen(&mut self) -> Task<Message> {
        match self.screen.clone() {
            Screen::Album(id) => Task::done(Message::OpenAlbum(id)),
            Screen::Playlist(id) => Task::done(Message::OpenPlaylist(id)),
            Screen::Artist(name) => self.open_artist_route(name),
            // The other pages are already loaded by the startup tasks. Browse
            // and Search are the only ones that need an additional request.
            Screen::Browse => self.load_browse(),
            Screen::Radio => self.load_radio(),
            Screen::Search => self.load_screen(&Screen::Search),
            Screen::Downloaded | Screen::DownloadedGroup(_) => Task::done(Message::LoadDownloads),
            _ => Task::none(),
        }
    }

    fn is_detail_screen(screen: &Screen) -> bool {
        matches!(
            screen,
            Screen::Album(_) | Screen::Playlist(_) | Screen::Artist(_)
        )
    }

    /// Drops the detail working set when its route is left. Returning to the
    /// route loads a fresh page instead of retaining hidden pagination.
    fn invalidate_detail(&mut self) {
        self.play_after_load = None;
        self.playlist_refresh = None;
        self.detail_pages.clear();
        self.library_cache.opening = None;
        self.detail_generation += 1;
        self.detail_owner = None;
        Arc::make_mut(&mut self.detail_tracks).clear();
        self.detail_playlist = None;
        self.detail_album = None;
        self.detail_artwork = None;
        self.detail_total = None;
        self.detail_next = None;
        self.detail_from_home = false;
        self.detail_loading = false;
    }

    /// Makes `owner` the playlist being loaded and drops older page requests.
    fn replace_detail(&mut self, owner: Option<String>) {
        // The first page also replaces the detail, keeping the same owner.
        if self.detail_owner != owner {
            self.play_after_load = None;
        }
        self.playlist_refresh = None;
        self.detail_pages.clear();
        self.library_cache.opening = None;
        if owner.is_none() {
            self.detail_next = None;
            self.detail_from_home = false;
        }
        self.detail_owner = owner;
        self.detail_generation += 1;
    }

    /// Two rows represent the same song when they have the same identity or
    /// the same metadata and a compatible duration. Local rows are inserted
    /// first, so the already available file wins over its cloud twin.
    fn same_song(left: &Track, right: &Track) -> bool {
        if left.id == right.id {
            return true;
        }
        let albums_match = left.album.is_empty()
            || right.album.is_empty()
            || left.album.to_lowercase() == right.album.to_lowercase();
        if left.title.to_lowercase() != right.title.to_lowercase()
            || left.artist.to_lowercase() != right.artist.to_lowercase()
            || !albums_match
        {
            return false;
        }
        match (left.duration_ms, right.duration_ms) {
            (Some(left), Some(right)) => left.abs_diff(right) <= 3_000,
            _ => true,
        }
    }

    /// Rebuilds the visible library without discarding either local or cloud
    /// rows. This is called after either source changes.
    fn rebuild_library_tracks(&mut self) {
        self.library_revision = self.library_revision.wrapping_add(1);
        self.smart.library_changed();
        (self.library.tracks, self.shared_songs) =
            merge_library_tracks(&self.library.local_tracks, &self.library.account_tracks);
        self.order_songs();
        self.rebuild_library_artists();
        self.refresh_search_library();
    }

    /// Rebuilds the visible albums after either source changes.
    fn rebuild_library_albums(&mut self) {
        self.library_revision = self.library_revision.wrapping_add(1);
        let library = &mut self.library;
        let account = library.account_albums.as_deref().unwrap_or_default();
        library.albums =
            merge_library_albums(&library.local_albums, &library.local_tracks, account);
        let mut recent: Vec<_> = account
            .iter()
            .filter(|album| album.added.is_some())
            .collect();
        recent.sort_by(|left, right| right.added.cmp(&left.added));
        library.recent_albums = recent
            .into_iter()
            .take(RECENT_ALBUMS)
            .map(|album| album.album.clone())
            .collect();
    }

    /// Drops what was read from the account: it is another one, or none.
    fn forget_account_library(&mut self) {
        self.clear_listening();
        self.library_cache.leave();
        self.listening_time.finish(false);
        self.cover_uploads.clear();
        self.pinned_songs.clear();
        self.song_pin_pending.clear();
        if self
            .detail_owner
            .as_deref()
            .is_some_and(|id| !id.starts_with("db:"))
        {
            self.invalidate_detail();
            self.detail_title.clear();
            self.play_after_load = None;
        }
        self.library.account_tracks.clear();
        self.library.account_albums = None;
        self.library_items.forget();
        self.removal_pending.clear();
        self.artist_pictures.forget();
        self.account_songs_read = false;
        self.library_lists.forget();
        self.rebuild_library_tracks();
        self.rebuild_library_albums();
        self.account_favourites = None;
        self.account_favourites_complete = false;
        self.rebuild_favourites();
    }

    /// Why a list of the account is empty when that does not mean it has
    /// nothing in it: `read` tells whether it is known.
    pub(crate) fn library_wait(&self, read: bool) -> Option<&'static str> {
        if read || self.services.apple.read().is_none() {
            None
        } else if self.library_lists.failing(SyncScope::of(&self.screen)) {
            Some(tr("Apple Music isn’t answering. Trying again shortly."))
        } else {
            Some(tr("Loading…"))
        }
    }

    /// Combines device-local favourites with the latest Apple ratings. The
    /// ids of equivalent local/cloud twins are marked too, so the heart is
    /// consistent whichever row is being drawn.
    fn rebuild_favourites(&mut self) {
        self.smart.library_changed();
        (self.favourites, self.favourite_ids) = merge_favourites(
            &self.local_favourites,
            self.account_favourites.as_deref().unwrap_or_default(),
            &self.library.tracks,
        );
        self.lastfm_favourites_loaded();
    }

    /// Starts the next step of the library change listener, if it is idle.
    fn start_daap_watch(&mut self) -> Option<Task<Message>> {
        if self.daap_watch_running
            || self.library_authorization.is_some()
            || self.web_only()
            || self.services.apple.read().is_none()
            || self.library_link == LibraryLink::SignInNeeded
        {
            return None;
        }
        if self
            .daap_watch_retry_at
            .is_some_and(|at| std::time::Instant::now() < at)
        {
            return None;
        }
        let watcher = self.daap_watcher.take()?;
        self.daap_watch_running = true;
        let data_dir = self.services.paths.data_dir.clone();
        let generation = self.daap_watch_generation;
        let limit = if self.library_link == LibraryLink::Ready {
            WATCH_TIMEOUT
        } else {
            LINK_TIMEOUT
        };
        Some(Task::perform(
            async move {
                let step = tokio::time::timeout(limit, watcher.step(&data_dir)).await;
                let (watcher, outcome) = match step {
                    Ok((watcher, outcome)) => (
                        watcher,
                        outcome.map_err(|error| WatchFailure {
                            reason: error.to_string(),
                            needs_sign_in: error.needs_sign_in(),
                            busy: error.is_busy(),
                            authorization: match error {
                                am_cloudsync::CloudSyncError::AuthorizationRequired(request) => {
                                    Some(request)
                                }
                                _ => None,
                            },
                        }),
                    ),
                    Err(_) => (
                        am_cloudsync::daap::DaapWatcher::new(),
                        Err(WatchFailure {
                            reason: tr("no answer in time").into(),
                            authorization: None,
                            needs_sign_in: false,
                            busy: false,
                        }),
                    ),
                };
                WatchHandoff(Arc::new(parking_lot::Mutex::new(Some((watcher, outcome)))))
            },
            move |handoff| Message::DaapWatchStep {
                generation,
                handoff,
            },
        ))
    }

    /// Forgets what is known about the library: the account has changed.
    fn reset_library_link(&mut self) {
        self.sync_refusals = Default::default();
        self.daap_watch_generation += 1;
        self.daap_watcher = Some(am_cloudsync::daap::DaapWatcher::new());
        self.library_authorization = None;
        self.daap_watch_running = false;
        self.daap_watch_healthy = false;
        self.daap_watch_retry_at = None;
        self.library_link = self.unchecked_link();
    }

    /// Whether the account is signed in on the web only, without the library
    /// service of Apple's apps.
    pub(crate) fn web_only(&self) -> bool {
        self.services
            .session
            .load()
            .is_some_and(|saved| saved.web_only)
    }

    /// The state of the library before it is asked: with web access there is
    /// no library service to wait for.
    fn unchecked_link(&self) -> LibraryLink {
        if self.web_only() {
            LibraryLink::Ready
        } else {
            LibraryLink::Checking
        }
    }

    fn start_account_sync(&mut self) -> Option<Task<Message>> {
        if self.account_sync_running
            || self.services.apple.read().is_none()
            || self.library_link.blocked()
        {
            return None;
        }
        self.account_sync_running = true;
        self.account_sync_generation += 1;
        let generation = self.account_sync_generation;
        let catalog = self.services.catalog.clone_refs();
        let data_dir = self.services.paths.data_dir.clone();
        let open_playlist =
            if self.playlist_edit_pending == 0 && self.library_cache.opening.is_none() {
                match &self.screen {
                    Screen::Playlist(id) if !id.starts_with("db:") => Some(id.clone()),
                    _ => None,
                }
            } else {
                // Do not fetch a page while a local edit is still in flight: the
                // server may not have applied that edit yet.
                None
            };
        // A DAAP delta that names the changed playlists limits the download to
        // them: no library, no ratings, and the open playlist only if it is
        // one of those.
        let targeted = if self.pending_full_sync {
            None
        } else {
            self.pending_changed_playlists.take()
        };
        self.pending_full_sync = false;
        self.pending_changed_playlists = None;
        let open_playlist = match (&targeted, open_playlist) {
            (Some(changed), Some(id)) => changed.contains(&id).then_some(id),
            (_, open) => open,
        };
        let open_playlist_edit_generation = self.playlist_edit_generation;
        self.library_cache.sync_detail = Some(self.detail_generation);
        // Pins come from a complete DAAP handshake and snapshot: on the five-second
        // poll that was a heavy exchange for a list that rarely changes. A forced
        // sync (`last_account_sync` cleared) still refreshes them at once.
        let include_pins = self.last_account_sync.is_none()
            || self
                .last_pins_sync
                .is_none_or(|last| last.elapsed() >= PINS_SYNC_INTERVAL);
        if include_pins {
            self.last_pins_sync = Some(std::time::Instant::now());
        }
        let lists = if targeted.is_none() {
            self.poll_lists()
        } else {
            Task::none()
        };
        let rest = Task::perform(
            async move {
                sync_account(
                    catalog,
                    data_dir,
                    open_playlist,
                    include_pins,
                    open_playlist_edit_generation,
                )
                .await
            },
            move |result| Message::AccountSyncLoaded { generation, result },
        );
        Some(Task::batch([lists, rest]))
    }

    fn open_playlist(&mut self, id: String, from_home: bool) -> Task<Message> {
        tracing::info!(playlist_id = %id, from_home, "opening playlist");
        self.detail_from_home = from_home;
        self.detail_next = None;
        self.detail_loading = true;
        Arc::make_mut(&mut self.detail_tracks).clear();
        self.replace_detail(Some(id.clone()));
        self.detail_artwork = None;
        self.error = None;
        let known = self
            .playlists
            .iter()
            .find(|playlist| playlist.id.0 == id)
            .or_else(|| {
                self.results.as_ref().and_then(|results| {
                    results
                        .playlists
                        .iter()
                        .find(|playlist| playlist.id.0 == id)
                })
            });
        self.detail_playlist = known.cloned();
        self.detail_title = known
            .map(|playlist| playlist.name.clone())
            .unwrap_or_else(|| tr("Playlist").into());
        self.detail_artwork = known.and_then(|playlist| playlist.artwork.clone());
        if let Some(row) = collections::local_playlist_row(&id) {
            return self.open_local_playlist(row);
        }
        Task::batch([
            self.navigate(Screen::Playlist(id.clone())),
            self.load_playlist_rows(id),
        ])
    }

    /// Whether a background playlist snapshot contains something new. The
    /// first page is compared with the prefix already displayed: a playlist
    /// with several pages is not reloaded on every five-second poll when its
    /// first page is unchanged.
    fn open_playlist_changed(&mut self, open: &AccountPlaylistSnapshot) -> bool {
        let Ok((playlist, tracks, next)) = &open.result else {
            return false;
        };
        let Some(current) = self.detail_playlist.as_mut() else {
            return true;
        };
        // While the remaining pages are still downloading, the displayed list is
        // partial by design: do not restart the download.
        if self.detail_loading || self.playlist_refresh.is_some() {
            return false;
        }
        // `detail_next` is deliberately not compared: once every page is loaded
        // it is `None`, whereas the first page always carries a cursor, so the
        // comparison would report a change on every poll and reload a
        // multi-page playlist in an endless loop.
        let _ = next;
        let total_differs = match (self.detail_total, playlist.track_count) {
            (Some(local), Some(remote)) => local != remote,
            _ => false,
        };
        if current.id.0 != open.id || current.id != playlist.id {
            return true;
        }
        playlist_refresh::renew_cover(&mut current.artwork, &playlist.artwork);
        playlist_refresh::renew_cover(&mut self.detail_artwork, &playlist.artwork);
        current != playlist
            || total_differs
            || playlist_prefix_changed(&mut self.detail_tracks, tracks)
    }

    fn apply_account_sync(&mut self, mut snapshot: AccountSyncSnapshot) -> Task<Message> {
        if let Some(open) = &mut snapshot.open_playlist {
            if let Ok((_, tracks, _)) = &mut open.result {
                self.freshen(tracks);
            }
        }
        self.library_cache.sidebar_request = self.library_cache.sidebar_request.wrapping_add(1);
        let playlists_changed =
            playlist_refresh::playlists_changed(&mut self.playlists, &snapshot.playlists);
        let pins_changed = match &snapshot.pins {
            Ok(pins) => self.pinned_playlists != *pins,
            Err(_) => false,
        };
        let song_pins_changed = match &snapshot.song_pins {
            Some(Ok(pins)) => {
                let remote: std::collections::HashSet<String> = pins.iter().cloned().collect();
                self.song_pin_pending.is_empty() && self.pinned_songs != remote
            }
            _ => false,
        };
        let obsolete = self
            .library_cache
            .sync_detail
            .take()
            .is_some_and(|generation| generation != self.detail_generation);
        let open_is_stale = snapshot.open_playlist.is_some()
            && (obsolete
                || self.library_cache.opening.is_some()
                || snapshot.open_playlist_edit_generation != self.playlist_edit_generation);
        let open_is_current = !open_is_stale
            && snapshot
                .open_playlist
                .as_ref()
                .is_some_and(|open| matches!(&self.screen, Screen::Playlist(id) if *id == open.id));
        let missing_open = open_is_current
            && snapshot.open_playlist.as_ref().is_some_and(|open| {
                open.id.starts_with("p.")
                    && !snapshot
                        .playlists
                        .iter()
                        .any(|playlist| playlist.id.0.as_str() == open.id.as_str())
            });
        if playlists_changed {
            self.playlists = snapshot.playlists;
            self.refresh_playlist_links();
        }
        let mut folders_changed = false;
        if let Some(folders) = snapshot.folders.take() {
            let before = std::mem::take(&mut self.playlist_folders);
            self.show_playlist_folders(folders);
            folders_changed = before != self.playlist_folders;
        }
        if pins_changed && self.pin_pending.is_empty() {
            if let Ok(pins) = snapshot.pins {
                self.pinned_playlists = pins;
            }
        }
        if let Some(Ok(pins)) = snapshot.song_pins {
            if self.song_pin_pending.is_empty() {
                self.pinned_songs = pins.into_iter().collect();
                self.library_cache
                    .remember_pins(&self.pinned_songs, song_pins_changed);
            }
        }
        self.account_sync_changed = playlists_changed
            || folders_changed
            || (pins_changed && self.pin_pending.is_empty())
            || song_pins_changed
            || missing_open;
        self.remember_sidebar(
            playlists_changed || folders_changed || (pins_changed && self.pin_pending.is_empty()),
            playlists_changed,
        );
        // Never navigate away or replace a page the user left behind.
        if let Some(open) = snapshot.open_playlist.filter(|_| open_is_current) {
            if missing_open {
                let title = if self.detail_title.is_empty() {
                    open.id.clone()
                } else {
                    self.detail_title.clone()
                };
                Arc::make_mut(&mut self.detail_tracks).clear();
                self.detail_loading = false;
                self.detail_playlist = None;
                self.status = Some(fill("Playlist removed by another device: {0}", &[&title]));
                return Task::done(Message::Navigate(Screen::Playlists));
            }
            if self.open_playlist_changed(&open)
                || (open.result.is_err() && self.detail_playlist.is_none())
            {
                return self.refresh_playlist(open);
            }
        }
        Task::none()
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        if self.spotify.connected() {
            use spotify::{Action, Command};
            // Global media keys and stale playback tasks must not restart a
            // previously opened Apple or local queue behind Spotify.
            let command = match message {
                Message::Play => Command::Resume,
                Message::TogglePlay if self.spotify.player.playing => Command::Pause,
                Message::TogglePlay => Command::Resume,
                Message::Pause => Command::Pause,
                Message::Next => Command::Next,
                Message::Previous => Command::Previous,
                Message::Spotify(action) => return self.update_spotify(*action),
                Message::Tick
                | Message::WindowResized(..)
                | Message::Update(_)
                | Message::OpenLink(_)
                | Message::PrefetchArtworks(_)
                | Message::ArtworkLoaded { .. }
                | Message::ArtworksLoaded(_)
                | Message::ArtworksEvicted(_) => return self.update_inner(message),
                _ => return Task::none(),
            };
            return self.update_spotify(Action::Control(command));
        }
        self.update_inner(message)
    }

    fn update_inner(&mut self, message: Message) -> Task<Message> {
        if self.goes_to_remote(&message) {
            return Task::none();
        }
        // An explicit playback choice takes precedence over a playlist still loading.
        if self.play_after_load.is_some()
            && matches!(
                &message,
                Message::PlayTrack(_)
                    | Message::PlayFound { .. }
                    | Message::PlayTracks { .. }
                    | Message::PlayShuffled(_)
                    | Message::PlayQueued(_)
                    | Message::PlayStation(_)
                    | Message::PlaySavedStation(_)
                    | Message::PlayRadio(_)
                    | Message::Next
                    | Message::Previous
                    | Message::Play
                    | Message::TogglePlay
                    | Message::Pause
            )
        {
            self.play_after_load = None;
        }
        match message {
            // The media keys still arrive while the app is closed off.
            Message::Play | Message::TogglePlay | Message::Next | Message::Previous
                if self.library_link.blocked() => {}
            Message::Navigate(Screen::Settings) => return self.open_settings(None, None),
            Message::Navigate(Screen::Following) => {
                // A sidebar click opens the inbox. Back retains the last tab.
                self.following.tab = if self.following.unread > 0 {
                    following::Tab::New
                } else {
                    following::Tab::Releases
                };
                return self.navigate(Screen::Following);
            }
            Message::OpenSettings(page, target) => return self.open_settings(Some(page), target),
            Message::ResetSettings(page) => return self.reset_settings(page),
            Message::Navigate(screen) => return self.navigate(screen),
            Message::Discovery(action) => return self.discovery_update(*action),
            Message::Friends(action) => return self.update_friends(*action),
            Message::Spotify(action) => return self.update_spotify(*action),
            Message::Following(action) => return self.update_following(action),
            Message::PlaylistAssistant(action) => return self.update_assistant(*action),
            Message::PauseSharing(paused)
            | Message::LastFm(lastfm::Action::SharingPaused(paused)) => {
                self.services.config.lock().paused_sharing = paused;
                self.discord_status = discord::Status::Waiting;
                self.lastfm.set_sharing_paused(paused);
            }
            Message::SetDiscord(settings) => {
                let mut config = self.services.config.lock();
                if config.discord.enabled != settings.enabled
                    || config.discord.application_id != settings.application_id
                {
                    self.discord_status = discord::Status::Waiting;
                }
                config.discord = settings;
            }
            Message::DiscordStatus(id, status) => {
                let config = self.services.config.lock();
                if !config.paused_sharing
                    && config.discord.enabled
                    && discord::application_id(&config.discord) == id
                {
                    self.discord_status = status;
                }
            }
            Message::Back => return self.back(),
            Message::Forward => return self.forward(),
            Message::Editor(message) => return self.update_local_editor(message),
            Message::RemoveTrackFromLibrary(track) => {
                let account = self.library_items.generation();
                let id = track.id.0.clone();
                // Clicked twice: the first request is still on its way.
                if !self.removal_pending.insert(id.clone()) {
                    return Task::none();
                }
                self.status = Some(fill("Removing “{0}” from the library…", &[&track.title]));
                self.error = None;
                let catalog = self.services.catalog.clone_refs();
                let title = track.title.clone();
                return Task::perform(
                    async move {
                        catalog
                            .remove_track_from_library(&track)
                            .await
                            .map_err(|error| library_items::not_removed(&error))?;
                        Ok(fill("“{0}” removed from the library", &[&title]))
                    },
                    move |result| Message::TrackRemovalFinished {
                        account,
                        id,
                        result,
                    },
                );
            }
            Message::TrackRemovalFinished {
                account,
                id,
                result,
            } => {
                if account != self.library_items.generation() {
                    // The local catalogue is shared. A deleted local row still
                    // needs a refresh, without editing the new account.
                    if result.is_ok() && am_catalog::is_local(&id) {
                        return Task::done(Message::RefreshLibrary);
                    }
                    return Task::none();
                }
                self.removal_pending.remove(&id);
                match result {
                    Ok(status) => {
                        self.status = Some(status.clone());
                        self.notify(Icon::Check, status);
                        self.error = None;
                        self.song_left_library(&id);
                        return Task::batch([
                            Task::done(Message::RefreshLibrary),
                            Task::done(Message::SyncAccount),
                        ]);
                    }
                    Err(error) => {
                        self.status = None;
                        self.error = Some(error);
                        return self.look_up_library("songs", id);
                    }
                }
            }

            Message::UploadToCloudThenAdd {
                playlist,
                track,
                front,
                random,
            } => {
                self.uploads
                    .insert(track.id.0.clone(), UploadPhase::Running);
                self.status = Some(fill(
                    "Uploading “{0}” to your cloud library…",
                    &[&track.title],
                ));
                let catalog = self.services.catalog.clone_refs();
                let data_dir = self.services.paths.data_dir.clone();
                let local_id = track.id.0.clone();
                return Task::perform(
                    async move {
                        // The twin has the library ID (`i.…`) once Apple has taken the
                        // song.
                        match catalog.upload_track_to_cloud(&track, &data_dir).await {
                            Ok(cloud) => (Box::new(cloud), playlist, Ok(())),
                            Err(error) => (track, playlist, Err(error.to_string())),
                        }
                    },
                    move |(track, playlist, result)| Message::TrackUploadFinished {
                        id: local_id,
                        playlist,
                        track,
                        front,
                        random,
                        result,
                    },
                );
            }
            Message::TrackUploadFinished {
                id,
                playlist,
                track,
                front,
                random,
                result,
            } => {
                match result {
                    Ok(()) => {
                        // A twin with a library ID (`i.…`) means that Apple already has
                        // the song: it behaves like a normal one.
                        let cloud_twin = track.id.0 != id;
                        if cloud_twin {
                            // Known at once, without reading the account again.
                            let account = &mut self.library.account_tracks;
                            if !account.iter().any(|known| known.id == track.id) {
                                account.push((*track).clone());
                                self.rebuild_library_tracks();
                            }
                        }
                        self.uploads
                            .insert(id.clone(), UploadPhase::Done(std::time::Instant::now()));
                        self.status = Some(if cloud_twin {
                            match &playlist {
                                Some(name) => fill(
                                    "“{0}” is in your cloud library and in “{1}”",
                                    &[&track.title, &name],
                                ),
                                None => fill(
                                    "“{0}” is in your cloud library: it works like any other song",
                                    &[&track.title],
                                ),
                            }
                        } else {
                            fill(
                                "“{0}” sent: it will appear in your songs when Apple has \
                                 finished processing it",
                                &[&track.title],
                            )
                        });
                        if let Some(status) = self.status.clone() {
                            self.notify(Icon::Check, status);
                        }
                        if let Some(playlist) = playlist {
                            if cloud_twin {
                                if random {
                                    return self.update_track_menu(
                                        track_menu::TrackMenuMessage::AddRandomToAccount {
                                            playlist,
                                            track,
                                        },
                                    );
                                }
                                return self.update_playlist_edit(
                                    playlist_edit::PlaylistEdit::AddToAccount {
                                        playlist,
                                        track,
                                        front,
                                    },
                                );
                            }
                        }
                    }
                    Err(error) => {
                        self.uploads.remove(&id);
                        self.error = Some(error);
                    }
                }
            }
            Message::SmartPlaylist(change) => return self.update_smart_playlist(change),
            Message::PlaylistEdit(message) => return self.update_playlist_edit(message),
            Message::PlaylistFolder(message) => return self.update_playlist_folders(message),
            Message::ArtistPictures(message) => return self.update_artist_pictures(message),
            Message::ArtistCredits(message) => return self.update_artist_credits(message),
            Message::TrackMenu(message) => return self.update_track_menu(message),
            Message::Collection(message) => return self.update_collection_menu(message),
            Message::PlayPlaylist { id, shuffle } => {
                return self.request_playlist_play(id, shuffle)
            }
            message @ (Message::LoadCollections
            | Message::CollectionsLoaded(_)
            | Message::PlayRecorded(_)
            | Message::RecentLoaded { .. }
            | Message::PlayActivitySent(_)
            | Message::LocalPlaylistChanged { .. }
            | Message::SyncLocalPlaylist { .. }
            | Message::LocalPlaylistSynced { .. }
            | Message::ToggleFavourite(_)
            | Message::FavouriteFailed(..)
            | Message::OpenArtist(_)
            | Message::NewPlaylist(_)
            | Message::CreatePlaylist
            | Message::PlaylistCreated(_)
            | Message::AddToPlaylistRandom { .. }
            | Message::AddToPlaylist { .. }) => return self.update_collections(message),
            Message::PlaylistCover(message) => return self.update_playlist_cover(message),
            Message::DismissStatus => {
                self.status = None;
                self.error = None;
            }
            Message::LoadHome => return self.load_home(),
            Message::HomeLoaded(account, result) => {
                if account != self.library_cache.login {
                    return Task::none();
                }
                self.home_loaded(result);
                let artworks: Vec<Artwork> = self
                    .home
                    .sections
                    .iter()
                    .take(2)
                    .flat_map(|section| section.items.iter().take(5))
                    .filter_map(|item| item.artwork.clone())
                    .collect();
                let artworks = self.prefetch_artworks(artworks);
                // Something else was played while this answer was on its way.
                return Task::batch([artworks, self.refresh_open_home()]);
            }
            Message::BrowseLoaded(result) => self.browse_loaded(result),
            Message::RadioLoaded(result) => self.radio_loaded(result),
            Message::PlayRadio(item) => return self.play_radio(*item),
            Message::OpenLink(url) => return self.open_link(&url),
            Message::OutsideLink(url) => {
                let _ = self.update_video(video::VideoMsg::Close);
                return self.open_outside_link(&url);
            }
            Message::LinkedSong(result) => return self.linked_song(result),
            Message::LinkedArtist { id, result } => match result {
                Ok(name) => return self.open_artist_page(id, name),
                Err(error) => self.error = Some(error),
            },
            Message::Video(message) => return self.update_video(message),
            Message::Sound(message) => return self.update_sound(message),
            Message::HomePage { index, first } => {
                self.home.pages.insert(index, first);
            }
            Message::PlayStation(id) => return self.play_station(id),
            Message::CreateStation(track) => return self.create_station(*track),
            Message::StationCreated { track, result } => {
                return self.station_created(*track, result);
            }
            Message::PlaySavedStation(id) => return self.play_saved_station(id),
            Message::DeleteStation(id) => return self.delete_station(id),
            Message::StationDeleted { id, result } => self.station_deleted(id, result),
            Message::LoadNativeStations => return self.load_native_stations(),
            Message::NativeStationsLoaded(result) => self.native_stations_loaded(result),
            Message::StationLoaded {
                id,
                generation,
                result,
            } => return self.station_loaded(id, generation, result),
            message @ (Message::LoadDownloads
            | Message::DownloadsLoaded { .. }
            | Message::DownloadMetadataLoaded(_)
            | Message::DownloadMetadataUpdated(_)
            | Message::DownloadRecordUpdated(_)
            | Message::DownloadTrack(_)
            | Message::DownloadTrackProgress { .. }
            | Message::DownloadFinished { .. }
            | Message::DownloadPlaylist(_)
            | Message::PlaylistDownloadProgress { .. }
            | Message::PlaylistDownloadFinished { .. }
            | Message::RemoveDownload(_)
            | Message::DownloadGroupsLoaded(_)
            | Message::DownloadGroupFound(_)
            | Message::DownloadGroupDetails(_)
            | Message::OldDownloadsMatched(_)
            | Message::RemoveDownloadGroup(_)
            | Message::DownloadGroupRemoved(_)
            | Message::RemoveDownloadFinished { .. }) => return self.update_downloads(message),
            Message::SyncAccount => {
                // The lists wait neither for a sync already running nor for one
                // limited to the playlists that changed.
                self.library_lists.library_changed();
                let lists = self.read_changed_lists();
                if !self.account_sync_running {
                    self.pending_full_sync = true;
                }
                let rest = self.start_account_sync().unwrap_or_else(Task::none);
                return Task::batch([lists, rest]);
            }
            Message::SyncNow => return self.sync_now(),
            Message::SetSyncMinutes(minutes) => {
                self.services.config.lock().library.sync_minutes = minutes;
            }
            Message::OpenLibraryPage => return self.open_library_page(),
            Message::LibraryListRead(read) => return self.library_list_read(*read),
            Message::ApproveLibrary(generation) => {
                if generation != self.daap_watch_generation
                    || self.library_link != LibraryLink::AuthorizationRequired
                {
                    return Task::none();
                }
                let (Some(watcher), Some(request)) = (
                    self.daap_watcher.as_mut(),
                    self.library_authorization.take(),
                ) else {
                    return Task::none();
                };
                watcher.approve(*request);
                self.daap_watch_generation += 1;
                self.library_link = LibraryLink::Checking;
                self.daap_watch_retry_at = None;
                return self.start_daap_watch().unwrap_or_else(Task::none);
            }
            Message::RetryLibraryLink => {
                if self.library_authorization.is_some() {
                    return Task::none();
                }
                self.library_link = self.unchecked_link();
                self.daap_watch_retry_at = None;
                return self.start_daap_watch().unwrap_or_else(Task::none);
            }
            Message::SignInAgain => {
                self.library_authorization = None;
                self.library_link = LibraryLink::SignInNeeded;
                self.silence_if_closed();
            }
            Message::DaapWatchStep {
                generation,
                handoff,
            } => {
                if generation != self.daap_watch_generation {
                    return Task::none();
                }
                self.daap_watch_running = false;
                let Some((watcher, outcome)) = handoff.0.lock().take() else {
                    return Task::none();
                };
                self.daap_watcher = Some(watcher);
                // The user may be signing in again right now: only a new
                // account ends that.
                let mut late = Task::none();
                if outcome.is_ok() && self.library_link != LibraryLink::SignInNeeded {
                    // What only the library knows could not be read before.
                    if matches!(self.library_link, LibraryLink::Delayed(_)) {
                        self.last_account_sync = None;
                        self.last_pins_sync = None;
                        late = Task::done(Message::LoadNativeStations);
                    }
                    self.library_link = LibraryLink::Ready;
                }
                match outcome {
                    Ok(am_cloudsync::daap::WatchOutcome::Baseline(_)) => {
                        self.sound.stale = true;
                        self.daap_watch_healthy = true;
                    }
                    Ok(am_cloudsync::daap::WatchOutcome::Changed {
                        revision,
                        playlists,
                    }) => {
                        tracing::info!(revision, ?playlists, "library changed by another client");
                        self.daap_watch_healthy = true;
                        // Only the playlists listed by the DAAP delta are
                        // refreshed; without a usable delta (or with an empty
                        // one: songs or ratings changed) everything is.
                        match playlists.filter(|list| !list.is_empty()) {
                            Some(list) if !self.pending_full_sync => {
                                self.library_lists.playlists_changed();
                                let pending =
                                    self.pending_changed_playlists.get_or_insert_with(Vec::new);
                                for id in list {
                                    if !pending.contains(&id) {
                                        pending.push(id);
                                    }
                                }
                            }
                            _ => {
                                self.library_lists.library_changed();
                                self.sound.stale = true;
                                self.pending_full_sync = true;
                                self.pending_changed_playlists = None;
                            }
                        }
                        // Same as a forced sync: the next tick downloads the
                        // account data (pins included) at once.
                        self.last_account_sync = None;
                    }
                    Ok(am_cloudsync::daap::WatchOutcome::Quiet) => {
                        self.daap_watch_healthy = true;
                    }
                    Err(WatchFailure {
                        authorization: Some(request),
                        ..
                    }) => {
                        self.daap_watch_healthy = false;
                        self.library_authorization = Some(request);
                        self.library_link = LibraryLink::AuthorizationRequired;
                        self.video.open = None;
                        self.silence_if_closed();
                    }
                    Err(WatchFailure {
                        authorization: None,
                        reason,
                        needs_sign_in,
                        busy,
                    }) => {
                        tracing::warn!(%reason, needs_sign_in, "DAAP does not answer");
                        self.daap_watch_healthy = false;
                        self.library_link = self.library_link.failed(needs_sign_in, busy);
                        let delay = if let LibraryLink::Delayed(tries) = self.library_link {
                            Duration::from_secs(u64::from(tries) * 2 + 1).min(LINK_RETRY_DELAY)
                        } else if self.library_link.blocked() {
                            self.video.open = None;
                            self.silence_if_closed();
                            LINK_RETRY_DELAY
                        } else {
                            WATCH_RETRY_DELAY
                        };
                        self.daap_watch_retry_at = Some(std::time::Instant::now() + delay);
                    }
                }
                let next = self.start_daap_watch().unwrap_or_else(Task::none);
                return Task::batch([next, late]);
            }
            Message::AccountSyncLoaded { generation, result } => {
                self.account_sync_changed = false;
                if generation != self.account_sync_generation {
                    return Task::none();
                }
                self.account_sync_running = false;
                // What was asked for in the meantime is read at the next tick.
                let waiting = self.pending_full_sync || self.pending_changed_playlists.is_some();
                self.last_account_sync = (!waiting).then(std::time::Instant::now);
                return match result {
                    Ok(snapshot) => {
                        self.sync_refusals = Default::default();
                        self.apply_account_sync(snapshot)
                    }
                    Err(error) => {
                        tracing::warn!(%error, "account sync failed");
                        self.account_sync_failed(&error, std::time::Instant::now());
                        Task::none()
                    }
                };
            }
            Message::LibraryCache(update) => return self.update_library_cache(*update),
            Message::SetLibraryCache(enabled) => {
                self.services.config.lock().library.disable_snapshots = !enabled;
                let reload = self.reset_library_cache(enabled, !enabled);
                return if enabled {
                    Task::batch([
                        reload,
                        Task::done(Message::LoadPlaylists),
                        Task::done(Message::SyncAccount),
                    ])
                } else {
                    reload
                };
            }
            Message::LoadPlaylists => return self.load_playlists(),
            // A sync, or a later request, has shown a newer list.
            Message::PlaylistsLoaded(request, _)
                if request != self.library_cache.sidebar_request =>
            {
                return Task::none()
            }
            Message::PlaylistsLoaded(_, result) => return self.playlists_loaded(result),
            Message::PlaylistExtrasLoaded(extras) => self.playlist_extras_loaded(extras),
            Message::SearchChanged(value) => {
                self.search = value;
                return self.suggest();
            }
            Message::Search(message) => return self.update_search(message),
            Message::SearchSubmitted => {
                let term = self.search.trim().to_string();
                if term.is_empty() {
                    return Task::none();
                }
                let recents = self.submit_search(&term);
                let catalog = self.services.catalog.clone_refs();
                let asked = term.clone();
                let read_local = self.library.tracks.is_empty();
                let search = Task::perform(
                    async move {
                        if read_local {
                            catalog.search(&asked, 50).await
                        } else {
                            catalog.search_catalogue(&asked, 50).await
                        }
                        .map_err(|e| e.to_string())
                    },
                    move |result| Message::SearchDone(term.clone(), result),
                );
                return Task::batch([recents, search]);
            }
            // The answer to an older search, or to one that was cleared.
            Message::SearchDone(term, _) if !self.search_answered(&term) => {}
            Message::SearchDone(_, result) => match result {
                Ok(results) => {
                    let ids: Vec<String> = results
                        .tracks
                        .iter()
                        .filter(|t| !am_catalog::is_local(t.id.as_str()))
                        .take(40)
                        .map(|t| t.id.0.clone())
                        .collect();
                    let mut artworks: Vec<Artwork> = results
                        .tracks
                        .iter()
                        .take(30)
                        .filter_map(|track| track.artwork.clone())
                        .collect();
                    artworks.extend(
                        results
                            .albums
                            .iter()
                            .take(15)
                            .filter_map(|album| album.artwork.clone()),
                    );
                    artworks.extend(
                        results
                            .playlists
                            .iter()
                            .take(10)
                            .filter_map(|playlist| playlist.artwork.clone()),
                    );
                    self.results = Some(results);
                    // At startup the catalogue may have read the local files
                    // before the first library snapshot reaches this window.
                    if !self.library.tracks.is_empty() {
                        self.refresh_search_library();
                    }
                    return Task::batch([
                        self.probe_qualities(ids),
                        self.prefetch_artworks(artworks),
                    ]);
                }
                Err(e) => {
                    // A catalogue outage need not hide the songs already here.
                    let local =
                        playlist_view::matching(&self.library.tracks, &self.search_state.submitted);
                    if local.is_empty() {
                        self.search_state.submitted.clear();
                    } else {
                        self.results = Some(SearchResults {
                            local,
                            ..Default::default()
                        });
                    }
                    self.error = Some(e);
                }
            },
            Message::QualitiesLoaded(rows) => {
                for (id, tier) in rows {
                    if tier != QualityTier::Unknown {
                        self.quality_hint.insert(id, tier);
                    }
                }
            }
            Message::ProbeLocalQuality(id) => {
                if self.local_quality.contains_key(&id)
                    || !self.local_quality_pending.insert(id.clone())
                {
                    return Task::none();
                }
                let Some(row) = am_catalog::local_row(&id) else {
                    self.local_quality_pending.remove(&id);
                    return Task::none();
                };
                let catalog = self.services.catalog.clone_refs();
                return Task::perform(
                    async move {
                        let path = catalog.local_path(row).await.map_err(|e| e.to_string())?;
                        let probed = tokio::task::spawn_blocking(move || {
                            let source = am_audio::source::FileTrackSource::open(&path)
                                .map_err(|e| e.to_string())?;
                            let quality = am_audio::TrackSource::quality(&source);
                            Ok(QualityTier::from_source(Some(&quality)))
                        })
                        .await;
                        match probed {
                            Ok(result) => result,
                            Err(error) => Err(error.to_string()),
                        }
                    },
                    move |result| Message::LocalQualityLoaded { id, result },
                );
            }
            Message::LocalQualityLoaded { id, result } => {
                self.local_quality_pending.remove(&id);
                match result {
                    Ok(tier) => {
                        self.local_quality.insert(id, tier);
                    }
                    Err(error) => {
                        tracing::warn!(track = %id, error = %error, "local quality probe failed");
                        // Cache the failure too: do not probe the same broken file
                        // again on every frame. A library refresh can retry it later.
                        self.local_quality.insert(id, QualityTier::Unknown);
                    }
                }
            }
            Message::RefreshLibrary => {
                // A scan or a custom edit may have replaced the file: measure
                // its quality again instead of keeping a stale badge.
                self.local_quality.clear();
                let catalog = self.services.catalog.clone_refs();
                let db = self.services.catalog.db().clone();
                return Task::perform(load_library(catalog, db), |r| {
                    Message::LibraryLoaded(Box::new(r))
                });
            }
            Message::LibraryLoaded(snapshot) => {
                let mut snapshot = *snapshot;
                if snapshot.local_tracks.is_empty() && !snapshot.tracks.is_empty() {
                    snapshot.local_tracks = snapshot.tracks.clone();
                }
                self.freshen(&mut snapshot.local_tracks);
                snapshot.account_tracks = std::mem::take(&mut self.library.account_tracks);
                snapshot.account_albums = self.library.account_albums.take();
                self.library = snapshot;
                self.rebuild_library_tracks();
                self.rebuild_library_albums();
                self.rebuild_favourites();
                // Local rows are numbered as they are imported: the highest is
                // newest. Sorted here rather than at every frame.
                self.recently_added = self.library.local_tracks.clone();
                self.recently_added.sort_by_key(|track| {
                    std::cmp::Reverse(am_catalog::local_row(track.id.as_str()))
                });
                // A restored local artist page may have opened before this
                // snapshot arrived. Do not replace a catalog artist page that
                // is loaded or still loading.
                if let Screen::Artist(name) = self.screen.clone() {
                    if self.detail_tracks.is_empty()
                        && !self.artists.pages.contains_key(&name)
                        && self.artists.loading.as_ref() != Some(&name)
                    {
                        return self.open_artist_route(name);
                    }
                }
            }
            Message::LoadFonts => {
                let client = self.services.artwork_http.clone();
                let folder = apple_fonts::folder(&self.services.paths.data_dir);
                return Task::perform(apple_fonts::download(client, folder), Message::FontsLoaded);
            }
            Message::FontsLoaded(Ok(())) => {
                tracing::info!("San Francisco taken from Apple");
                self.fonts_arrived = true;
            }
            // The font of the system stays, and the next start tries again.
            Message::FontsLoaded(Err(error)) => {
                tracing::warn!(%error, "San Francisco can't be taken from Apple");
            }
            Message::FindEmoji => {
                let folder = apple_fonts::folder(&self.services.paths.data_dir);
                let search = tokio::task::spawn_blocking(move || fonts::find_apple_emoji(&folder));
                return Task::perform(async { search.await.ok().flatten() }, Message::EmojiFound);
            }
            Message::EmojiFound(found) => self.fonts_arrived |= found.is_some(),
            Message::SetFont(font) => self.services.config.lock().ui.font = font,
            Message::SetEmoji(emoji) => self.services.config.lock().ui.emoji = emoji,
            Message::PickFont { emoji } => {
                let folder = apple_fonts::folder(&self.services.paths.data_dir);
                let pick = async move {
                    let file = local_editor::open(tr("Choose a font"), &fonts::KINDS).await?;
                    let kept = tokio::task::spawn_blocking(move || fonts::keep(&folder, &file));
                    Some(kept.await.unwrap_or_else(|error| Err(error.to_string())))
                };
                return Task::perform(pick, move |file| Message::FontPicked { emoji, file });
            }
            Message::FontPicked { emoji, file } => match file {
                Some(Ok(file)) => self.font_picked = Some((emoji, file)),
                Some(Err(error)) => self.error = Some(error),
                None => {}
            },
            Message::LoadAvatar => {
                let account = self.connected_client();
                if self.profile.is_some() || account == 0 {
                    return Task::none();
                }
                let catalog = self.services.catalog.clone_refs();
                return Task::perform(
                    async move { catalog.apple_profile().await.map_err(|e| e.to_string()) },
                    move |result| Message::AvatarLoaded(account, result),
                );
            }
            // An answer for an account left in the meantime is dropped.
            Message::AvatarLoaded(account, _) if account != self.connected_client() => {}
            Message::AvatarLoaded(_, result) => match result {
                Ok(profile) => {
                    tracing::info!(picture = profile.picture.is_some(), "account profile");
                    let load = self.load_artwork(profile.picture.as_ref());
                    self.profile = Some(profile);
                    return load;
                }
                // Asked for again with the next visit to Home.
                Err(error) => tracing::warn!(%error, "account picture not available"),
            },
            Message::LoadTrackLinks(id) => {
                if am_catalog::is_local(&id) {
                    return Task::none();
                }
                let catalog = self.services.catalog.clone_refs();
                let track = id.clone();
                return Task::perform(
                    async move { catalog.song_links(&track).await.map_err(|e| e.to_string()) },
                    move |result| Message::TrackLinksLoaded {
                        id: id.clone(),
                        result,
                    },
                );
            }
            Message::TrackLinksLoaded { id, result } => match result {
                Ok(links) => {
                    if self.track_links.len() >= LINKS_KEPT {
                        self.track_links.clear();
                    }
                    self.track_links.insert(id, links);
                }
                // The names stay usable through their local fallbacks.
                Err(error) => tracing::warn!(%error, "links of the song unavailable"),
            },
            Message::OpenTrackArtist { id, name } => {
                if am_catalog::is_local(&id) {
                    return Task::done(Message::OpenArtist(name));
                }
                let catalog = self.services.catalog.clone_refs();
                return Task::perform(
                    async move { catalog.song_links(&id).await.ok() },
                    move |links| match links.and_then(|l| l.artists.into_iter().next()) {
                        Some((id, name)) => Message::OpenArtistPage { id, name },
                        None => Message::OpenArtist(name.clone()),
                    },
                );
            }
            Message::OpenTrackAlbum(id) => {
                let catalog = self.services.catalog.clone_refs();
                return Task::perform(
                    async move { catalog.song_links(&id).await.map_err(|e| e.to_string()) },
                    |result| match result.map(|links| links.album) {
                        Ok(Some(album)) => Message::OpenAlbum(album),
                        Ok(None) => Message::AlbumNotFound(None),
                        Err(error) => Message::AlbumNotFound(Some(error)),
                    },
                );
            }
            Message::AlbumNotFound(error) => {
                if let Some(error) = error {
                    tracing::warn!(%error, "album of the song not found");
                }
                self.error = Some(tr("The album of this song is not available.").into());
            }
            Message::OpenArtistPage { id, name } => return self.open_artist_page(id, name),
            Message::ArtistLoaded { name, result } => {
                self.artist_loaded(name.clone(), result);
                return self.look_up_release(&name);
            }
            Message::ArtistRow { artist, row, first } => {
                return self.turn_artist_row(artist, row, first);
            }
            Message::ArtistCardsLoaded {
                artist,
                row,
                from,
                result,
            } => self.artist_cards_loaded(&artist, row, &from, result),
            Message::ArtistInfo(name) => {
                let open = self.artists.info.as_ref() != Some(&name);
                self.artists.info = open.then_some(name);
            }
            Message::ToggleFavouriteArtist(name) => return self.toggle_favourite_artist(name),
            Message::ArtistFavourited {
                name,
                favourite,
                result,
            } => self.artist_favourited(name, favourite, result),
            Message::OpenAlbum(id) => {
                self.detail_loading = true;
                Arc::make_mut(&mut self.detail_tracks).clear();
                self.replace_detail(None);
                self.detail_title.clear();
                self.detail_album = None;
                self.detail_artwork = None;
                self.error = None;
                let catalog = self.services.catalog.clone_refs();
                let generation = self.detail_generation;
                let result_id = id.clone();
                return Task::batch([
                    self.navigate(Screen::Album(id.clone())),
                    self.load_album_videos(&id),
                    self.look_up_library("albums", id.clone()),
                    Task::perform(
                        async move {
                            if am_catalog::is_local(&id) {
                                let title = id.strip_prefix("local:").unwrap_or(&id).to_string();
                                let tracks = catalog.local_album_tracks(&title).await?;
                                let album = Album {
                                    id: Id::new(id.clone()),
                                    title: title.clone(),
                                    artist: tracks
                                        .first()
                                        .map(|t| t.artist.clone())
                                        .unwrap_or_default(),
                                    artwork: None,
                                    track_count: Some(tracks.len() as u32),
                                    release_date: None,
                                    best_quality: None,
                                    about: Default::default(),
                                };
                                Ok((album, tracks))
                            } else {
                                catalog.apple_album(&id).await
                            }
                        },
                        move |result| Message::AlbumLoaded {
                            id: result_id,
                            generation,
                            result: result.map_err(Arc::new),
                        },
                    ),
                ]);
            }
            Message::AlbumLoaded {
                id,
                generation,
                result,
            } => {
                if generation != self.detail_generation
                    || !matches!(&self.screen, Screen::Album(current) if current == &id)
                {
                    return Task::none();
                }
                // A fresh response, including an empty one, is authoritative.
                // Only consult saved rows when the service is unreachable.
                let result = result.or_else(|error| match error.as_ref() {
                    am_catalog::CatalogError::NotConnected
                    | am_catalog::CatalogError::Apple(am_applemusic::AppleError::Http(_)) => {
                        self.library.saved_album(&id).ok_or(error)
                    }
                    _ => Err(error),
                });
                match result {
                    Ok((album, mut tracks)) => {
                        self.freshen(&mut tracks);
                        self.detail_loading = false;
                        self.detail_title = album.title.clone();
                        self.detail_tracks = Arc::new(tracks);
                        self.detail_artwork = album.artwork.clone();
                        let task = self.load_artwork(album.artwork.as_ref());
                        self.detail_album = Some(album);
                        return task;
                    }
                    Err(e) => {
                        self.detail_loading = false;
                        self.error = Some(e.to_string());
                    }
                }
            }
            Message::OpenPlaylist(id) => return self.open_playlist(id, false),
            Message::OpenHomePlaylist(id) => return self.open_playlist(id, true),
            Message::PlaylistLoaded { id, result } => {
                // Kept while the user is elsewhere, or coming back would show
                // a partial list.
                if self.detail_owner.as_deref() != Some(id.as_str())
                    || !matches!(&self.screen, Screen::Playlist(current) if current == &id)
                {
                    return Task::none();
                }
                match result {
                    Ok((playlist, mut tracks, next)) => {
                        self.freshen(&mut tracks);
                        tracing::info!(
                            playlist_id = %id,
                            count = tracks.len(),
                            has_more = next.is_some(),
                            "first playlist page loaded"
                        );
                        self.replace_detail(Some(id.clone()));
                        let generation = self.detail_generation;
                        self.detail_title = playlist.name.clone();
                        self.detail_tracks = Arc::new(tracks);
                        self.detail_total = playlist.track_count;
                        self.detail_next = next.clone();
                        self.detail_artwork = playlist.artwork.clone();
                        self.detail_playlist = Some(playlist.clone());
                        let generated_station = is_generated_station_title(&playlist.name);
                        // An open-ended generated station must be paginated by
                        // playback, not downloaded in full while its page is open.
                        self.detail_loading = next.is_some() && !generated_station;
                        let artwork = self.load_artwork(playlist.artwork.as_ref());
                        if next.is_none() {
                            self.remember_open_playlist();
                        }
                        let start = self.play_requested_playlist();
                        if let Some(next) = next.filter(|_| !generated_station) {
                            return Task::batch([
                                artwork,
                                start,
                                Task::done(Message::LoadPlaylistPage {
                                    generation,
                                    id,
                                    next,
                                }),
                            ]);
                        }
                        return Task::batch([artwork, start]);
                    }
                    Err(error) => {
                        self.detail_loading = false;
                        self.play_after_load = None;
                        tracing::error!(playlist_id = %id, %error, "loading the playlist failed");
                        self.error = Some(error);
                    }
                }
            }
            Message::LoadPlaylistPage {
                generation,
                id,
                next,
            } => {
                if generation != self.detail_generation
                    || self.detail_owner.as_deref() != Some(id.as_str())
                    || !matches!(&self.screen, Screen::Playlist(current) if current == &id)
                {
                    return Task::none();
                }
                // A background refresh has its own cursor set and keeps the
                // old rows visible. Foreground requests need the same guard
                // across blocks, including opaque next links.
                if self.playlist_refresh.is_none() {
                    if !self.detail_loading || self.detail_next.as_ref() != Some(&next) {
                        return Task::none();
                    }
                    if !self.detail_pages.insert(next.clone()) {
                        return self.update(Message::PlaylistPageLoaded {
                            generation,
                            id,
                            result: Err(am_applemusic::AppleError::IncompleteList.to_string()),
                        });
                    }
                }
                let personal = id.starts_with("p.");
                let catalog = self.services.catalog.clone_refs();
                let total = self
                    .playlist_refresh
                    .as_ref()
                    .map_or(self.detail_total, |refresh| refresh.playlist.track_count);
                return Task::perform(
                    async move {
                        catalog
                            .apple_playlist_track_block(&next, total, personal)
                            .await
                            .map_err(|e| e.to_string())
                    },
                    move |result| Message::PlaylistPageLoaded {
                        generation,
                        id,
                        result,
                    },
                );
            }
            Message::PlaylistPageLoaded {
                generation,
                id,
                result,
            } => {
                if generation != self.detail_generation
                    || self.detail_owner.as_deref() != Some(id.as_str())
                    || !matches!(&self.screen, Screen::Playlist(current) if current == &id)
                {
                    return Task::none();
                }
                if let Some(refresh) = self.playlist_refresh.take() {
                    return self.continue_refresh(refresh, id, result);
                }
                if !self.detail_loading {
                    return Task::none();
                }
                if !matches!(&result, Ok((_, Some(_)))) {
                    self.detail_pages.clear();
                }
                match result {
                    Ok((mut tracks, next)) => {
                        self.freshen(&mut tracks);
                        tracing::info!(
                            playlist_id = %id,
                            count = tracks.len(),
                            has_more = next.is_some(),
                            "playlist page added"
                        );
                        self.detail_next = next.clone();
                        Arc::make_mut(&mut self.detail_tracks).extend(tracks);
                        self.detail_loading = next.is_some();
                        if let Some(next) = next {
                            return Task::done(Message::LoadPlaylistPage {
                                generation,
                                id,
                                next,
                            });
                        }
                        self.remember_open_playlist();
                        return self.play_requested_playlist();
                    }
                    Err(error) => {
                        self.detail_loading = false;
                        self.play_after_load = None;
                        tracing::error!(playlist_id = %id, %error, "playlist page failed");
                        self.error = Some(error);
                    }
                }
            }
            Message::PlayTrack(track) => {
                if track.info.unavailable {
                    return Task::none();
                }
                self.skipped = 0;
                let station_track = self.station_queue_track(track.as_ref()).filter(|_| {
                    matches!(&self.screen, Screen::Queue)
                        || self.now.as_ref().is_some_and(|now| now.id == track.id)
                });
                if let Some(index) = station_track {
                    self.queue_index = index;
                    return self.play(*track);
                }
                self.station = None;
                return self.play(*track);
            }
            Message::PlayFound { tracks, start } => return self.play_found(tracks, start),
            Message::PlayTracks { tracks, start } => {
                if tracks.is_empty() {
                    return self.play_tracks(tracks, start);
                }
                let replay_station = self.station_queue_replay(&tracks);
                // Selecting an occurrence in the current automatic queue
                // must not give the entire queue new occurrence IDs.
                if replay_station.is_some() && self.queue_entries.has_suggestions() {
                    let index = start.min(tracks.len() - 1);
                    if tracks[index].info.unavailable {
                        return Task::none();
                    }
                    return self.update(Message::PlayQueued(index));
                }
                let continuation = if replay_station.is_none() {
                    self.playlist_continuation()
                } else {
                    None
                };
                let replay = tracks.len() == self.queue.len()
                    && tracks.iter().zip(&self.queue).all(|(a, b)| a.id == b.id);
                let source = if replay {
                    self.queue_source.clone()
                } else {
                    self.page_title()
                };
                let task = if replay_station.is_some() {
                    self.play_station_tracks(tracks, start)
                } else {
                    self.play_tracks(tracks, start)
                };
                self.queue_source = source;
                if let Some(mut station) = replay_station {
                    // A pending refill must not override this explicit choice.
                    station.play_when_loaded = false;
                    self.station = Some(station);
                    return task;
                }
                return self.finish_playlist_playback(task, continuation);
            }
            Message::PlayShuffled(tracks) => {
                if tracks.is_empty() {
                    return self.play_shuffled(tracks);
                }
                let continuation = self.playlist_continuation();
                let source = self.page_title();
                let task = self.play_shuffled(tracks);
                self.queue_source = source;
                return self.finish_playlist_playback(task, continuation);
            }
            Message::QueueAdd(tracks) => {
                let count = tracks.len();
                self.enqueue(tracks);
                let status = if count == 1 {
                    tr("Song added to the end of the queue").into()
                } else {
                    fill("{0} songs added to the end of the queue", &[&count])
                };
                self.status = Some(status.clone());
                self.notify(Icon::Check, status);
            }
            Message::QueueAddFirst(track) => {
                self.enqueue_first(track.clone());
                let status = fill("“{0}” will play next", &[&track.title]);
                self.status = Some(status.clone());
                self.notify(Icon::Check, status);
            }
            Message::QueueAddRandom(track) => {
                self.enqueue_random(track.clone());
                let status = fill(
                    "“{0}” added to a random place in the queue",
                    &[&track.title],
                );
                self.status = Some(status.clone());
                self.notify(Icon::Check, status);
            }
            Message::QueueRemove(id) => {
                self.remove_upcoming(&id);
            }
            Message::QueueEdit(command) => self.repeat_queue_edit(command),
            Message::RemoveQueueRow(row) => {
                if let Some(index) = row.resolve(&self.queue_entries, self.queue_index) {
                    self.remove_upcoming_at(index);
                }
            }
            Message::PlayQueueRow(row) => {
                if let Some(index) = row.resolve(&self.queue_entries, self.queue_index) {
                    // Immersive shows the whole queue when a standalone
                    // song is playing. Don't restart a row that just began.
                    if index == self.queue_index
                        && self
                            .now
                            .as_ref()
                            .zip(self.queue.get(index))
                            .is_some_and(|(now, queued)| now.id == queued.id)
                    {
                        return Task::none();
                    }
                    return self.update(Message::PlayQueued(index));
                }
            }
            Message::MoveQueueRow { from, to } => {
                let place = |row: queue::Row| row.upcoming(&self.queue_entries, self.queue_index);
                if let (Some(from), Some(to)) = (place(from), place(to)) {
                    self.move_upcoming(from, to);
                }
            }
            Message::QueueToPlaylist => return self.queue_to_playlist(),
            Message::QueueClear => {
                if self.clear_upcoming() {
                    let status = tr("Queue cleared").to_string();
                    self.status = Some(status.clone());
                    self.notify(Icon::Check, status);
                }
            }
            Message::TrackReady { track, source } => {
                // A slow stream answer for a track the user already left must
                // not replace the current track.
                if self.now.as_ref().is_some_and(|now| now.id != track.id) {
                    return Task::none();
                }
                let restoring = self
                    .pending_restore
                    .clone()
                    .filter(|pending| pending.track_id == track.id.0);
                if let Some(decoded) = source.take() {
                    self.loading.answered();
                    let decoded = self.ruled(&track.id.0, decoded);
                    let label = decoded.describe();
                    let retry = self.opening_source(&label);
                    self.services
                        .engine
                        .set_effect(self.effect_for(Some(&track)));
                    if let Some(pending) = restoring.clone() {
                        self.services.engine.resume(
                            decoded,
                            Duration::from_millis(pending.position_ms),
                            pending.transport.into(),
                        );
                    } else {
                        self.services.engine.load(decoded, true);
                    }
                    // The player says what plays: older notices end here.
                    self.status = None;
                    self.position_ms = restoring.as_ref().map_or(0, |pending| pending.position_ms);
                    let played = if restoring.is_some() || retry {
                        Task::none()
                    } else {
                        Task::batch([self.record_play(&track, label), self.expect_similar(&track)])
                    };
                    self.now = Some(*track);
                    if let Some(pending) = restoring {
                        self.transport = pending.transport.into();
                    }
                    return played;
                }
            }
            Message::LocalPathReady { track, path } => {
                if self.now.as_ref().is_some_and(|now| now.id != track.id) {
                    return Task::none();
                }
                let restoring = self
                    .pending_restore
                    .clone()
                    .filter(|pending| pending.track_id == track.id.0);
                self.loading.leave();
                let rules = self.engine_rules(&track.id.0);
                let label = path.display().to_string();
                let retry = self.opening_source(&label);
                self.services
                    .engine
                    .set_effect(self.effect_for(Some(&track)));
                if let Some(pending) = restoring.clone() {
                    self.services.engine.resume_file(
                        path,
                        Duration::from_millis(pending.position_ms),
                        pending.transport.into(),
                        rules,
                    );
                } else {
                    self.services.engine.load_file_with(path, true, rules);
                }
                // The player says what plays: older notices end here.
                self.status = None;
                self.position_ms = restoring.as_ref().map_or(0, |pending| pending.position_ms);
                let played = if restoring.is_some() || retry {
                    Task::none()
                } else {
                    Task::batch([self.record_play(&track, label), self.expect_similar(&track)])
                };
                self.now = Some(*track);
                if let Some(pending) = restoring {
                    self.transport = pending.transport.into();
                }
                return played;
            }
            // A response may already be in the dispatcher when its job
            // is cancelled. Matching only song IDs would accept an old plan.
            Message::NextSongOpened { request, .. }
            | Message::MixChosen { request, .. }
            | Message::MixMade { request, .. }
                if request.is_over() => {}
            Message::NextSongOpened {
                id, result, source, ..
            } => self.next_song_opened(id, result, source),
            Message::TrackRefused { track, retry_after } => {
                return self.wait_for_apple(*track, retry_after);
            }
            Message::TrackFailed { track, error } => {
                // A late answer for a track the user already left changes nothing.
                if self.now.as_ref().is_some_and(|now| now.id == track.id) {
                    self.cancel_restore();
                    return self.skip_failed(&error);
                }
            }
            Message::Play => {
                if self.transport != Transport::Playing {
                    return self.update(Message::TogglePlay);
                }
            }
            // The keys that stop the music stop the video in front of it.
            Message::TogglePlay if self.video.open.is_some() => self.video.toggles += 1,
            Message::TogglePlay => {
                self.cancel_restore();
                if self.stop_loading() {
                    return Task::none();
                }
                match self.transport {
                    Transport::Playing => {
                        self.handoffs.pause_pending = true;
                        self.services.engine.pause();
                    }
                    Transport::Ended | Transport::Idle => {
                        // The engine can still be Playing internally after the
                        // last track ended, so play() alone would emit nothing
                        // and leave the UI stuck. Load the current track again.
                        let track = self
                            .now
                            .clone()
                            .or_else(|| self.queue.get(self.queue_index).cloned());
                        if let Some(track) = track {
                            return self.play(track);
                        }
                        self.services.engine.play();
                    }
                    Transport::Paused => {
                        self.handoffs.pause_pending = false;
                        self.services.engine.play();
                    }
                }
            }
            Message::Pause => {
                self.cancel_restore();
                if !self.stop_loading() {
                    self.handoffs.pause_pending = true;
                    self.services.engine.pause();
                }
            }
            Message::Next => {
                self.cancel_restore();
                self.skipped = 0;
                let request = if self.should_refill_station() {
                    self.refill_station()
                } else {
                    let previous = self.queue_index;
                    if let Some(next) = self.advance() {
                        // Next in a one-song repeat queue just restarts it.
                        if previous != self.queue_index {
                            self.listening_time.skip();
                        }
                        return self.play(next);
                    }
                    self.queue_ended()
                };
                if let Some(station) = self.station.as_ref().filter(|s| s.play_when_loaded) {
                    self.listening_time.wait_for_next(station.generation);
                }
                return request;
            }
            Message::Previous => {
                self.skipped = 0;
                // Use the actual playhead, even while dragging the scrubber. A
                // second press sees zero right away and goes back one song.
                if self.position_ms >= 3_000
                    && matches!(self.transport, Transport::Playing | Transport::Paused)
                    && self.now.is_some()
                    && !self.on_air()
                    && self.services.config.lock().audio.restart_on_previous
                {
                    return self.update(Message::Seek(0.0));
                }
                self.cancel_restore();
                self.queue_index = self.queue_index.saturating_sub(1);
                self.turning_back = true;
                if let Some(previous) = self.queue.get(self.queue_index).cloned() {
                    return self.play_with_end_reason(previous, 14);
                }
            }
            Message::Seek(ms) => {
                self.cancel_restore();
                self.scrubbing = None;
                self.position_ms = f32_to_ms(ms);
                self.moved_in_song();
                self.services
                    .engine
                    .seek(Duration::from_millis(f32_to_ms(ms)));
            }
            Message::SeekReleased => {
                self.cancel_restore();
                if let Some(ms) = self.scrubbing.take() {
                    let target = Duration::from_millis(f32_to_ms(ms));
                    // Show the new point immediately; the engine confirms it right after.
                    self.position_ms = f32_to_ms(ms);
                    self.moved_in_song();
                    self.services.engine.seek(target);
                }
            }
            Message::ScrubberMoved(ms) => self.scrubbing = Some(ms),
            Message::SetVolume(value) => {
                let gain = volume::gain(value);
                self.volume = value;
                self.services.engine.set_volume(gain);
                self.services.config.lock().audio.volume = gain;
            }
            Message::SetVolumeStep(value) => {
                self.services.config.lock().audio.volume_step = value.clamp(0.01, 0.5);
            }
            Message::ToggleSlowNetwork => {
                let enabled = {
                    let mut config = self.services.config.lock();
                    config.apple_music.cache_track_in_ram = !config.apple_music.cache_track_in_ram;
                    config.apple_music.cache_track_in_ram
                };
                self.services.ram_cache.set_enabled(enabled);
            }
            Message::ToggleShuffle => self.toggle_shuffle(),
            Message::SetArtistSpacing(on) => self.space_artists = on,
            Message::CycleRepeat => {
                self.repeat = match self.repeat {
                    Repeat::Off => Repeat::All,
                    Repeat::All => Repeat::One,
                    Repeat::One => Repeat::Off,
                };
                self.sync_preloader();
            }
            Message::SetShuffle(on) => {
                if self.shuffle != on {
                    self.toggle_shuffle();
                }
            }
            Message::SetRepeat(repeat) => {
                self.repeat = repeat;
                self.sync_preloader();
            }
            Message::SetHistoryMode(mode) => {
                if self.history_mode != mode {
                    self.listening_time.cancel();
                    self.history_mode = mode;
                }
            }
            Message::ToggleAutoplay => {
                self.queue_history.clear();
                let on = !self.goes_on();
                self.services.config.lock().audio.autoplay = on;
                if !on {
                    self.drop_similar();
                } else if let Some(track) = self.now.clone() {
                    return self.expect_similar(&track);
                }
            }
            Message::MoveQueued { from, to } => self.move_upcoming(from, to),
            Message::SetPlaylistSort(id, sort) => self.set_playlist_sort(id, sort),
            Message::SetPlaylistShuffle(id, on) => self.set_playlist_shuffle(&id, on),
            Message::SetSongSort(sort) => self.set_song_sort(sort),
            Message::SetAlbumSort(sort) => self.services.config.lock().ui.album_sort = sort,
            Message::Blocking(change) => self.change_blocked(change),
            Message::ToggleSidebarPage(page) => {
                let hidden = &mut self.services.config.lock().ui.hidden_sidebar;
                if !hidden.remove(page) {
                    hidden.insert(page.to_owned());
                }
            }
            Message::PlayQueued(index) => {
                let Some(track) = self.queue.get(index).cloned() else {
                    return Task::none();
                };
                self.cancel_restore();
                self.skipped = 0;
                self.turning_back = index < self.queue_index;
                self.queue_index = index;
                return self.play(track);
            }
            Message::SetSongButton(mode) => self.services.config.lock().ui.song_button = mode,
            Message::SetRemainingTime(on) => {
                self.services.config.lock().ui.show_remaining_time = on;
            }
            Message::SetPlayerButtons { immersive, buttons } => {
                let mut config = self.services.config.lock();
                if immersive {
                    config.ui.immersive_buttons = buttons;
                } else {
                    config.ui.set_bar_buttons(buttons);
                }
            }
            Message::SetDesign(design) => self.services.config.lock().ui.design = design,
            Message::SetInterface(style) => self.services.config.lock().ui.interface = style,
            Message::SetGlassClarity(glass) => self.services.config.lock().ui.glass = glass,
            Message::SetWindowButtons(buttons) => {
                self.services.config.lock().ui.window_buttons = buttons;
            }
            Message::SetWheelSpeed(speed) => self.services.config.lock().ui.wheel_speed = speed,
            Message::SetDoubleClickSongs(on) => {
                self.services.config.lock().ui.double_click_songs = on
            }
            Message::SetMouseButtons(buttons) => {
                self.services.config.lock().ui.mouse_buttons = buttons;
            }
            Message::SetTray { closed, minimised } => {
                let ui = &mut self.services.config.lock().ui;
                (ui.close_to_tray, ui.minimise_to_tray) = (closed, minimised);
            }
            Message::SetCorners(corners) => self.services.config.lock().ui.corners = corners,
            Message::SetSquareCovers(on) => self.services.config.lock().ui.square_covers = on,
            Message::SetQueueSidebar(on) => self.services.config.lock().ui.queue_sidebar = on,
            Message::SetImmersive(shown) => self.services.config.lock().ui.immersive = shown,
            Message::SetMiniPlayer(shown) => self.services.config.lock().ui.mini_player = shown,
            Message::ToggleSidebarSection(section) => {
                if !self.collapsed_sections.remove(&section) {
                    self.collapsed_sections.insert(section);
                }
            }
            Message::SetScale(scale) => self.services.config.lock().ui.scale = scale,
            Message::SetAppearance(appearance) => {
                self.dark = match appearance {
                    Appearance::Light => false,
                    Appearance::Dark => true,
                    Appearance::System => system_theme::prefers_dark().unwrap_or(self.dark),
                };
                let mut config = self.services.config.lock();
                config.ui.dark = self.dark;
                config.ui.follow_system_theme = appearance == Appearance::System;
            }
            Message::LoadDevices => {
                // The hardware list always belongs to the saved Mac output.
                let mode = self.hardware_mode();
                return Task::perform(
                    async move { am_output::enumerate_for(mode).map_err(|e| e.to_string()) },
                    Message::DevicesLoaded,
                );
            }
            Message::DevicesLoaded(result) => match result {
                Ok(devices) => self.devices = devices,
                Err(e) => self.error = Some(e),
            },
            #[cfg(target_os = "macos")]
            Message::AirPlayChoice(result) => match result {
                Ok(active) => self.set_airplay(active),
                Err(message) => self.error = Some(message.into()),
            },
            Message::SelectDevice(key) => {
                #[cfg(target_os = "macos")]
                self.leave_airplay();
                let device = {
                    let mut config = self.services.config.lock();
                    config.audio.device = key;
                    config.audio.device.clone()
                };
                self.preloader
                    .invalidate_mismatched(&self.preload_context());
                self.services.engine.reconfigure(self.open_mode(), device);
            }
            Message::LoadLyrics(id) => {
                if am_applemusic::radio::is_radio(&id) || am_connect::protocol::is_elsewhere(&id) {
                    self.lyrics_missing = true;
                    return Task::none();
                }
                let catalog = self.services.catalog.clone_refs();
                let result_id = id.clone();
                let duration = self.now.as_ref().and_then(|t| t.duration_ms).unwrap_or(0);
                return Task::perform(
                    async move {
                        // Lyrics written by hand in the Properties window win
                        // over the ones of Apple.
                        let own = catalog.db().track_props(&id).await.ok().flatten();
                        let own = own
                            .and_then(|json| {
                                serde_json::from_str::<track_menu::TrackProps>(&json).ok()
                            })
                            .map(|props| props.lyrics)
                            .filter(|text| !text.trim().is_empty());
                        if let Some(text) = own {
                            // Only corrected here and there, they still
                            // follow the music as Apple's do.
                            let timed = if am_catalog::is_local(&id) {
                                None
                            } else {
                                let limit = Duration::from_secs(8);
                                let apple = tokio::time::timeout(limit, catalog.lyrics(&id)).await;
                                let apple = apple.ok().and_then(Result::ok).unwrap_or_default();
                                track_menu::timed_lyrics(&text, &apple)
                            };
                            return Ok(
                                timed.unwrap_or_else(|| track_menu::plain_lyrics(&text, duration))
                            );
                        }
                        if am_catalog::is_local(&id) {
                            return Ok(Vec::new());
                        }
                        catalog.lyrics(&id).await.map_err(|e| e.to_string())
                    },
                    move |result| Message::LyricsLoaded {
                        id: result_id,
                        result,
                    },
                );
            }
            Message::LyricsLoaded { id, result } => match result {
                // A slow answer for the previous song must not replace the
                // lyrics of the one now playing.
                _ if self.now.as_ref().is_none_or(|now| now.id.0 != id) => {}
                Ok(lines) => {
                    // An empty list is shown by the lyrics page itself.
                    self.lyrics_missing = lines.is_empty();
                    self.lyrics = lines;
                }
                Err(e) => self.error = Some(e),
            },
            Message::WindowResized(width, height) => {
                if width.is_finite()
                    && height.is_finite()
                    && (1.0..=16_384.0).contains(&width)
                    && (1.0..=16_384.0).contains(&height)
                {
                    self.window_size = Some((width, height));
                }
            }
            Message::RestoreSession => {
                self.startup_restore_pending = false;
                let screen_task = self.restore_screen();
                let Some(track) = self.now.clone() else {
                    return screen_task;
                };
                let Some(pending) = self.pending_restore.clone() else {
                    return screen_task;
                };
                if pending.started {
                    return screen_task;
                }
                if let Some(pending) = self.pending_restore.as_mut() {
                    pending.started = true;
                }
                let task = self.play_inner(track);
                self.position_ms = pending.position_ms;
                self.transport = pending.transport.into();
                return Task::batch([screen_task, task]);
            }
            Message::Update(message) => return self.update_updater(message),
            Message::Connect(action) => return self.update_connect(action),
            Message::LastFm(action) => {
                let task = self.lastfm.update(action);
                if let Some(text) = self.lastfm.take_feedback() {
                    self.notify(Icon::Heart, text);
                }
                return task;
            }
            Message::DataMove(message) => return self.update_data_move(message),
            Message::Tick => {
                self.follow_system_theme();
                self.save_config_if_changed();
                if self.update_due() {
                    let check = UpdateMessage::Check { asked: false };
                    return Task::batch([self.update_updater(check), Task::done(Message::Tick)]);
                }
                let events: Vec<Event> = {
                    let receiver = self.services.events.lock();
                    let mut drained = Vec::new();
                    while let Ok(event) = receiver.try_recv() {
                        drained.push(event);
                        if drained.len() > 64 {
                            break;
                        }
                    }
                    drained
                };
                if self.spotify.connected() {
                    return self.spotify.poll();
                }
                let mut tasks = Vec::new();
                for event in events {
                    tasks.push(self.apply_engine_event(event));
                }
                if !self.discovery.queue.is_empty() && self.discovery.matched.is_none() {
                    tasks.push(self.match_next());
                }
                if let Some(task) = self.following.poll(&self.services) {
                    tasks.push(task);
                }
                if let Some(task) = self.friends.poll() {
                    tasks.push(task);
                }
                if let Some(task) = self.discovery.start_sync(false) {
                    tasks.push(task);
                }
                if self.discovery.due() {
                    tasks.push(self.discovery_update(discovery::Action::Refresh(None)));
                }
                tasks.extend(self.follow_lastfm());
                tasks.push(self.poll_connect());
                self.sync_preload_window();
                self.follow_diagnostics();
                tasks.extend(self.follow_library_rules());
                tasks.extend(self.keep_reached());
                tasks.extend(self.follow_timer());
                if let Some(task) = self.start_daap_watch() {
                    tasks.push(task);
                }
                let sync_interval = if self.daap_watch_healthy {
                    WATCHED_SYNC_SAFETY_INTERVAL
                } else {
                    ACCOUNT_SYNC_INTERVAL
                }
                .max(self.sync_refusals.wait());
                tasks.push(self.read_changed_lists());
                if self
                    .last_account_sync
                    .is_none_or(|last| last.elapsed() >= sync_interval)
                {
                    if let Some(task) = self.start_account_sync() {
                        tasks.push(task);
                    }
                }
                return Task::batch(tasks);
            }
            Message::Engine(event) => return self.apply_engine_event(event),
            Message::MixMade {
                from,
                id,
                result,
                mix,
                ..
            } => return self.mix_made(&from, id, result, &mix),
            Message::MixChosen {
                from,
                id,
                result,
                choice,
                ..
            } => return self.mix_chosen(&from, &id, result, &choice),
            Message::FormatOpened {
                id,
                format,
                source,
                error,
            } => self.format_opened(&id, format, &source, error),
            message @ (Message::SetFormat(_)
            | Message::ToggleBitPerfect
            | Message::OutputsChanged { .. }
            | Message::SetTransition(_)
            | Message::ToggleGapless
            | Message::SetPreloadCount(_)
            | Message::SetFade(_)
            | Message::SetMixLength(_)
            | Message::ToggleResume
            | Message::ToggleRestartOnPrevious
            | Message::PickFolder
            | Message::RescanFolders
            | Message::MeasureStorage
            | Message::StorageMeasured(_)
            | Message::ClearCovers
            | Message::OpenLogs
            | Message::SetHistoryLimit(_)
            | Message::ClearHistory
            | Message::LoadListening
            | Message::PlayHighlights(_)
            | Message::ListeningLoaded { .. }
            | Message::HistoryCleared(_)) => return self.update_settings(message),
            Message::Scanned(result) => match result {
                Ok(text) => {
                    self.status = Some(text);
                    return Task::done(Message::RefreshLibrary);
                }
                Err(e) => self.error = Some(e),
            },
            Message::FolderChanged(value) => self.folder_input = value,
            Message::ImportFolder => {
                let path = self.folder_input.trim().to_string();
                if path.is_empty() {
                    return Task::none();
                }
                return Task::done(Message::FolderPicked(Some(PathBuf::from(path))));
            }
            Message::FolderPicked(Some(path)) => {
                self.folder_input.clear();
                return self.scan_folders(vec![path]);
            }
            Message::FolderPicked(None) => {}
            Message::PrefetchArtworks(artworks) => return self.prefetch_artworks(artworks),
            Message::ArtworkLoaded { url, bytes } => {
                self.artwork_received(url, !bytes.is_empty());
            }
            Message::ArtworksLoaded(items) => {
                for (url, bytes) in items {
                    self.artwork_received(url, !bytes.is_empty());
                }
            }
            Message::LoadClip(song, slot) => {
                let apple = self.services.apple.clone();
                let download = keep_trying(apple, move |client| {
                    let song = song.clone();
                    async move {
                        match client.video_preview(&song).await {
                            Ok(Some(video)) => return Ok(Some(video)),
                            Ok(None) => {}
                            Err(error) => tracing::warn!(%error, %song, "no music video"),
                        }
                        // Behind the immersive player it fills the screen.
                        client
                            .cover_motion(&format!("songs/{song}"), BACKDROP_WIDTH)
                            .await
                    }
                });
                let cancel_slot = slot.clone();
                let request = async move {
                    tokio::select! {
                        video = download => video,
                        _ = cancel_slot.cancelled() => None,
                    }
                };
                return Task::perform(request, move |video| {
                    if !slot.is_cancelled() {
                        *slot.lock() = Some(video.unwrap_or_default());
                    }
                    Message::Tick
                });
            }
            Message::LoadArtwork(artwork) => return self.load_artwork(Some(&artwork)),
            Message::LoadTallCover(key) => {
                if self.tall_covers.contains_key(&key) {
                    return Task::none();
                }
                if self.tall_covers.len() >= TALL_COVERS_KEPT {
                    let Some(oldest) = self.tall_cover_order.pop_front() else {
                        return Task::none();
                    };
                    self.tall_covers.remove(&oldest);
                }
                self.tall_covers.insert(key.clone(), None);
                let apple = self.services.apple.clone();
                let dir = self.services.paths.artwork_cache.clone();
                let asked = key.clone();
                let request = async move {
                    // Kept on disk with the covers, so a known song has it at once.
                    let name = format!("tall:{asked}");
                    let kept = artwork_disk::read(&dir, &name).await;
                    if let Some(kept) = kept.and_then(|kept| serde_json::from_slice(&kept).ok()) {
                        return Some(kept);
                    }
                    let found = keep_trying(apple, move |client| {
                        let key = asked.clone();
                        async move { client.tall_cover(&key).await.map(Some) }
                    });
                    // Without an answer the ordinary cover stays, and it is
                    // asked again; a refusal is final.
                    let limit = Duration::from_secs(60);
                    let found: am_applemusic::motion::TallCover =
                        tokio::time::timeout(limit, found)
                            .await
                            .ok()?
                            .unwrap_or_default();
                    if found.picture.is_some() {
                        if let Ok(kept) = serde_json::to_vec(&found) {
                            artwork_disk::write(&dir, &name, &kept).await;
                        }
                    }
                    Some(found)
                };
                return Task::perform(request, move |found| {
                    Message::TallCoverLoaded(key.clone(), found)
                });
            }
            Message::TallCoverLoaded(key, Some(cover)) => {
                if let Some(slot @ None) = self.tall_covers.get_mut(&key) {
                    *slot = Some(cover);
                    self.tall_cover_order.push_back(key);
                }
            }
            Message::TallCoverLoaded(key, None) => {
                if matches!(self.tall_covers.get(&key), Some(None)) {
                    self.tall_covers.remove(&key);
                }
            }
            Message::LoadCardMotion(key, width, slot) => {
                let apple = self.services.apple.clone();
                let dir = self.services.paths.artwork_cache.clone();
                let download = async move {
                    // Kept on disk with the covers, so scrolling back is free.
                    let name = format!("motion:{width}:{key}");
                    if let Some(video) = artwork_disk::read(&dir, &name).await {
                        return video;
                    }
                    let video = keep_trying(apple, move |client| {
                        let key = key.clone();
                        async move { client.cover_motion(&key, width).await }
                    })
                    .await;
                    if let Some(video) = &video {
                        artwork_disk::write(&dir, &name, video).await;
                    }
                    video.unwrap_or_default()
                };
                let cancel_slot = slot.clone();
                let request = async move {
                    tokio::select! {
                        video = download => Some(video),
                        _ = cancel_slot.cancelled() => None,
                    }
                };
                return Task::perform(request, move |video| {
                    if let Some(video) = video {
                        if !slot.is_cancelled() {
                            *slot.lock() = Some(video);
                        }
                    }
                    Message::Tick
                });
            }
            Message::ArtworksEvicted(urls) => {
                for url in urls {
                    self.artwork_loaded.remove(&url);
                }
            }
            Message::OpenAccount => {
                return self.navigate(Screen::Account);
            }
            Message::ConnectWeb(token) => {
                self.cookie_input.zeroize();
                self.cookie_input = token.into_text();
                self.web_connect = true;
                self.error = None;
                return Task::done(Message::ConnectAccount);
            }
            Message::ConnectAccount => {
                let web_only = std::mem::take(&mut self.web_connect);
                let pending_store = self.pending_store.take();
                let pending_store_windows = self.pending_store_windows.take();
                let cookie = self.cookie_input.trim().to_string();
                self.cookie_input.zeroize();
                if cookie.is_empty() {
                    self.account_busy = false;
                    self.error = Some("paste the value of the media-user-token cookie".into());
                    return Task::none();
                }
                let config = self.config();
                let storefront = self.services.storefront.lock().clone();
                let store = self.services.session.clone();
                let language = config.apple_music.language.clone();
                self.account_busy = true;
                self.account_note = Some(tr("signing in…").into());
                return Task::perform(
                    async move {
                        let client_config = am_applemusic::ClientConfig {
                            storefront: storefront.clone(),
                            language: language.clone(),
                            ..Default::default()
                        };
                        let client = am_applemusic::AppleClient::new(client_config)
                            .map_err(|e| e.to_string())?;
                        client.sign_in().await.map_err(|e| e.to_string())?;
                        client.set_user_token(cookie.clone());
                        let info = am_applemusic::account::validate(&client)
                            .await
                            .map_err(|e| e.to_string())?;
                        // The account can belong to a different storefront than the
                        // configured one; rebuild the client so catalog requests and
                        // the account cookie use the storefront Apple just reported.
                        let client = if info.storefront != storefront.0 {
                            let rebuilt =
                                am_applemusic::AppleClient::new(am_applemusic::ClientConfig {
                                    storefront: am_core::Storefront::new(info.storefront.clone()),
                                    language,
                                    ..Default::default()
                                })
                                .map_err(|e| e.to_string())?;
                            rebuilt.set_credentials(client.credentials());
                            rebuilt
                        } else {
                            client
                        };

                        let mut session = am_applemusic::Session::new(
                            cookie,
                            client.credentials().developer_token,
                        );
                        session.storefront = Some(info.storefront.clone());
                        // Never inherit credentials from a different sign-in.
                        session.web_only = web_only || pending_store.is_none();
                        if !session.web_only {
                            session.store = pending_store;
                            session.store_windows = pending_store_windows;
                        }
                        store.save(&session).map_err(|e| e.to_string())?;

                        Ok::<Box<ConnectedAccount>, String>(Box::new(ConnectedAccount {
                            client: Some(Arc::new(client)),
                            storefront: info.storefront,
                            failure: None,
                        }))
                    },
                    |result| match result {
                        Ok(account) => Message::AccountConnected(account),
                        Err(e) => Message::AccountConnected(Box::new(ConnectedAccount::failed(e))),
                    },
                );
            }
            Message::AccountConnected(payload) => {
                self.account_busy = false;
                self.account_sync_running = false;
                self.account_sync_generation += 1;
                self.last_account_sync = None;
                self.pin_pending.clear();
                self.playlist_edit_pending = 0;
                self.playlists.clear();
                self.playlist_links.clear();
                self.playlist_folders.clear();
                self.folder_edits = Default::default();
                self.profile = None;
                self.pinned_playlists.clear();
                self.forget_account_library();
                let mut reload = Task::none();
                match payload.failure.clone() {
                    Some(reason) => {
                        self.account_note = None;
                        self.error = Some(fill("sign-in failed: {0}", &[&reason]));
                    }
                    None => {
                        // A fresh sign-in may belong to a different listener.
                        self.lastfm.account_changed();
                        *self.services.apple.write() = payload.client.clone();
                        self.switch_smart_playlists();
                        // Its credentials are new: the library is tried at once.
                        self.reset_library_link();
                        *self.services.storefront.lock() =
                            am_core::Storefront::new(payload.storefront.clone());
                        self.account_note =
                            Some(fill("connected · storefront {0}", &[&payload.storefront]));
                        self.status = Some(tr("Account connected").into());
                        self.cookie_input.zeroize();
                        self.home = Default::default();
                        let link = self.start_daap_watch().unwrap_or_else(Task::none);
                        let restore = self.reset_library_cache(true, false);
                        reload = Task::batch([
                            link,
                            restore,
                            Task::done(Message::LoadAvatar),
                            Task::done(Message::LoadPlaylists),
                            Task::done(Message::LoadHome),
                        ]);
                        if matches!(
                            self.screen,
                            Screen::History | Screen::Playlists | Screen::Favourites
                        ) {
                            reload = Task::batch([reload, Task::done(Message::LoadCollections)]);
                        }
                        if self
                            .pending_restore
                            .as_ref()
                            .is_some_and(|pending| !pending.started)
                        {
                            reload = Task::batch([reload, Task::done(Message::RestoreSession)]);
                        }
                    }
                }
                return reload;
            }
            Message::DisconnectAccount => {
                // First of all: saying "signed out" with the session still on disk
                // would bring the account back at the next start.
                if let Err(error) = self.services.session.clear() {
                    tracing::error!(%error, "the saved session cannot be deleted");
                    self.error = Some(tr("Couldn’t sign out: this PC doesn’t let the app delete the saved session.").into());
                    return Task::none();
                }
                self.account_sync_running = false;
                self.account_sync_generation += 1;
                self.last_account_sync = None;
                self.pin_pending.clear();
                self.playlist_edit_pending = 0;
                self.playlists.clear();
                self.playlist_links.clear();
                self.playlist_folders.clear();
                self.folder_edits = Default::default();
                self.profile = None;
                self.pinned_playlists.clear();
                self.lastfm.account_changed();
                self.forget_account_library();
                drop(self.reset_library_cache(false, true));
                self.home = Default::default();
                self.preloader.clear();
                *self.services.apple.write() = None;
                self.switch_smart_playlists();
                self.reset_library_link();
                // Drop every trace, otherwise the field would offer the old token back.
                self.cookie_input.zeroize();
                self.login_password.zeroize();
                self.login_code.zeroize();
                self.pending_2fa = None;
                self.web_connect = false;
                self.pending_store = None;
                self.pending_store_windows = None;
                self.account_note = Some(tr("signed out: no saved session").into());
                self.status = Some(tr("Signed out").into());
            }
            Message::LoginEmailChanged(value) => self.login_email = value,
            Message::LoginPasswordChanged(value) => {
                self.login_password.zeroize();
                self.login_password = value.into_text();
            }
            Message::LoginCodeChanged(value) => {
                self.login_code.zeroize();
                self.login_code = value.into_text();
            }
            Message::LoginSubmit => {
                let email = self.login_email.trim().to_string();
                let password = self.login_password.clone();
                if email.is_empty() || password.is_empty() {
                    self.error = Some(tr("email and password are needed").into());
                    return Task::none();
                }
                self.account_busy = true;
                self.error = None;
                tracing::info!("signing in");
                let data_dir = self.services.paths.data_dir.clone();
                let storefront = self.services.storefront.lock().clone();
                let language = self.config().apple_music.language;
                return Task::perform(
                    async move {
                        login_client(email, password, data_dir, storefront, language)
                            .await?
                            .begin()
                            .await
                            .map_err(sign_in_error::explain)
                    },
                    Message::LoginStarted,
                );
            }
            Message::LoginStarted(result) => {
                self.account_busy = false;
                match result {
                    Ok(am_auth::Outcome::Done(signed)) => {
                        // Still busy until the account is connected, right after.
                        self.account_busy = true;
                        self.login_password.zeroize();
                        self.login_code.zeroize();
                        self.pending_2fa = None;
                        if let Some(country) =
                            am_auth::catalog_storefront(signed.storefront.as_deref())
                        {
                            *self.services.storefront.lock() = am_core::Storefront::new(country);
                        }
                        if let Some(warning) = &signed.store_warning {
                            tracing::warn!(%warning, "Store sign-in with a fallback");
                        }
                        self.error = signed
                            .store_warning
                            .map(|warning| fill("Signed in, but {0}", &[&warning]));
                        self.pending_store = signed.store;
                        self.pending_store_windows = signed.store_windows;
                        self.cookie_input = signed.media_user_token;
                        return Task::done(Message::ConnectAccount);
                    }
                    Ok(am_auth::Outcome::NeedsSetup(step)) => {
                        self.pending_2fa = None;
                        self.error =
                            Some(fill("Apple asks for a device setup step ({0})", &[&step]));
                    }
                    Ok(am_auth::Outcome::TwoFactor(pending)) => {
                        self.pending_2fa = Some(pending);
                        self.status = Some(tr("enter the two-factor code").into());
                    }
                    Err(error) => {
                        self.pending_2fa = None;
                        tracing::warn!(%error, "sign-in failed");
                        self.error = Some(lang::known(error));
                    }
                }
            }
            Message::LoginSendSms => {
                let Some(pending) = self.pending_2fa.clone() else {
                    return Task::none();
                };
                let email = self.login_email.trim().to_string();
                let password = self.login_password.clone();
                self.account_busy = true;
                self.error = None;
                let data_dir = self.services.paths.data_dir.clone();
                let storefront = self.services.storefront.lock().clone();
                let language = self.config().apple_music.language;
                return Task::perform(
                    async move {
                        login_client(email, password, data_dir, storefront, language)
                            .await?
                            .send_sms(pending)
                            .await
                            .map(am_auth::Outcome::TwoFactor)
                            .map_err(sign_in_error::explain)
                    },
                    Message::LoginStarted,
                );
            }
            Message::LoginCancelled => {
                self.pending_2fa = None;
                self.login_password.zeroize();
                self.login_code.zeroize();
            }
            Message::SetLanguage(tag) => return self.set_language(tag),
            Message::LoginCodeSubmit => {
                let Some(pending) = self.pending_2fa.clone() else {
                    return Task::none();
                };
                let email = self.login_email.trim().to_string();
                let password = self.login_password.clone();
                let code = self.login_code.trim().to_string();
                if code.is_empty() {
                    return Task::none();
                }
                self.account_busy = true;
                self.error = None;
                let data_dir = self.services.paths.data_dir.clone();
                let storefront = self.services.storefront.lock().clone();
                let language = self.config().apple_music.language;
                return Task::perform(
                    async move {
                        login_client(email, password, data_dir, storefront, language)
                            .await?
                            .verify(pending, &code)
                            .await
                            .map(am_auth::Outcome::Done)
                            .map_err(sign_in_error::explain)
                    },
                    Message::LoginStarted,
                );
            }
            Message::KeysPressed(keys)
                if self.video.open.is_some() && keys.iter().any(|key| key == "escape") =>
            {
                return self.update_video(video::VideoMsg::Close);
            }
            Message::KeysPressed(keys) => {
                let volume_step = self.services.config.lock().audio.volume_step;
                for key in keys {
                    match key.as_str() {
                        "space" => return Task::done(Message::TogglePlay),
                        "n" => return Task::done(Message::Next),
                        "p" => return Task::done(Message::Previous),
                        "escape" => return Task::done(Message::Back),
                        "find" => return Task::done(Message::Navigate(Screen::Search)),
                        "s" => return Task::done(Message::ToggleShuffle),
                        "r" => return Task::done(Message::CycleRepeat),
                        "m" => {
                            let silent = self.volume <= 0.0;
                            let before = std::mem::replace(&mut self.unmuted, self.volume);
                            let volume = if silent { volume::unmuted(before) } else { 0.0 };
                            return Task::done(Message::SetVolume(volume));
                        }
                        "+" => {
                            let volume = (self.volume + volume_step).min(1.0);
                            return Task::done(Message::SetVolume(volume));
                        }
                        "-" => {
                            let volume = (self.volume - volume_step).max(0.0);
                            return Task::done(Message::SetVolume(volume));
                        }
                        "left" => {
                            let target = self.position_ms().saturating_sub(5_000);
                            return Task::done(Message::Seek(target as f32));
                        }
                        "right" => {
                            let duration = self.duration_ms().unwrap_or(0);
                            let target =
                                (self.position_ms() + 5_000).min(duration.saturating_sub(1));
                            return Task::done(Message::Seek(target as f32));
                        }
                        _ => {}
                    }
                }
            }
        }
        Task::none()
    }

    /// Applies one engine event and hands back the work it started.
    ///
    /// The returned task must be spawned by the caller: dropping it would leave the
    /// UI on the next track while the engine keeps playing the old one (or nothing).
    fn apply_engine_event(&mut self, event: Event) -> Task<Message> {
        // Tick can already have drained a whole batch from the previous
        // source, including its final position or another end event.
        if self.handoffs.waiting()
            && !matches!(
                event,
                Event::Warning(_) | Event::Error(_) | Event::OutputFailed(_)
            )
        {
            return Task::none();
        }
        // The player shows another device: what is left of the song that was
        // here must not change it.
        if self.is_remote_controlling() {
            return Task::none();
        }
        // While a saved track is being restored, early engine events must not
        // replace its position or transport. SeekCompleted is the confirmation
        // emitted by the engine's atomic resume operation.
        let restoring = self.pending_restore.clone().filter(|pending| {
            self.now
                .as_ref()
                .is_some_and(|now| now.id.0 == pending.track_id)
        });
        if let Some(pending) = restoring {
            match &event {
                Event::SeekCompleted {
                    position_ms,
                    duration_ms,
                } => {
                    self.position_ms = *position_ms;
                    self.duration_ms = *duration_ms;
                    self.transport = pending.transport.into();
                    self.suppress_track_end =
                        pending.transport != session::SessionTransport::Playing;
                    self.pending_restore = None;
                    return Task::none();
                }
                Event::TransportChanged(_) => return Task::none(),
                Event::Position { duration_ms, .. } => {
                    if duration_ms.is_some() {
                        self.duration_ms = *duration_ms;
                    }
                    return Task::none();
                }
                Event::TrackFailed(reason) => {
                    self.cancel_restore();
                    return self.skip_failed(reason);
                }
                Event::OutputFailed(reason) => {
                    self.cancel_restore();
                    tracing::warn!(%reason, "audio output unavailable");
                    self.error = Some(reason.clone());
                    self.stop_playback();
                    return Task::none();
                }
                Event::TrackEnded => {
                    // Do not advance the queue in the middle of a restore.
                    if pending.transport == session::SessionTransport::Ended {
                        self.transport = Transport::Ended;
                    }
                    return Task::none();
                }
                _ => {}
            }
        }
        match event {
            Event::TransportChanged(transport) => {
                // A song that was still loading does not play over a video.
                if transport == Transport::Playing && self.video.open.is_some() {
                    self.services.engine.pause();
                }
                self.listening_time.interrupt();
                self.lastfm.interrupt();
                self.transport = transport;
                self.silence_if_closed();
                self.suppress_track_end = false;
                if transport == Transport::Paused {
                    self.handoffs.pause_pending = false;
                    self.stay_awake();
                }
            }
            Event::SeekCompleted {
                position_ms,
                duration_ms,
            } => {
                if self.scrubbing.is_none() {
                    self.position_ms = position_ms;
                }
                self.duration_ms = duration_ms;
                self.listening_time.interrupt();
                self.lastfm.interrupt();
            }
            Event::Position {
                position_ms,
                duration_ms,
            } => {
                if self.scrubbing.is_none() {
                    self.position_ms = position_ms;
                }
                self.duration_ms = duration_ms;
                self.listening_time.position(
                    position_ms,
                    self.transport == Transport::Playing && self.video.open.is_none(),
                    self.path.caps.is_some_and(|caps| caps.exclusive),
                );
                if position_ms >= 1000 && self.transport == Transport::Playing {
                    if let Some(track) = self.now.as_ref() {
                        self.discovery.playing(track);
                    }
                }
                self.lastfm_position(position_ms, duration_ms);
                self.follow_position();
                return self.prepare_transition();
            }
            Event::NextStarted { id } => return self.next_song_started(&id),
            Event::NextMissing { id } => {
                if self.handoffs.missing(&id) {
                    self.listening_time.interrupt();
                    self.lastfm.interrupt();
                    if self.transport == Transport::Paused || self.handoffs.pause_pending {
                        self.transport = Transport::Ended;
                    } else if let Some(track) = self.now.clone() {
                        return self.load_song(track);
                    }
                }
            }
            Event::Mixing(since) => self.mixing = since,
            Event::Prepared {
                label,
                quality,
                path,
            } => {
                if !self.handoffs.prepared(&label) {
                    return Task::none();
                }
                self.listening_time.prepared(&label);
                self.lastfm.deck_ready(&label);
                self.path = path;
                self.path.source = Some(quality);
            }
            Event::PathChanged(path) => self.path = path,
            Event::Stats {
                quality,
                sink_format,
                bit_perfect,
                ring_bytes,
                consumed_frames,
                underruns,
                frames_written,
                volume,
            } => {
                self.stats = Some(LiveStats {
                    source: quality,
                    sink: sink_format,
                    bit_perfect,
                    ring_bytes,
                    consumed_frames,
                    underruns,
                    frames_written,
                    volume,
                });
            }
            Event::TrackEnded => {
                if std::mem::take(&mut self.suppress_track_end)
                    || self.transport == Transport::Ended
                {
                    return Task::none();
                }
                self.listening_time.finish(true);
                self.lastfm.new_song();
                self.skipped = 0;
                let end = self.finish_activity(7);
                let stop = self.ends_with_song();
                if stop || self.transport == Transport::Paused || self.handoffs.pause_pending {
                    // An end that raced with Pause, including a cancelled
                    // handoff, must not start playing again on its own.
                    let next = if !stop && self.repeat == Repeat::One {
                        self.now.clone()
                    } else {
                        self.advance()
                    };
                    let shown = next.map_or_else(Task::none, |next| self.show_song(&next));
                    self.transport = Transport::Ended;
                    return Task::batch([end, shown]);
                }
                match self.repeat {
                    Repeat::One => match self.now.clone() {
                        Some(track) => {
                            let play = self.play(track);
                            return Task::batch([end, play]);
                        }
                        None => return end,
                    },
                    _ if self.should_refill_station() => {
                        return Task::batch([end, self.refill_station()]);
                    }
                    _ => match self.advance() {
                        Some(next) => {
                            let play = self.play(next);
                            return Task::batch([end, play]);
                        }
                        None => {
                            let task = self.queue_ended();
                            if self.station.is_none() {
                                self.transport = Transport::Ended;
                            }
                            return Task::batch([end, task]);
                        }
                    },
                }
            }
            Event::Warning(text) => self.status = Some(lang::known(text)),
            Event::Error(text) => self.error = Some(text),
            Event::TrackFailed(reason) => return self.skip_failed(&reason),
            Event::OutputFailed(reason) => {
                tracing::warn!(%reason, "audio output unavailable");
                self.error = Some(reason);
                self.stop_playback();
            }
        }
        Task::none()
    }

    /// Moves past the current track after it failed, giving up after
    /// [`MAX_CONSECUTIVE_SKIPS`] so a systematic fault cannot run down the queue.
    fn skip_failed(&mut self, reason: &str) -> Task<Message> {
        self.listening_time.finish(false);
        let Some(track) = self.now.clone() else {
            self.error = Some(reason.to_string());
            return Task::none();
        };
        tracing::warn!(track_id = %track.id.0, %reason, "the song can't be played");
        self.error = Some(format!("{}: {reason}", track.title));
        if self.skipped < MAX_CONSECUTIVE_SKIPS {
            if let Some(next) = self.queue.get(self.queue_index + 1).cloned() {
                self.skipped += 1;
                self.queue_index += 1;
                return self.play(next);
            }
            if self.station.is_some() {
                self.skipped += 1;
                return self.refill_station();
            }
        } else {
            self.error = Some(fill(
                "Playback stopped: too many songs in a row cannot be played. {0}: {1}",
                &[&track.title, &reason],
            ));
        }
        self.skipped = 0;
        self.stop_playback();
        Task::none()
    }

    fn cancel_restore(&mut self) {
        self.pending_restore = None;
        self.suppress_track_end = false;
        self.stay_awake();
    }

    /// Nothing plays behind the page that closes the app, not even a song that
    /// was still loading when it appeared.
    fn silence_if_closed(&self) {
        if self.transport == Transport::Playing && self.library_link.blocked() {
            self.services.engine.pause();
        }
    }

    /// Stops the engine and leaves the queue where it is.
    fn stop_playback(&mut self) {
        self.queue_history.clear();
        self.listening_time.finish(false);
        self.lastfm.new_song();
        self.cancel_restore();
        self.loading.leave();
        self.upcoming_song = None;
        self.handoffs.leave();
        self.mixing = None;
        self.station = None;
        self.services.engine.stop();
        self.transport = Transport::Idle;
    }

    /// Starts a track, resolving an Apple stream first when needed.
    fn play(&mut self, track: Track) -> Task<Message> {
        self.play_with_end_reason(track, 2)
    }

    fn play_with_end_reason(&mut self, track: Track, end_reason_type: u8) -> Task<Message> {
        if self.is_remote_controlling() {
            return self.play_tracks(vec![track], 0);
        }
        // Any explicit play action supersedes a startup restore.
        self.cancel_restore();
        // A late station reply must not advance a second time after Next
        // (or a new selection) already started a song.
        if let Some(station) = self.station.as_mut() {
            station.play_when_loaded = false;
        }
        let end_reason_type = if self.transport == Transport::Ended {
            7
        } else {
            end_reason_type
        };
        let end = self.finish_activity(end_reason_type);
        self.prune_station_history();
        let task = self.play_inner(track);
        Task::batch([end, task])
    }

    /// Makes `track` the current one, with its picture and its words.
    fn show_song(&mut self, track: &Track) -> Task<Message> {
        self.queue_history.clear();
        self.listening_time.finish(false);
        self.lastfm.new_song();
        self.now = Some(track.clone());
        self.turned_back = std::mem::take(&mut self.turning_back);
        self.position_ms = 0;
        self.duration_ms = track.duration_ms;
        self.path = PathReport::empty();
        let art = self.load_artwork(track.artwork.as_ref());
        // `hasLyrics` is often missing on library songs, so every Apple song
        // is tried: Apple answers 404 when there really are none.
        self.lyrics.clear();
        self.lyrics_missing = false;
        let lyrics = self.update(Message::LoadLyrics(track.id.0.clone()));
        Task::batch([art, lyrics])
    }

    fn play_inner(&mut self, track: Track) -> Task<Message> {
        let ready = self.prepared(&track.id.0);
        self.leave_song();
        let shown = self.show_song(&track);
        if ready {
            let begun = self.begin_prepared(&track);
            self.sync_preloader();
            return Task::batch([shown, begun]);
        }
        self.services.engine.silence();
        let load = self.load_song(track);
        // The songs after the one just left are not the next ones any more. What
        // follows this one is asked for once it is here: see `sync_preloader`.
        self.preloader.cancel_in_flight();
        Task::batch([shown, load])
    }

    /// Asks for the current song, wherever it is.
    fn load_song(&mut self, track: Track) -> Task<Message> {
        self.loading.begin();
        if let Some(row) = am_catalog::local_row(track.id.as_str()) {
            // The previous engine deck may still be marked Playing after it
            // ended. Mark the new load so the UI cannot remain stuck.
            self.transport = Transport::Playing;
            let catalog = self.services.catalog.clone_refs();
            return self.loading.wanted().perform(
                async move { catalog.local_path(row).await.map_err(|e| e.to_string()) },
                move |result| match result {
                    Ok(path) => Message::LocalPathReady {
                        track: Box::new(track.clone()),
                        path,
                    },
                    Err(error) => Message::TrackFailed {
                        track: Box::new(track.clone()),
                        error,
                    },
                },
            );
        }
        if self.is_downloaded(&track.id.0) {
            self.transport = Transport::Playing;
            let catalog = self.services.catalog.clone_refs();
            let id = track.id.0.clone();
            return self.loading.wanted().perform(
                async move {
                    match catalog.offline_path(&id).await {
                        Ok(Some(path)) => Ok(path),
                        Ok(None) => Err(fill("Download no longer available for {0}", &[&id])),
                        Err(error) => Err(error.to_string()),
                    }
                },
                move |result| match result {
                    Ok(path) => Message::LocalPathReady {
                        track: Box::new(track.clone()),
                        path,
                    },
                    Err(error) => Message::TrackFailed {
                        track: Box::new(track.clone()),
                        error,
                    },
                },
            );
        }
        if self.services.apple.read().is_none() {
            self.loading.leave();
            if self
                .pending_restore
                .as_ref()
                .is_some_and(|pending| pending.track_id == track.id.0)
            {
                if let Some(pending) = self.pending_restore.as_mut() {
                    pending.started = false;
                }
                self.status = Some(tr("Waiting for Apple Music to resume…").into());
            } else {
                self.error = Some(tr("Apple Music is not connected").into());
                self.transport = Transport::Idle;
            }
            return Task::none();
        }
        // As above, do not wait for an event the engine may suppress because
        // its internal transport is already Playing.
        self.transport = Transport::Playing;
        self.load_online(track, Duration::ZERO)
    }

    /// Resolves the real quality of `ids` in the background, a few at a time.
    ///
    /// Search results start with no measured quality: badges only appear once Apple's
    /// manifest has actually been read, never from a guess.
    fn probe_qualities(&mut self, ids: Vec<String>) -> Task<Message> {
        let Some(client) = self.services.apple.read().clone() else {
            return Task::none();
        };
        let pending: Vec<String> = ids
            .into_iter()
            .filter(|id| !self.quality_hint.contains_key(id))
            .collect();
        if pending.is_empty() {
            return Task::none();
        }
        let concurrency = 6;
        Task::perform(
            async move {
                use futures_util::stream::StreamExt;
                let results = futures_util::stream::iter(pending.into_iter().map(move |id| {
                    let client = client.clone();
                    async move {
                        let qualities = am_applemusic::account::available_qualities(&client, &id)
                            .await
                            .unwrap_or_default();
                        (id, QualityTier::from_source(qualities.first()))
                    }
                }))
                .buffer_unordered(concurrency)
                .collect::<Vec<_>>()
                .await;
                results
            },
            Message::QualitiesLoaded,
        )
    }

    fn room_for_tall_cover(&self) -> bool {
        self.tall_covers.len() < TALL_COVERS_KEPT || !self.tall_cover_order.is_empty()
    }

    fn artwork_received(&mut self, url: String, accepted: bool) {
        self.artwork_pending.remove(&url);
        if accepted {
            self.artwork_loaded.insert(url);
        }
    }

    /// Starts loading artwork in the background; already-cached urls are skipped.
    fn load_artwork(&mut self, artwork: Option<&Artwork>) -> Task<Message> {
        let Some(artwork) = artwork else {
            return Task::none();
        };
        let url = artwork.sized(ARTWORK_DETAIL_SIZE);
        let key = artwork_cache_key(&url);
        if self.artwork_loaded.contains(&key) || self.artwork_pending.contains(&key) {
            return Task::none();
        }
        if !url.starts_with(library_cache::DISK_ART) {
            self.artwork_pending.insert(key.clone());
        }
        let client = self.services.artwork_http.clone();
        let dir = self.services.paths.artwork_cache.clone();
        Task::perform(download_artwork(client, dir, url, key), |(url, bytes)| {
            Message::ArtworkLoaded { url, bytes }
        })
    }

    /// Loads many thumbnails at once after a search or a playlist refresh.
    fn prefetch_artworks(&mut self, artworks: Vec<Artwork>) -> Task<Message> {
        let mut unique = HashSet::new();
        let urls: Vec<(String, String)> = artworks
            .iter()
            .map(|artwork| {
                let url = artwork.sized(ARTWORK_THUMBNAIL_SIZE);
                let key = artwork_cache_key(&url);
                (url, key)
            })
            .filter(|(_, key)| {
                !self.artwork_loaded.contains(key)
                    && !self.artwork_pending.contains(key)
                    && unique.insert(key.clone())
            })
            .collect();
        if urls.is_empty() {
            return Task::none();
        }
        self.artwork_pending.extend(
            urls.iter()
                .filter(|(url, _)| !url.starts_with(library_cache::DISK_ART))
                .map(|(_, key)| key.clone()),
        );
        let client = self.services.artwork_http.clone();
        let dir = self.services.paths.artwork_cache.clone();
        use futures_util::StreamExt;
        let downloads = futures_util::stream::iter(urls.into_iter().map(move |(url, key)| {
            let client = client.clone();
            download_artwork(client, dir.clone(), url, key)
        }))
        .buffer_unordered(ARTWORK_DOWNLOAD_CONCURRENCY)
        .map(|(url, bytes)| Message::ArtworkLoaded { url, bytes });
        Task::stream(downloads)
    }

    /// Takes the library as answering, for tests of the player without one.
    #[doc(hidden)]
    pub fn trust_library(&mut self) {
        self.library_link = LibraryLink::Ready;
    }

    /// Sends a message through the real update loop, for tests and automation.
    pub fn dispatch(&mut self, message: Message) -> Task<Message> {
        // Headless callers expect the state to be on disk when dispatch returns.
        if matches!(message, Message::Tick) {
            if let Some(write) = self.session_write_if_changed() {
                write();
            }
        }
        self.update(message)
    }

    /// Current position in milliseconds (scrub cursor included).
    pub fn position(&self) -> u64 {
        self.position_ms()
    }

    /// Position of the current track in the queue, for tests.
    /// The whole queue, the songs already played included.
    pub fn queued(&self) -> &[Track] {
        &self.queue
    }

    /// Counts the sources that continued the queue: answers carry it.
    pub fn continuation(&self) -> u64 {
        self.station_generation
    }

    pub fn queue_index(&self) -> usize {
        self.queue_index
    }

    /// The track the UI considers current, for tests.
    pub fn now_playing(&self) -> Option<&Track> {
        self.now.as_ref()
    }

    /// The error shown to the user, for tests.
    pub fn error_message(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Transport state, for tests.
    pub fn transport_state(&self) -> Transport {
        self.transport
    }
}

/// Fetches one image without allowing a stalled CDN connection to occupy a worker
/// forever. `url` is the possibly signed HTTP address; `cache_key` is stable
/// across signatures. Failures leave the placeholder in place and are retried
/// on the next explicit load instead of poisoning the cache.
async fn download_artwork(
    client: reqwest::Client,
    dir: PathBuf,
    url: String,
    cache_key: String,
) -> (String, Vec<u8>) {
    // The cover of a local track.
    if let Some(path) = url.strip_prefix("file:") {
        let bytes = tokio::fs::read(path).await.unwrap_or_default();
        return (cache_key, bytes);
    }
    // Spotify covers are for the current session only.
    if spotify::cover_url(&url) {
        let bytes = tokio::time::timeout(ARTWORK_DOWNLOAD_TIMEOUT, async {
            client
                .get(&url)
                .send()
                .await?
                .error_for_status()?
                .bytes()
                .await
        })
        .await
        .ok()
        .and_then(|r| r.ok())
        .map(|bytes| bytes.to_vec())
        .unwrap_or_default();
        return (cache_key, bytes);
    }
    if let Some(bytes) = artwork_disk::read(&dir, &cache_key).await {
        return (cache_key, bytes);
    }
    if url.starts_with(library_cache::DISK_ART) {
        // A snapshot has a disk identity only. A later online request can
        // retry with fresh artwork when this computer has no cached copy.
        return (url, Vec::new());
    }
    // Cache written by older versions used the complete signed URL. Reuse
    // that entry when the session still has the same URL, then migrate it.
    if cache_key != url {
        if let Some(bytes) = artwork_disk::read(&dir, &url).await {
            artwork_disk::write(&dir, &cache_key, &bytes).await;
            return (cache_key, bytes);
        }
    }
    let result = tokio::time::timeout(ARTWORK_DOWNLOAD_TIMEOUT, async {
        let response = client.get(&url).send().await?.error_for_status()?;
        response.bytes().await
    })
    .await;
    let bytes = match result {
        Ok(Ok(bytes)) => bytes.to_vec(),
        Ok(Err(error)) => {
            tracing::debug!(%url, error = %am_core::error_chain(&error), "artwork download failed");
            Vec::new()
        }
        Err(_) => {
            tracing::debug!(%url, "artwork download timed out");
            Vec::new()
        }
    };
    if !bytes.is_empty() {
        artwork_disk::write(&dir, &cache_key, &bytes).await;
    }
    (cache_key, bytes)
}

/// Keep the first row for display, but a heart belongs to every explicit
/// favourite ID, including a cloud song hidden behind a local copy.
fn merge_favourites(
    local: &[Track],
    account: &[Track],
    library: &[Track],
) -> (Vec<Track>, HashSet<String>) {
    if local.is_empty() && account.is_empty() {
        return (Vec::new(), HashSet::new());
    }
    let mut rows = local.to_vec();
    let mut ids = HashSet::with_capacity(local.len() + account.len());
    // Only favourites need an index. The library can be much larger.
    let key = |t: &Track| (t.title.to_lowercase(), t.artist.to_lowercase());
    let mut named: HashMap<_, Vec<&Track>> = HashMap::new();
    for track in local {
        ids.insert(track.id.0.clone());
        named.entry(key(track)).or_default().push(track);
    }
    for track in account {
        if !ids.insert(track.id.0.clone()) {
            continue;
        }
        let candidates = named.entry(key(track)).or_default();
        if !candidates.iter().any(|other| App::same_song(other, track)) {
            candidates.push(track);
            rows.push(track.clone());
        }
    }
    for track in library {
        if !ids.contains(track.id.as_str())
            && named.get(&key(track)).is_some_and(|candidates| {
                candidates.iter().any(|other| App::same_song(other, track))
            })
        {
            ids.insert(track.id.0.clone());
        }
    }
    (rows, ids)
}

/// Merges the two library sources without duplicating a local/cloud twin.
fn merge_library_tracks(local: &[Track], account: &[Track]) -> (Vec<Track>, HashSet<String>) {
    let mut tracks = local.to_vec();
    let mut shared = HashSet::new();
    if account.is_empty() {
        return (tracks, shared);
    }
    // Twins share the id, or title and artist: only those are compared, because
    // every pair of a big library is millions.
    let key = |track: &Track| (track.title.to_lowercase(), track.artist.to_lowercase());
    let mut ids: HashMap<_, _> = local
        .iter()
        .enumerate()
        .map(|(i, t)| (t.id.as_str(), i))
        .collect();
    let mut named: HashMap<(String, String), Vec<usize>> = HashMap::new();
    for (index, track) in local.iter().enumerate() {
        named.entry(key(track)).or_default().push(index);
    }
    for track in account {
        let twins = named.entry(key(track)).or_default();
        // Mark every matching file here. A separate scan through the entire
        // account for each local song stalls the window on large libraries.
        let same_id = ids.get(track.id.as_str());
        if same_id.is_some_and(|&i| i < local.len()) {
            shared.insert(track.id.0.clone());
        }
        let mut known = same_id.is_some();
        for &i in twins.iter() {
            if App::same_song(&tracks[i], track) {
                known = true;
                if i >= local.len() {
                    break;
                }
                shared.insert(tracks[i].id.0.clone());
            }
        }
        if !known {
            twins.push(tracks.len());
            ids.insert(track.id.as_str(), tracks.len());
            tracks.push(track.clone());
        }
    }
    (tracks, shared)
}

/// The albums of this computer and those of the account, by artist and title. An
/// album in both is shown once when this computer has all of its songs.
fn merge_library_albums(
    local: &[Album],
    local_tracks: &[Track],
    account: &[LibraryAlbum],
) -> Vec<Album> {
    let mut held: HashMap<(String, String), u32> = HashMap::new();
    for track in local_tracks {
        let key = (track.artist.to_lowercase(), track.album.to_lowercase());
        *held.entry(key).or_default() += 1;
    }
    let mut albums = local.to_vec();
    for LibraryAlbum { album, .. } in account {
        let key = (album.artist.to_lowercase(), album.title.to_lowercase());
        let here = held.get(&key).copied().unwrap_or_default();
        if here == 0 || album.track_count.is_none_or(|count| here < count) {
            albums.push(album.clone());
        }
    }
    albums.sort_by_cached_key(|album| (album.artist.to_lowercase(), album.title.to_lowercase()));
    albums
}

/// Rounds a float millisecond value into `u64`.
fn f32_to_ms(value: f32) -> u64 {
    value.max(0.0).round() as u64
}

/// A failure only costs the folders: the playlists are all shown anyway.
async fn load_playlist_folders(catalog: &Catalog) -> Option<Folders> {
    catalog
        .library_playlist_folders()
        .await
        .map_err(|error| tracing::warn!(%error, "playlist folders not loaded"))
        .ok()
}

async fn sync_account(
    catalog: Catalog,
    data_dir: PathBuf,
    open_playlist: Option<String>,
    include_pins: bool,
    open_playlist_edit_generation: u64,
) -> Result<AccountSyncSnapshot, String> {
    let playlists = catalog
        .library_playlists(100)
        .await
        .map_err(|e| e.to_string())?;
    // Slow, and each of no use to the others: the pins need a connection of
    // their own to the cloud library, the folders one request each.
    let pins = async {
        if !include_pins {
            // An error leaves the pins as they are (see `apply_account_sync`).
            return Err(String::new());
        }
        match catalog.apple_pins_native(&data_dir).await {
            Ok(pins) => Ok(pins),
            Err(error) => {
                tracing::warn!(%error, "DAAP pin list failed during account sync; using REST fallback");
                match catalog.apple_pins().await {
                    Ok(pins) => Ok(pins),
                    Err(fallback) => Err(format!("{error}; REST fallback: {fallback}")),
                }
            }
        }
    };
    let song_pins = async {
        if !include_pins {
            return None;
        }
        let pins = catalog.pinned_library_songs().await;
        Some(pins.map_err(|error| error.to_string()))
    };
    let open_playlist = async {
        let id = open_playlist?;
        let result = catalog
            .apple_playlist_first_page(&id)
            .await
            .map_err(|e| e.to_string());
        Some(AccountPlaylistSnapshot { id, result })
    };
    let (folders, pins, song_pins, open_playlist) = tokio::join!(
        load_playlist_folders(&catalog),
        pins,
        song_pins,
        open_playlist
    );
    Ok(AccountSyncSnapshot {
        playlists,
        folders,
        pins,
        song_pins,
        open_playlist,
        open_playlist_edit_generation,
    })
}

async fn load_library(catalog: Catalog, db: am_db::Db) -> LibrarySnapshot {
    let tracks = catalog.local_tracks().await.unwrap_or_default();
    let albums = catalog.local_albums().await.unwrap_or_default();
    LibrarySnapshot {
        tracks: tracks.clone(),
        local_tracks: tracks,
        local_albums: albums,
        local_folders: db.folders().await.unwrap_or_default(),
        // The rest is put together when this arrives.
        ..Default::default()
    }
}

/// Starts the rust-glass UI. `services` is shared with the app shell.
pub use links::open_from_outside;

/// Opens the window, on `link` when there is one.
pub fn run(services: Arc<Services>, link: Option<String>) -> Result<(), String> {
    glass::run(services, link)
}

#[cfg(target_os = "android")]
pub use glass::{run_android_ui, start_android_session, AndroidSession};
#[cfg(target_os = "android")]
pub use media_session::android as android_media;

// Accessors used by the glass frontend.
#[allow(dead_code)]
impl App {
    pub(crate) fn screen(&self) -> &Screen {
        &self.screen
    }

    pub(crate) fn library(&self) -> &LibrarySnapshot {
        &self.library
    }

    pub(crate) fn stations(&self) -> &[crate::stations::StationDefinition] {
        &self.stations
    }

    pub(crate) fn is_downloaded(&self, id: &str) -> bool {
        self.download_records.iter().any(|record| {
            record.apple_id == id
                && record.status == am_db::DownloadStatus::Completed
                && std::path::Path::new(&record.path).is_file()
        })
    }

    pub(crate) fn download_removing(&self, id: &str) -> bool {
        self.download_removing.contains(id)
    }

    pub(crate) fn download_pending(&self, id: &str) -> bool {
        self.download_pending.contains(id)
            || self
                .playlist_download
                .as_ref()
                .is_some_and(|state| state.current.as_deref() == Some(id))
    }

    /// Whether a pin operation is still running for this playlist.
    pub(crate) fn pin_operation_pending(&self, id: &str) -> bool {
        self.pin_pending.contains(id)
    }

    pub(crate) fn local_quality_known(&self, id: &str) -> bool {
        self.local_quality.contains_key(id)
    }

    /// The audio badge shown beside a track. A local file is labelled only
    /// after its decoder has measured the actual file; an advertised catalog
    /// badge is never enough for a local row.
    pub(crate) fn audio_badge(&self, track: &Track) -> Option<am_core::AudioBadge> {
        if am_catalog::is_local(&track.id.0) {
            return match self.local_quality.get(&track.id.0) {
                Some(QualityTier::Lossless) => Some(am_core::AudioBadge::Lossless),
                Some(QualityTier::HiResLossless) => Some(am_core::AudioBadge::HiResLossless),
                _ => None,
            };
        }
        track.info.audio.or(match track.tier() {
            QualityTier::Lossless => Some(am_core::AudioBadge::Lossless),
            QualityTier::HiResLossless => Some(am_core::AudioBadge::HiResLossless),
            _ => None,
        })
    }

    /// Queues an animated rust-glass notification.
    pub(crate) fn notify(&mut self, icon: Icon, text: impl Into<String>) {
        self.notifications.push((Some(icon), text.into()));
    }

    /// Shows the last status as a notification, unless one says it already.
    /// What is still going on (it ends in "…") has signs of its own.
    pub(crate) fn announce_status(&mut self) {
        let Some(status) = self.status.take() else {
            return;
        };
        let told = self.notifications.iter().any(|(_, text)| *text == status);
        if !told && !status.ends_with('…') {
            self.notifications.push((None, status));
        }
    }

    /// Without an account the sign-in is on screen: what could not be loaded
    /// behind it for that reason is not worth a notice.
    pub(crate) fn hush_missing_account(&mut self) {
        if self.services.apple.read().is_some() {
            return;
        }
        let reasons = [
            am_catalog::CatalogError::NotConnected.to_string(),
            tr("Apple Music is not connected").to_string(),
        ];
        let expected = |text: &str| reasons.iter().any(|reason| text.contains(reason));
        self.error.take_if(|error| expected(error));
        self.status.take_if(|status| expected(status));
        self.notifications.retain(|(_, text)| !expected(text));
    }

    pub(crate) fn take_notifications(&mut self) -> Vec<Notification> {
        std::mem::take(&mut self.notifications)
    }

    pub(crate) fn notification_count(&self) -> usize {
        self.notifications.len()
    }

    /// Whether a song of this computer is on the account too.
    pub(crate) fn is_shared(&self, id: &str) -> bool {
        self.shared_songs.contains(id)
    }

    /// Whether a song of this computer can be sent to the account.
    pub(crate) fn can_share(&self, id: &str) -> bool {
        am_catalog::is_local(id)
            && self.services.apple.read().is_some()
            && !self.is_shared(id)
            && !matches!(self.uploads.get(id), Some(UploadPhase::Running))
    }

    /// The activity badge a row of `id` shows now, if any.
    pub(crate) fn upload_badge(&self, id: &str) -> Option<widgets::UploadBadge> {
        if self.removal_pending.contains(id) {
            return Some(widgets::UploadBadge::Uploading);
        }
        match self.uploads.get(id)? {
            UploadPhase::Running => Some(widgets::UploadBadge::Uploading),
            UploadPhase::Done(at) => {
                let fresh = at.elapsed() < std::time::Duration::from_secs(5);
                fresh.then_some(widgets::UploadBadge::Done)
            }
        }
    }

    pub(crate) fn results(&self) -> Option<&SearchResults> {
        self.results.as_ref()
    }

    pub(crate) fn detail(&self) -> (&str, &[Track]) {
        (&self.detail_title, &self.detail_tracks)
    }

    pub(crate) fn now(&self) -> Option<&Track> {
        self.now.as_ref()
    }

    pub(crate) fn transport(&self) -> Transport {
        self.transport
    }

    pub(crate) fn position_ms(&self) -> u64 {
        self.scrubbing.map(f32_to_ms).unwrap_or(self.position_ms)
    }

    /// The radio is on instead of a song.
    pub(crate) fn on_radio(&self) -> bool {
        let now = self.now.as_ref();
        now.is_some_and(|track| am_applemusic::radio::is_radio(track.id.as_str()))
    }

    /// What plays has neither a length nor a point to go back to.
    pub(crate) fn on_air(&self) -> bool {
        self.on_radio()
            && self
                .now
                .as_ref()
                .is_some_and(|track| track.album == home::ON_AIR)
    }

    pub(crate) fn duration_ms(&self) -> Option<u64> {
        self.duration_ms
            .or(self.now.as_ref().and_then(|t| t.duration_ms))
    }

    pub(crate) fn volume(&self) -> f32 {
        self.volume
    }

    pub(crate) fn shuffle(&self) -> bool {
        self.shuffle
    }

    pub(crate) fn repeat(&self) -> Repeat {
        self.repeat
    }

    pub(crate) fn appearance(&self) -> Appearance {
        if self.services.config.lock().ui.follow_system_theme {
            Appearance::System
        } else if self.dark {
            Appearance::Dark
        } else {
            Appearance::Light
        }
    }

    /// Picks up a change of the system theme while the app is open.
    fn follow_system_theme(&mut self) {
        if self.theme_checked.elapsed() < THEME_CHECK_INTERVAL {
            return;
        }
        self.theme_checked = Instant::now();
        let mut config = self.services.config.lock();
        if !config.ui.follow_system_theme {
            return;
        }
        if let Some(dark) = system_theme::prefers_dark() {
            self.dark = dark;
            config.ui.dark = dark;
        }
    }

    pub(crate) fn dark(&self) -> bool {
        self.dark
    }

    pub(crate) fn path(&self) -> &PathReport {
        &self.path
    }

    pub(crate) fn devices(&self) -> &[DeviceInfo] {
        &self.devices
    }

    /// Whether the current song has lyrics to show.
    pub(crate) fn lyrics_available(&self) -> bool {
        !self.lyrics_missing
            && self
                .now
                .as_ref()
                .is_some_and(|track| !am_catalog::is_local(track.id.as_str()))
    }

    pub(crate) fn lyrics(&self) -> &[am_applemusic::lyrics::LyricLine] {
        &self.lyrics
    }

    pub(crate) fn can_go_back(&self) -> bool {
        !self.history.is_empty()
    }

    /// The cover of the open album or playlist. Without one of its own, that
    /// of its first song that has one.
    pub(crate) fn page_artwork(&self) -> Option<&Artwork> {
        if let Screen::Playlist(id) = &self.screen {
            if let Some(upload) = self.cover_uploads.get(id) {
                return Some(&upload.preview);
            }
        }
        if let Screen::Artist(name) = &self.screen {
            if let Some(page) = self.artists.pages.get(name) {
                return page.portrait.as_ref();
            }
        }
        if let Screen::DownloadedGroup(id) = &self.screen {
            return self
                .downloaded_group(id)
                .and_then(|(group, _)| group.artwork.as_ref());
        }
        self.detail_artwork
            .as_ref()
            .or_else(|| self.detail_tracks.iter().find_map(|t| t.artwork.as_ref()))
    }

    pub(crate) fn queue(&self) -> &[Track] {
        &self.queue
    }

    /// Tells one connected account from the next; 0 without one.
    fn connected_client(&self) -> usize {
        let client = self.services.apple.read();
        client
            .as_ref()
            .map_or(0, |client| Arc::as_ptr(client) as usize)
    }

    /// The picture of the account, if it has one.
    pub(crate) fn avatar(&self) -> Option<&Artwork> {
        self.profile.as_ref()?.picture.as_ref()
    }

    pub(crate) fn links_for(&self, track: &Track) -> Option<&am_applemusic::client::SongLinks> {
        self.track_links.get(&track.id.0)
    }

    pub(crate) fn search_term(&self) -> &str {
        &self.search
    }

    pub(crate) fn config(&self) -> Config {
        self.services.config.lock().clone()
    }

    pub(crate) fn platform(&self) -> &PlatformInfo {
        &self.services.platform
    }

    pub(crate) fn progress(&self) -> Option<(u64, Option<u64>)> {
        self.progress
    }

    pub(crate) fn account_busy(&self) -> bool {
        self.account_busy
    }

    pub(crate) fn account_note(&self) -> Option<&str> {
        self.account_note.as_deref()
    }

    pub(crate) fn connected(&self) -> bool {
        self.services.apple.read().is_some() && self.services.session.load().is_some()
    }
}

/// Whether an account sync failed because Apple no longer accepts the token.
fn sign_in_expired(error: &str) -> bool {
    ["rejected by Apple: 401", "rejected by Apple: 403"]
        .iter()
        .any(|refusal| error.contains(refusal))
}

/// Builds the sign-in client the way the CLI does: device state, store device, store
/// session fallback, and a developer token as the assertion for the music token.
async fn login_client(
    email: String,
    password: String,
    data_dir: std::path::PathBuf,
    storefront: am_core::Storefront,
    language: String,
) -> Result<am_auth::SignIn, String> {
    let report = am_auth::provision::ensure_device_state(&data_dir)
        .await
        .map_err(sign_in_error::of_the_device)?;
    if report.windows_provisioned || report.store_provisioned {
        tracing::info!(
            windows = report.windows_provisioned,
            store = report.store_provisioned,
            "ADI profiles prepared"
        );
    }
    let device = am_auth::provision::read_device_state(&data_dir.join("auth_device.json"))
        .map_err(|e| e.to_string())?;
    let store_device = am_auth::provision::read_device_state(&data_dir.join("store_device.json"))
        .map_err(|e| e.to_string())?;
    let mut sign_in = am_auth::SignIn::new(email, password)
        .map_err(|e| e.to_string())?
        .with_device(device)
        .with_store_device(store_device);
    let saved = am_applemusic::SessionStore::new(data_dir.join("session.json")).load();
    if let Some(store_session) = saved.and_then(|session| session.store) {
        sign_in = sign_in.with_store_session(store_session);
    }
    let client_config = am_applemusic::ClientConfig {
        storefront,
        language,
        ..Default::default()
    };
    if let Ok(client) = am_applemusic::AppleClient::new(client_config) {
        let _ = client.sign_in().await;
        let assertion = client.credentials().developer_token;
        if !assertion.is_empty() {
            sign_in = sign_in.with_assertion(assertion);
        }
    }
    Ok(sign_in)
}

#[cfg(test)]
mod account_sync_tests {
    use super::*;
    use crate::library_lists::{Items, List};

    pub(super) fn track(id: &str, title: &str, duration_ms: u64) -> Track {
        Track {
            id: am_core::Id::new(id),
            title: title.into(),
            artist: "Artist".into(),
            album: "Album".into(),
            album_id: None,
            artist_id: None,
            artwork: None,
            duration_ms: Some(duration_ms),
            disc_number: None,
            track_number: None,
            qualities: Vec::new(),
            has_lyrics: false,
            is_favourite: false,
            info: Default::default(),
        }
    }

    #[test]
    fn favourite_twins_share_a_heart_even_when_the_library_only_shows_one_copy() {
        let local = track("local:1", "Song", 180_000);
        let cloud = track("42", "SONG", 180_001);
        let duplicate = track("42", "Updated metadata", 180_001);
        let other = track("43", "Other", 190_000);
        let library = [
            local.clone(),
            track("i.own", "Song", 183_000),
            track("i.live", "Song", 183_001),
        ];
        let (rows, ids) = merge_favourites(
            std::slice::from_ref(&local),
            &[cloud, duplicate, other.clone()],
            &library,
        );
        assert_eq!(rows, [local, other]);
        assert_eq!(
            ids,
            ["local:1", "42", "43", "i.own"].map(str::to_owned).into()
        );
        assert_eq!(merge_favourites(&[], &[], &library), Default::default());
    }

    #[test]
    fn cloud_refresh_keeps_the_local_twin_and_adds_new_cloud_rows() {
        let local = track("local:1", "Song", 1_000);
        let cloud_twin = track("i.cloud", "Song", 1_000);
        let new_cloud = track("i.other", "Other", 2_000);
        let (merged, _) = merge_library_tracks(&[local], &[cloud_twin, new_cloud.clone()]);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].id.0, "local:1");
        let only_here = track("local:2", "Mine", 3_000);
        let local = [track("local:1", "Song", 1_000), only_here];
        let (_, shared) = merge_library_tracks(&local, &[track("i.cloud", "Song", 1_000)]);
        assert!(shared.contains("local:1") && shared.len() == 1);
        assert_eq!(merged[1].id, new_cloud.id);
    }

    #[tokio::test]
    async fn favourites_received_first_mark_late_library_rows_and_preserve_partial_answers() {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        let favourites = |tracks, complete| {
            Ok(Items::Favourites(am_catalog::AppleFavourites {
                tracks,
                complete,
            }))
        };
        let song = track("42", "Song", 180_000);
        app.receive(List::Favourites, favourites(vec![song.clone()], true));
        app.receive(
            List::Songs,
            Ok(Items::Songs(vec![track("i.other", "Song", 180_000)])),
        );
        assert!(app.favourite_ids.contains("i.other"));
        let more = track("43", "Other", 180_000);
        app.receive(List::Favourites, favourites(vec![more.clone()], false));
        assert_eq!(app.favourites, [more.clone(), song]);
        assert!(app.favourite_ids.contains("i.other"));
        app.receive(List::Favourites, favourites(vec![more], true));
        assert!(!app.favourite_ids.contains("i.other"));
        assert!(!app.favourite_ids.contains("42"));
        assert!(app.favourite_ids.contains("43"));
        app.services.engine.shutdown();
    }

    #[test]
    fn different_durations_are_not_treated_as_the_same_song() {
        let local = track("local:1", "Song", 1_000);
        let different = track("i.other", "Song", 5_000);
        let (merged, shared) = merge_library_tracks(&[local], std::slice::from_ref(&different));
        assert!(shared.is_empty());
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[1].id, different.id);
    }

    #[test]
    fn shared_files_match_by_id_and_by_name_even_when_the_account_row_is_already_known() {
        let local = [
            track("local:1", "Other", 10_000),
            track("local:2", "Song", 1_000),
            track("local:3", "SONG", 2_000),
        ];
        let account = [
            track("local:1", "Song", 1_000),
            track("i.new", "New", 5_000),
        ];
        let (rows, shared) = merge_library_tracks(&local, &account);
        assert_eq!(rows.len(), 4);
        assert_eq!(shared, local.map(|t| t.id.0).into_iter().collect());
    }

    pub(crate) fn snapshot() -> AccountSyncSnapshot {
        AccountSyncSnapshot {
            folders: None,
            playlists: Vec::new(),
            pins: Ok(Vec::new()),
            song_pins: None,
            open_playlist: None,
            open_playlist_edit_generation: 0,
        }
    }

    fn list(count: u32) -> am_core::Playlist {
        am_core::Playlist {
            id: Id::new("p.test"),
            name: "Playlist".into(),
            description: None,
            artwork: None,
            track_count: Some(count),
            curator: None,
            modified: None,
            library_year: None,
            copyright: None,
            share_id: None,
            editable: true,
        }
    }

    #[tokio::test]
    async fn local_history_can_be_paused_and_details_are_opt_in() {
        let services = crate::glass::preview_tests::services().await;
        let (mut app, _) = App::new(services.clone());
        let song = track("local:1", "First", 10_000);
        assert_eq!(app.history_mode, HistoryMode::Plays);
        for (mode, expected) in [
            (HistoryMode::Off, 0),
            (HistoryMode::Plays, 1),
            (HistoryMode::Detailed, 2),
        ] {
            drop(app.dispatch(Message::SetHistoryMode(mode)));
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            app.record_play(&song, "local".to_owned()).spawn(tx);
            while rx.recv().await.is_some() {}
            assert_eq!(app.db().play_count("track").await.unwrap(), expected);
            assert_eq!(app.session_state().history_mode, mode);
        }
        drop(app.dispatch(Message::SetHistoryMode(HistoryMode::Off)));
        drop(app.reset_settings(crate::preferences::Page::Library));
        assert_eq!(app.history_mode, HistoryMode::Off);
        services.engine.shutdown();
    }

    async fn sync_first_page(app: &mut App, playlist: am_core::Playlist, tracks: Vec<Track>) {
        let mut read = snapshot();
        read.playlists.push(playlist.clone());
        read.open_playlist_edit_generation = app.playlist_edit_generation;
        read.open_playlist = Some(AccountPlaylistSnapshot {
            id: playlist.id.0.clone(),
            result: Ok((playlist, tracks, Some("page-2".into()))),
        });
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        app.apply_account_sync(read).spawn(tx);
        while let Some(msg) = rx.recv().await {
            // Feed the first page through the real dispatcher. The test supplies
            // further pages below instead of making network requests.
            if matches!(msg, Message::PlaylistLoaded { .. }) {
                drop(app.dispatch(msg));
            }
        }
    }

    #[test]
    fn unchanged_playlist_polls_preserve_weak_and_strong_readers() {
        let mut shown = Arc::new(
            (0..1852)
                .map(|i| track(&i.to_string(), "Song", 1000))
                .collect::<Vec<_>>(),
        );
        let mut page = shown[..100].to_vec();
        let observer = Arc::downgrade(&shown);
        assert!(!playlist_prefix_changed(&mut shown, &page));
        assert!(Arc::ptr_eq(&shown, &observer.upgrade().unwrap()));

        let reader = shown.clone();
        assert!(!playlist_prefix_changed(&mut shown, &page));
        assert!(Arc::ptr_eq(&shown, &reader));
        page[99].info.unavailable = true;
        assert!(playlist_prefix_changed(&mut shown, &page));
        page[99] = page[98].clone();
        assert!(playlist_prefix_changed(&mut shown, &page));
        assert!(Arc::ptr_eq(&shown, &reader));
    }

    #[tokio::test]
    async fn rotating_cover_signatures_do_not_download_a_long_playlist_again() {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        let id = "p.test".to_owned();
        app.screen = Screen::Playlist(id.clone());
        app.replace_detail(Some(id.clone()));
        let art = |signature: &str| {
            Some(Artwork {
                url_template: format!(
                    "https://store.blobstore.apple.com/cover?version=1&X-Amz-Signature={signature}"
                ),
                width: None,
                height: None,
            })
        };
        let mut playlist = list(1851);
        playlist.artwork = art("first");
        app.playlists.push(playlist.clone());
        let mut tracks: Vec<_> = (0..1851)
            .map(|i| track(&i.to_string(), "Song", 180_000))
            .collect();
        tracks[0].artwork = art("first");
        drop(app.dispatch(Message::PlaylistLoaded {
            id,
            result: Ok((playlist.clone(), tracks, None)),
        }));
        let generation = app.detail_generation;
        let mut first = app.detail_tracks[..100].to_vec();
        let observer = Arc::downgrade(&app.detail_tracks);
        sync_first_page(&mut app, playlist.clone(), first.clone()).await;
        let reader = observer
            .upgrade()
            .expect("the view still sees the open list");
        assert!(Arc::ptr_eq(&reader, &app.detail_tracks));
        playlist.artwork = art("second");
        first[0].artwork = art("second");
        sync_first_page(&mut app, playlist.clone(), first.clone()).await;
        assert!(app.playlist_refresh.is_none());
        assert_eq!(app.detail_generation, generation);
        assert_eq!(app.detail_artwork, art("second"));
        assert_eq!(app.detail_tracks[0].artwork, art("second"));
        assert_eq!(reader[0].artwork, art("first"));
        assert_eq!(app.playlists[0].artwork, art("second"));
        assert!(!app.account_sync_changed);

        first[0].artwork.as_mut().unwrap().url_template =
            "https://store.blobstore.apple.com/cover?version=2&X-Amz-Signature=third".into();
        sync_first_page(&mut app, playlist, first).await;
        assert!(app.playlist_refresh.is_some());
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn interrupted_background_pages_cannot_overwrite_the_open_list() {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        let id = "p.test".to_string();
        app.screen = Screen::Playlist(id.clone());
        app.replace_detail(Some(id.clone()));
        let old = vec![track("1", "Old", 1_000), track("2", "Keep", 1_000)];
        drop(app.dispatch(Message::PlaylistLoaded {
            id: id.clone(),
            result: Ok((list(2), old.clone(), None)),
        }));
        // A cursor on its own is expected for an unchanged first page.
        sync_first_page(&mut app, list(2), old[..1].to_vec()).await;
        assert!(app.playlist_refresh.is_none());
        for case in ["offline", "loop", "edit", "leave"] {
            let changed = vec![track("3", "New", 1_000)];
            sync_first_page(&mut app, list(2), changed.clone()).await;
            let generation = app.detail_generation;
            assert!(app.playlist_refresh.is_some());
            sync_first_page(&mut app, list(2), changed.clone()).await;
            assert_eq!(generation, app.detail_generation, "only one refresh");
            let result = match case {
                "offline" => Err("offline".into()),
                "loop" => Ok((changed, Some("page-2".into()))),
                "edit" => {
                    app.playlist_edit_generation += 1;
                    Ok((changed, None))
                }
                _ => {
                    drop(app.navigate(Screen::Home));
                    Ok((changed, None))
                }
            };
            drop(app.dispatch(Message::PlaylistPageLoaded {
                generation,
                id: id.clone(),
                result,
            }));
            assert!(app.playlist_refresh.is_none());
            if case == "leave" {
                assert!(app.detail_tracks.is_empty());
            } else {
                assert_eq!(*app.detail_tracks, old);
            }
            assert!(app.error.is_none());
        }
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn a_repeated_link_cannot_restart_a_playlist_or_play_an_incomplete_queue() {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        let id = "p.test".to_string();
        app.screen = Screen::Playlist(id.clone());
        app.replace_detail(Some(id.clone()));
        drop(app.dispatch(Message::PlaylistLoaded {
            id: id.clone(),
            result: Ok((
                list(4),
                vec![track("1", "First", 180_000)],
                Some("a".into()),
            )),
        }));
        app.play_after_load = Some((id.clone(), false));
        let generation = app.detail_generation;
        let load = |link: &str| Message::LoadPlaylistPage {
            generation,
            id: id.clone(),
            next: link.into(),
        };
        for (path, next) in [("a", "b"), ("b", "a")] {
            drop(app.dispatch(load(path)));
            drop(app.dispatch(Message::PlaylistPageLoaded {
                generation,
                id: id.clone(),
                result: Ok((vec![track(path, "Song", 180_000)], Some(next.into()))),
            }));
        }
        drop(app.dispatch(load("a")));
        assert_eq!(app.detail_tracks.len(), 3);
        assert!(!app.detail_loading);
        assert!(app.play_after_load.is_none());
        assert!(app.error.is_some());
        assert!(app.detail_pages.is_empty());
        drop(app.dispatch(Message::PlaylistPageLoaded {
            generation,
            id: id.clone(),
            result: Ok((vec![track("1", "First", 180_000)], None)),
        }));
        assert_eq!(app.detail_tracks.len(), 3);
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn background_refresh_keeps_the_newest_songs_until_the_final_page() {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        let id = "p.test".to_string();
        app.screen = Screen::Playlist(id.clone());
        app.replace_detail(Some(id.clone()));
        let songs: Vec<_> = (1..=1851)
            .map(|i| track(&i.to_string(), "Song", 200_000))
            .collect();
        drop(app.dispatch(Message::PlaylistLoaded {
            id: id.clone(),
            result: Ok((list(1851), songs.clone(), None)),
        }));
        let sort = playlist_view::PlaylistSort {
            descending: true,
            ..Default::default()
        };
        app.set_playlist_sort(id.clone(), sort);
        let first = |app: &App| {
            playlist_view::sorted(&app.detail_tracks, app.playlist_sort(&id))[0]
                .id
                .0
                .clone()
        };
        assert_eq!(first(&app), "1851");
        let mut replacement = list(1851);
        replacement.modified = Some("changed".into());
        sync_first_page(&mut app, replacement.clone(), songs[..100].to_vec()).await;
        assert_eq!(app.detail_tracks.len(), 1851);
        assert_eq!(first(&app), "1851");
        assert!(!app.detail_loading);
        let generation = app.detail_generation;
        let page = |tracks, next| Message::PlaylistPageLoaded {
            generation,
            id: id.clone(),
            result: Ok((tracks, next)),
        };
        drop(app.dispatch(page(songs[100..1000].to_vec(), Some("page-3".into()))));
        assert_eq!(first(&app), "1851");
        assert!(!app.detail_loading);
        let mut last = songs[1000..].to_vec();
        last.last_mut().unwrap().id = Id::new("updated");
        drop(app.dispatch(page(last, None)));
        assert_eq!(app.detail_tracks.len(), 1851);
        assert_eq!(first(&app), "updated");
        assert_eq!(app.detail_playlist.as_ref(), Some(&replacement));
        assert!(!app.detail_loading);
        app.services.engine.shutdown();
    }

    fn album(id: &str, title: &str, added: &str) -> LibraryAlbum {
        let album = Album {
            id: Id::new(id),
            title: title.into(),
            artist: "Artist".into(),
            artwork: None,
            track_count: Some(2),
            release_date: None,
            best_quality: None,
            about: Default::default(),
        };
        LibraryAlbum {
            album,
            added: Some(added.into()),
        }
    }

    #[tokio::test]
    async fn a_loaded_library_can_be_searched_without_rereading_local_files() {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        let song = track("local:1", "Sunset", 10_000);
        app.library.tracks = vec![song.clone()];
        app.search = "album sunset".into();
        app.db().close().await;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        app.dispatch(Message::SearchSubmitted).spawn(tx);
        let reply = rx.recv().await.unwrap();
        assert!(matches!(reply, Message::SearchDone(_, Ok(_))));
        drop(app.dispatch(reply));
        assert_eq!(app.results.as_ref().unwrap().local, [song]);
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn search_follows_the_merged_library_even_when_sync_finishes_late() {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        app.screen = Screen::Search;
        assert!(SyncScope::of(&app.screen).songs);
        let term = "album ete";
        drop(app.submit_search(term));
        drop(app.dispatch(Message::SearchDone(
            term.into(),
            Ok(SearchResults::default()),
        )));
        let matches = |app: &App| app.results.as_ref().unwrap().local.clone();
        assert!(matches(&app).is_empty());

        let cloud = track("i.cloud", "Été", 100_000);
        let other = track("i.other", "Winter", 100_000);
        app.receive(List::Songs, Ok(Items::Songs(vec![other, cloud.clone()])));
        assert_eq!(matches(&app), [cloud]);

        let local = track("local:1", "Été", 100_000);
        let library = LibrarySnapshot {
            local_tracks: vec![local.clone()],
            ..Default::default()
        };
        drop(app.dispatch(Message::LibraryLoaded(Box::new(library))));
        assert_eq!(matches(&app), [local]);
        app.search_state.filter = search::Filter::Local;
        app.forget_account_library();
        drop(app.dispatch(Message::LibraryLoaded(Box::default())));
        assert!(matches(&app).is_empty());
        assert_eq!(app.search_state.filter, search::Filter::All);
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn library_search_survives_catalogue_errors_and_ignores_old_answers() {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        let song = track("i.cloud", "Sunset", 100_000);
        app.library.tracks = vec![song.clone()];
        let term = "artist sunset";
        drop(app.submit_search(term));
        drop(app.dispatch(Message::SearchDone(
            "old".into(),
            Ok(SearchResults::default()),
        )));
        assert!(app.results.is_none());
        drop(app.dispatch(Message::SearchDone(term.into(), Err("offline".into()))));
        assert_eq!(app.error.as_deref(), Some("offline"));
        assert_eq!(
            app.results.as_ref().unwrap().local,
            std::slice::from_ref(&song)
        );

        drop(app.submit_search(term));
        drop(app.dispatch(Message::SearchDone(
            term.into(),
            Ok(SearchResults::default()),
        )));
        assert_eq!(app.results.as_ref().unwrap().local, [song]);
        drop(app.submit_search("missing"));
        drop(app.dispatch(Message::SearchDone("missing".into(), Err("offline".into()))));
        assert!(app.results.is_none() && app.search_state.submitted.is_empty());
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn web_access_waits_for_no_library_service() {
        let folder = tempfile::tempdir().expect("folder");
        let store = am_applemusic::SessionStore::new(folder.path().join("session.json"));
        let mut session = am_applemusic::Session::new("user", "developer");
        session.web_only = true;
        am_platform::secret::use_test_keyring();
        store.save(&session).expect("saved");
        let mut services = crate::glass::preview_tests::services().await;
        Arc::get_mut(&mut services).expect("one owner").session = store;
        let (mut app, _) = App::new(services.clone());
        *services.apple.write() = Some(Arc::new(
            am_applemusic::AppleClient::new(Default::default()).expect("client"),
        ));
        assert_eq!(app.library_link, LibraryLink::Ready);
        assert!(app.start_daap_watch().is_none());
        drop(app.update(Message::RetryLibraryLink));
        assert_eq!(app.library_link, LibraryLink::Ready);

        // An expired token brings back the sign-in.
        let generation = app.account_sync_generation;
        let result = Err("apple music: request rejected by Apple: 401 ".to_string());
        drop(app.update(Message::AccountSyncLoaded { generation, result }));
        assert_eq!(app.library_link, LibraryLink::SignInNeeded);

        drop(app.update(Message::DisconnectAccount));
        assert!(!app.web_only());
        assert_eq!(app.library_link, LibraryLink::Checking);
        services.engine.shutdown();
    }

    #[test]
    fn sign_in_messages_never_print_credentials() {
        for message in [
            Message::LoginPasswordChanged("example-password".to_owned().into()),
            Message::LoginCodeChanged("example-code".to_owned().into()),
            Message::ConnectWeb("example-cookie".to_owned().into()),
        ] {
            assert!(!format!("{message:?}").contains("example-"));
        }
    }

    fn sample_store_session(windows: bool) -> am_auth::store::StoreSession {
        am_auth::store::StoreSession {
            guid: "test-guid".into(),
            dsid: "test-dsid".into(),
            password_token: "test-token".into(),
            storefront: "143441-1,29".into(),
            cookie: None,
            windows,
            pet: None,
            apple_id: None,
        }
    }

    #[tokio::test]
    async fn connect_account_consumes_pending_store_credentials() {
        let services = crate::glass::preview_tests::services().await;
        let (mut app, _) = App::new(services.clone());

        app.cookie_input = "account-a-cookie".into();
        app.pending_store = Some(sample_store_session(false));
        app.pending_store_windows = Some(sample_store_session(true));
        drop(app.update(Message::ConnectAccount));
        assert!(app.pending_store.is_none());
        assert!(app.pending_store_windows.is_none());

        // Even an aborted connect (empty cookie) must not keep stale credentials.
        app.cookie_input.clear();
        app.pending_store = Some(sample_store_session(false));
        app.pending_store_windows = Some(sample_store_session(true));
        drop(app.update(Message::ConnectAccount));
        assert!(app.pending_store.is_none());
        assert!(app.pending_store_windows.is_none());

        services.engine.shutdown();
    }

    #[tokio::test]
    async fn disconnect_account_clears_pending_store_credentials() {
        let folder = tempfile::tempdir().expect("folder");
        let store = am_applemusic::SessionStore::new(folder.path().join("session.json"));
        let mut services = crate::glass::preview_tests::services().await;
        Arc::get_mut(&mut services).expect("one owner").session = store;
        let (mut app, _) = App::new(services.clone());

        app.pending_store = Some(sample_store_session(false));
        app.pending_store_windows = Some(sample_store_session(true));
        drop(app.update(Message::DisconnectAccount));
        assert!(app.pending_store.is_none());
        assert!(app.pending_store_windows.is_none());

        services.engine.shutdown();
    }

    #[tokio::test]
    async fn a_burst_of_refused_syncs_does_not_ask_for_the_sign_in() {
        let services = crate::glass::preview_tests::services().await;
        let (mut app, _) = App::new(services.clone());
        assert!(!app.web_only());
        app.library_link = LibraryLink::Ready;
        let generation = app.account_sync_generation;
        for _ in 0..10 {
            let result = Err("apple music: request rejected by Apple: 403 ".to_string());
            drop(app.update(Message::AccountSyncLoaded { generation, result }));
            assert_eq!(app.library_link, LibraryLink::Ready);
        }
        services.engine.shutdown();
    }

    #[tokio::test]
    async fn the_account_library_fills_songs_artists_and_albums() {
        let services = crate::glass::preview_tests::services().await;
        let (mut app, _) = App::new(services.clone());
        app.screen = Screen::Library;
        let songs = vec![track("i.1", "Song", 1_000)];
        app.receive(List::Songs, Ok(Items::Songs(songs)));
        let albums = vec![
            album("l.old", "A", "2024-01-01T00:00:00Z"),
            album("l.new", "B", "2026-01-01T00:00:00Z"),
        ];
        app.receive(List::Albums, Ok(Items::Albums(albums)));
        assert!(app.account_sync_changed);
        // The files of this computer, read again at every page, take nothing away.
        let local = LibrarySnapshot::default();
        drop(app.update(Message::LibraryLoaded(Box::new(local))));
        let library = &app.library;
        assert_eq!(library.tracks.len(), 1);
        assert_eq!(library.artists[0].name, "Artist");
        let ids = |albums: &[Album]| -> Vec<String> {
            albums.iter().map(|album| album.id.0.clone()).collect()
        };
        assert_eq!(ids(&library.albums), ["l.old", "l.new"]);
        assert_eq!(ids(&library.recent_albums), ["l.new", "l.old"]);
        app.forget_account_library();
        assert!(app.library.albums.is_empty() && app.library.artists.is_empty());
        services.engine.shutdown();
    }

    #[tokio::test]
    async fn a_saved_album_offline_uses_only_its_own_tracks() {
        let services = crate::glass::preview_tests::services().await;
        let (mut app, _) = App::new(services.clone());
        app.screen = Screen::RecentlyAdded;
        let first = album("l.saved", "Album", "2026-01-01");
        let other = album("l.other", "Album", "2025-01-01");
        app.receive(List::Albums, Ok(Items::Albums(vec![first, other])));
        let song = |n: u32, group: &str| Track {
            album_id: Some(Id::new(group)),
            track_number: Some(n),
            ..track(&format!("i.{n}"), "Song", 1000)
        };
        let encore = Track {
            disc_number: Some(2),
            track_number: Some(1),
            ..song(8, "l.saved")
        };
        app.receive(
            List::Songs,
            Ok(Items::Songs(vec![
                encore.clone(),
                // Library additions can arrive in the reverse of album order.
                song(7, "l.saved"),
                song(3, "l.other"),
                song(1, "l.saved"),
                track("i.unknown", "Song", 1000),
            ])),
        );
        let id = app.library.recent_albums[0].id.0.clone();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        app.dispatch(Message::OpenAlbum(id)).spawn(tx);
        while let Some(result) = rx.recv().await {
            drop(app.dispatch(result));
        }
        assert_eq!(
            *app.detail_tracks,
            [song(1, "l.saved"), song(7, "l.saved"), encore]
        );
        assert_eq!(app.detail_album.as_ref().unwrap().track_count, Some(3));
        assert!(!app.detail_loading);
        assert!(app.error.is_none());

        // A fresh empty list or a removed album must not resurrect those rows.
        let album = app.detail_album.clone().unwrap();
        for result in [
            Ok((album, vec![])),
            Err(Arc::new(am_catalog::CatalogError::NotFound("album".into()))),
        ] {
            let id = "l.saved".to_string();
            drop(app.dispatch(Message::OpenAlbum(id.clone())));
            let failed = result.is_err();
            drop(app.dispatch(Message::AlbumLoaded {
                id,
                generation: app.detail_generation,
                result,
            }));
            assert!(app.detail_tracks.is_empty());
            assert_eq!(app.error.is_some(), failed);
        }
        services.engine.shutdown();
    }

    #[test]
    fn an_album_in_both_places_is_shown_once_when_it_is_whole_here() {
        let account = [album("l.1", "Album", "")];
        let here = [Album {
            id: Id::new("local:Album"),
            ..account[0].album.clone()
        }];
        let songs = [
            track("local:1", "One", 1_000),
            track("local:2", "Two", 1_000),
        ];
        assert_eq!(merge_library_albums(&here, &songs, &account).len(), 1);
        assert_eq!(merge_library_albums(&here, &songs[..1], &account).len(), 2);
    }

    #[test]
    fn a_big_library_is_merged_quickly() {
        let songs: Vec<Track> = (0..20_000)
            .map(|n| track(&format!("i.{n}"), &format!("Song {n}"), 1_000))
            .collect();
        let start = std::time::Instant::now();
        assert_eq!(merge_library_tracks(&[], &songs).0.len(), songs.len());
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}

#[cfg(test)]
mod artwork_cache_tests {
    use super::{artwork_cache_key, artwork_disk, download_artwork};

    #[test]
    fn signed_blobstore_urls_share_a_stable_key() {
        let first = "https://store-033.blobstore.apple.com/sq-mq-us-033-000002/f8/93/0e/f8930ef7-8364-7e9f-c3ea-ef142c546bfa/image?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Date=20261220T120000Z&X-Amz-SignedHeaders=host&X-Amz-Expires=300&X-Amz-Credential=first&X-Amz-Signature=one";
        let second = "https://store-033.blobstore.apple.com/sq-mq-us-033-000002/f8/93/0e/f8930ef7-8364-7e9f-c3ea-ef142c546bfa/image?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Date=20261220T120100Z&X-Amz-SignedHeaders=host&X-Amz-Expires=300&X-Amz-Credential=second&X-Amz-Signature=two";
        let key = artwork_cache_key(first);
        assert_eq!(key, artwork_cache_key(second));
        assert!(key.ends_with("/image"), "{key}");
        assert!(!key.contains("X-Amz"), "{key}");
    }

    #[test]
    fn ordinary_urls_and_unsigned_blobstore_urls_are_unchanged() {
        let ordinary = "https://is1-ssl.mzstatic.com/image/thumb/a.jpg/256x256bb.jpg?l=it-IT";
        assert_eq!(artwork_cache_key(ordinary), ordinary);
        let unsigned = "https://store-033.blobstore.apple.com/sq/image?version=2";
        assert_eq!(artwork_cache_key(unsigned), unsigned);
    }

    #[tokio::test]
    async fn old_signed_cache_entry_is_migrated() {
        let dir =
            std::env::temp_dir().join(format!("am-ui-artwork-migration-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("test directory");
        let old_url = "http://127.0.0.1:9/image?X-Amz-Signature=old";
        artwork_disk::write(&dir, old_url, b"cached").await;
        let (key, bytes) = download_artwork(
            reqwest::Client::new(),
            dir.clone(),
            old_url.into(),
            "stable-key".into(),
        )
        .await;
        assert_eq!(key, "stable-key");
        assert_eq!(bytes, b"cached");
        assert_eq!(
            artwork_disk::read(&dir, "stable-key").await,
            Some(b"cached".to_vec())
        );
        std::fs::remove_dir_all(dir).expect("clean up");
    }

    #[tokio::test]
    async fn a_song_that_starts_behind_the_sign_in_is_paused() {
        use am_audio::{Event, Transport};
        let services = crate::glass::preview_tests::services().await;
        let (mut app, _) = crate::App::new(services.clone());
        app.library_link = crate::LibraryLink::SignInNeeded;
        drop(app.apply_engine_event(Event::TransportChanged(Transport::Playing)));
        let limit = std::time::Duration::from_secs(5);
        let paused = Event::TransportChanged(Transport::Paused);
        let events = services.events.lock();
        while events.recv_timeout(limit).expect("the engine pauses") != paused {}
        drop(events);
        services.engine.shutdown();
    }

    #[test]
    fn only_a_library_that_never_answered_or_refuses_closes_the_app() {
        use crate::LibraryLink;
        assert!(!LibraryLink::Checking.blocked() && !LibraryLink::Ready.blocked());
        assert_eq!(
            LibraryLink::Checking.failed(false, false),
            LibraryLink::Unreachable
        );
        assert_eq!(LibraryLink::Ready.failed(false, true), LibraryLink::Ready);
        // Overloaded servers are waited for with the app open, but not forever.
        let mut link = LibraryLink::Checking;
        for _ in 0..crate::LINK_TRIES {
            link = link.failed(false, true);
            assert!(!link.blocked());
        }
        assert_eq!(link.failed(false, true), LibraryLink::Unreachable);
        for link in [LibraryLink::Checking, LibraryLink::Ready] {
            assert_eq!(link.failed(true, false), LibraryLink::SignInNeeded);
            assert!(link.failed(true, false).blocked());
        }
    }

    #[test]
    fn non_signature_blobstore_query_is_retained() {
        let url = "https://store-033.blobstore.apple.com/sq/image?version=2&X-Amz-Date=20261220T120000Z&X-Amz-Signature=abc";
        let key = artwork_cache_key(url);
        assert!(key.contains("version=2"), "{key}");
        assert!(!key.contains("X-Amz"), "{key}");
    }
}
