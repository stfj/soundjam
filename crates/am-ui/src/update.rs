//! Updates from the releases on GitHub.
//!
//! Use GitHub's anonymous releases API for the configured public repository.
//! macOS installs a notarized app bundle. Windows replaces the executable.
//! Other platforms open the GitHub release page.

#[cfg(any(not(target_os = "macos"), test))]
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;
use reqwest::header::{HeaderValue, ETAG, IF_NONE_MATCH};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[cfg(target_os = "macos")]
mod macos;

use crate::lang::{fill, tr};
use crate::{App, Message, Task};

const VERSION: &str = env!("CARGO_PKG_VERSION");
// Opt in only after choosing a trusted "owner/repository" for this build.
// Cargo's repository metadata identifies the source, not an update authority.
const RELEASE_REPOSITORY: Option<&str> = Some("stfj/soundjam");

pub(crate) fn enabled() -> bool {
    RELEASE_REPOSITORY.is_some()
}

pub(crate) fn startup() -> Task<Message> {
    if enabled() {
        Task::done(Message::Update(UpdateMessage::Check { asked: false }))
    } else {
        Task::none()
    }
}
/// How long "later" lasts.
const LATER: Duration = Duration::from_secs(24 * 60 * 60);
/// How often a window left open asks again.
/// GitHub answers 60 questions an hour to one address without a token,
/// and counts also those whose answer is that nothing changed.
const EVERY: Duration = Duration::from_secs(5 * 60);
/// What "later" wrote, in the data folder.
const FILE: &str = "update.json";
/// More lines of changes than these are not read.
const LINES: usize = 200;
/// No program of this app is this large.
const LARGEST: u64 = 300 * 1024 * 1024;

/// Set once the new program is in place: the one to start when this one closes.
static RESTART: parking_lot::Mutex<Option<Installation>> = parking_lot::Mutex::new(None);

#[derive(Debug, Clone)]
pub struct Installation {
    program: PathBuf,
    #[cfg(target_os = "macos")]
    previous: Option<Arc<tempfile::TempDir>>,
}

impl Installation {
    fn new(program: PathBuf) -> Self {
        Self {
            program,
            #[cfg(target_os = "macos")]
            previous: None,
        }
    }
}

/// A release newer than this program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    /// Its page on GitHub.
    pub page: String,
    /// What changed since this program, the latest version first.
    pub(crate) notes: Vec<Note>,
    /// The program for this computer, when it can replace itself.
    asset: Option<Asset>,
}

impl Release {
    #[cfg(test)]
    pub(crate) fn preview(version: &str) -> Self {
        Self {
            version: version.into(),
            page: String::new(),
            notes: vec![],
            asset: None,
        }
    }

    pub(crate) fn action(&self) -> &'static str {
        if !self.installs_itself() {
            tr("Download")
        } else if cfg!(target_os = "macos") {
            tr("Update")
        } else {
            tr("Install Now")
        }
    }

    pub(crate) fn installs_itself(&self) -> bool {
        self.asset.is_some()
    }
}

/// What a release says about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Note {
    pub version: String,
    pub lines: Vec<Line>,
}

/// A line of the description of a release, without the marks of Markdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Line {
    Heading(String),
    Item(String),
    Text(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Asset {
    version: String,
    url: String,
    sha256: String,
    size: u64,
}

#[derive(Debug, Clone)]
pub enum UpdateMessage {
    /// `asked` from the settings: the answer is shown even when it is "no".
    Check {
        asked: bool,
    },
    Checked {
        asked: bool,
        result: Result<(Option<Release>, Option<HeaderValue>), String>,
    },
    Later,
    Install,
    Cancel,
    Progress(u8),
    Downloaded(Result<Installation, String>),
    Restart,
    OpenRelease,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) enum Status {
    #[default]
    Unknown,
    Checking,
    Latest,
    Available(Release),
    Downloading(Release, u8),
    /// The update is installed, but playback continues until the user restarts.
    Installed(String),
    /// The new program is in place and the window has to close.
    Ready,
    Failed(String),
}

#[derive(Default)]
pub(crate) struct Updater {
    pub status: Status,
    /// Whether the question is on screen.
    pub asking: bool,
    pub install_error: Option<String>,
    installed: Option<Installation>,
    checked: Option<Instant>,
    in_flight: bool,
    // Keep the parsed result with its validator, never the full HTTP body.
    cached: Option<(HeaderValue, Option<Release>)>,
    cancel: Arc<AtomicBool>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Postponed {
    version: String,
    until: u64,
}

/// Whether `latest` is a later version than `current`.
fn newer(latest: &str, current: &str) -> bool {
    fn parts(text: &str) -> Option<[u64; 3]> {
        let text = text.trim().trim_start_matches('v');
        let text = text.split(['-', '+']).next()?;
        let mut numbers = text.split('.').map(|part| part.parse::<u64>().ok());
        let out = [
            numbers.next()??,
            numbers.next().unwrap_or(Some(0))?,
            numbers.next().unwrap_or(Some(0))?,
        ];
        numbers.next().is_none().then_some(out)
    }
    matches!((parts(latest), parts(current)), (Some(a), Some(b)) if a > b)
}

/// The name of the program in a release, for the computers that can replace it.
fn asset_name(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("macos", "aarch64") => Some("Soundjam-{version}-macos-arm64.zip"),
        ("macos", "x86_64") => Some("Soundjam-{version}-macos-x64.zip"),
        ("windows", "x86_64") => Some("apple-music-rust-windows-x64.exe"),
        ("windows", "aarch64") => Some("apple-music-rust-windows-arm64.exe"),
        _ => None,
    }
}

#[derive(Deserialize)]
struct ReleaseJson {
    tag_name: String,
    html_url: String,
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<AssetJson>,
}

#[derive(Deserialize)]
struct AssetJson {
    name: String,
    browser_download_url: String,
    size: u64,
    digest: Option<String>,
}

/// Reads GitHub's answer. `None` when there is nothing newer to offer.
fn read_release(
    body: &[u8],
    current: &str,
    wanted: Option<&str>,
) -> Result<Option<Release>, String> {
    let release: ReleaseJson = serde_json::from_slice(body).map_err(|e| e.to_string())?;
    if release.draft || release.prerelease || !newer(&release.tag_name, current) {
        return Ok(None);
    }
    let Some(repo) = RELEASE_REPOSITORY else {
        return Ok(None);
    };
    let base = format!("https://github.com/{repo}/releases");
    let tag = &release.tag_name;
    if !tag
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b".-+_".contains(&b))
        || release.html_url != format!("{base}/tag/{tag}")
    {
        return Err("Unexpected GitHub release link.".into());
    }
    let version = release.tag_name.trim_start_matches('v').to_string();
    let asset = match wanted {
        None => None,
        // A release still being filled has no program for this computer yet.
        Some(wanted) => {
            let wanted = wanted.replace("{version}", &version);
            let Some(found) = release.assets.into_iter().find(|a| a.name == wanted) else {
                return Ok(None);
            };
            // Without a digest the file can't be checked: the page is offered.
            found
                .digest
                .as_deref()
                .and_then(|d| d.strip_prefix("sha256:"))
                .filter(|digest| {
                    digest.len() == 64
                        && digest.bytes().all(|b| b.is_ascii_hexdigit())
                        && (1..=LARGEST).contains(&found.size)
                        && found.browser_download_url == format!("{base}/download/{tag}/{wanted}")
                })
                .map(|sha256| Asset {
                    version: version.clone(),
                    url: found.browser_download_url.clone(),
                    sha256: sha256.to_ascii_lowercase(),
                    size: found.size,
                })
        }
    };
    let lines = note_lines(release.body.as_deref().unwrap_or_default());
    let notes = vec![Note {
        version: version.clone(),
        lines,
    }];
    Ok(Some(Release {
        version,
        page: release.html_url,
        notes: notes.into_iter().filter(|n| !n.lines.is_empty()).collect(),
        asset,
    }))
}

/// `text` without bold, code and the addresses of links.
fn plain(text: &str) -> String {
    let mut text = text.replace("**", "").replace('`', "");
    // What GitHub writes after each change when it makes the notes itself.
    if let Some(at) = text.rfind(" by @") {
        if text[at..].contains(" in https://") {
            text.truncate(at);
        }
    }
    let mut out = String::new();
    let mut rest = text.as_str();
    while let Some((before, after)) = rest.split_once('[') {
        out.push_str(before);
        let link = after.split_once("](").and_then(|(label, after)| {
            let (_, after) = after.split_once(')')?;
            (!label.contains('[')).then_some((label, after))
        });
        match link {
            Some((label, after)) => {
                out.push_str(label);
                rest = after;
            }
            None => {
                out.push('[');
                rest = after;
            }
        }
    }
    out + rest
}

/// The description of a release as lines to draw.
fn note_lines(body: &str) -> Vec<Line> {
    // Comments are not shown on GitHub either.
    let mut visible = String::new();
    let mut rest = body;
    while let Some((before, after)) = rest.split_once("<!--") {
        visible.push_str(before);
        rest = after.split_once("-->").map_or("", |(_, after)| after);
    }
    visible.push_str(rest);
    visible
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.starts_with("**Full Changelog**") {
                return None;
            }
            let item = ["- ", "* ", "+ "]
                .iter()
                .find_map(|mark| line.strip_prefix(mark));
            let line = if line.starts_with('#') {
                Line::Heading(plain(line.trim_start_matches('#').trim()))
            } else if let Some(item) = item {
                Line::Item(plain(item.trim()))
            } else {
                Line::Text(plain(line))
            };
            let (Line::Heading(text) | Line::Item(text) | Line::Text(text)) = &line;
            (!text.is_empty() && text != "What's Changed").then_some(line)
        })
        .take(LINES)
        .collect()
}

/// The notes of every release after `current` and up to `latest`, from GitHub's
/// list of releases: someone who skipped a few reads what they all changed.
fn read_notes(body: &[u8], current: &str, latest: &str) -> Result<Vec<Note>, String> {
    let releases: Vec<ReleaseJson> = serde_json::from_slice(body).map_err(|e| e.to_string())?;
    let mut notes: Vec<Note> = releases
        .into_iter()
        .filter(|r| !r.draft && !r.prerelease)
        .filter(|r| newer(&r.tag_name, current) && !newer(&r.tag_name, latest))
        .map(|r| Note {
            version: r.tag_name.trim_start_matches('v').to_string(),
            lines: note_lines(r.body.as_deref().unwrap_or_default()),
        })
        .filter(|n| !n.lines.is_empty())
        .collect();
    notes.sort_by(|a, b| {
        if newer(&a.version, &b.version) {
            std::cmp::Ordering::Less
        } else if newer(&b.version, &a.version) {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        }
    });
    Ok(notes)
}

fn client(redirect: reqwest::redirect::Policy) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(concat!("Soundjam/", env!("CARGO_PKG_VERSION")))
        .redirect(redirect)
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
        .https_only(true)
        .build()
        .map_err(|e| e.to_string())
}

async fn ask(
    client: &reqwest::Client,
    url: String,
    etag: Option<&HeaderValue>,
) -> Result<reqwest::Response, String> {
    let mut request = client
        .get(url)
        .header("Accept", "application/vnd.github+json");
    if let Some(tag) = etag {
        request = request.header(IF_NONE_MATCH, tag);
    }
    request.send().await.map_err(|e| e.to_string())
}

async fn check(
    client: &reqwest::Client,
    base: &str,
    previous: Option<(HeaderValue, Option<Release>)>,
) -> Result<(Option<Release>, Option<HeaderValue>), String> {
    let response = ask(
        client,
        format!("{base}/latest"),
        previous.as_ref().map(|(tag, _)| tag),
    )
    .await?;
    if response.status() == reqwest::StatusCode::NOT_MODIFIED {
        return previous
            .map(|(tag, release)| (release, Some(tag)))
            .ok_or_else(|| tr("no public release was found").to_string());
    }
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        // GitHub also returns 404 for inaccessible repositories. Confirm that
        // the release list is readable before reporting an empty channel.
        let list = ask(client, format!("{base}?per_page=1"), None).await?;
        let body = list
            .error_for_status()
            .map_err(|e| e.to_string())?
            .bytes()
            .await
            .map_err(|e| e.to_string())?;
        let releases: Vec<ReleaseJson> =
            serde_json::from_slice(&body).map_err(|e| e.to_string())?;
        if releases.iter().all(|r| r.draft || r.prerelease) {
            return Ok((None, None));
        }
        return Err(tr("no public release was found").to_string());
    }
    let response = response.error_for_status().map_err(|e| e.to_string())?;
    let tag = response.headers().get(ETAG).cloned();
    let body = response.bytes().await.map_err(|e| e.to_string())?;
    let wanted = asset_name(std::env::consts::OS, std::env::consts::ARCH);
    let Some(mut release) = read_release(&body, VERSION, wanted)? else {
        return Ok((None, tag));
    };
    let notes = async {
        let list = ask(client, format!("{base}?per_page=30"), None).await?;
        let body = list
            .error_for_status()
            .map_err(|e| e.to_string())?
            .bytes()
            .await
            .map_err(|e| e.to_string())?;
        read_notes(&body, VERSION, &release.version)
    }
    .await;
    let tag = match notes {
        Ok(notes) => {
            release.notes = notes;
            tag
        }
        Err(error) => {
            // Leave the validator out so missing notes can be retried.
            tracing::info!(%error, "earlier release notes not read");
            None
        }
    };
    #[cfg(target_os = "macos")]
    if release.installs_itself() {
        // The public page also serves browsers and older apps that need a ZIP.
        for note in &mut release.notes {
            note.lines.retain(
                |line| !matches!(line, Line::Text(text) if text.starts_with("Download Soundjam ")),
            );
            if let Some(at) = note
                .lines
                .iter()
                .position(|line| matches!(line, Line::Heading(text) if text == "Install on Mac"))
            {
                note.lines.truncate(at);
            }
        }
    }
    Ok((Some(release), tag))
}

/// `program` with `.ending` after its whole name.
#[cfg(any(not(target_os = "macos"), test))]
fn beside(program: &Path, ending: &str) -> PathBuf {
    let mut name = OsString::from(program.as_os_str());
    name.push(".");
    name.push(ending);
    name.into()
}

/// Puts `new` where `program` is. Windows doesn't let a running program be written
/// over, but lets it be renamed: it stays as `.old` until the next start. When the
/// new file can't take its place, the old one goes back.
#[cfg(any(not(target_os = "macos"), test))]
fn replace(program: &Path, new: &Path) -> std::io::Result<()> {
    let old = beside(program, "old");
    let _ = std::fs::remove_file(&old);
    std::fs::rename(program, &old)?;
    if let Err(error) = std::fs::rename(new, program) {
        std::fs::rename(&old, program)?;
        return Err(error);
    }
    Ok(())
}

/// Downloads the program beside this one, checks it and puts it in its place.
#[cfg(not(target_os = "macos"))]
async fn install(
    asset: Asset,
    program: PathBuf,
    cancel: Arc<AtomicBool>,
    progress: tokio::sync::mpsc::UnboundedSender<UpdateMessage>,
) -> Result<Installation, String> {
    let new = beside(&program, "new");
    let http = client(reqwest::redirect::Policy::limited(5))?;
    let result = download(&http, &asset, &new, &cancel, &progress).await;
    let result = if result.is_ok() {
        let (program, new) = (program.clone(), new.clone());
        tokio::task::spawn_blocking(move || {
            if cancel.load(Ordering::Relaxed) {
                return Err(String::new());
            }
            replace(&program, &new).map_err(|e| e.to_string())
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()))
    } else {
        result
    };
    if result.is_err() {
        let _ = tokio::fs::remove_file(&new).await;
    }
    result.map(|()| Installation::new(program))
}

async fn download(
    http: &reqwest::Client,
    asset: &Asset,
    to: &Path,
    cancel: &AtomicBool,
    progress: &tokio::sync::mpsc::UnboundedSender<UpdateMessage>,
) -> Result<(), String> {
    use tokio::io::{AsyncWriteExt, BufWriter};
    let cannot_write =
        |e: std::io::Error| fill("the app’s folder can’t be written to ({0})", &[&e]);
    // First, so that a folder that can't be written to is said at once.
    let file = tokio::fs::File::create(to).await.map_err(cannot_write)?;
    let mut file = BufWriter::with_capacity(64 * 1024, file);
    let response = http
        .get(&asset.url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| e.to_string())?;
    let mut body = response.bytes_stream();
    let mut hash = Sha256::new();
    let (mut got, mut shown) = (0u64, 0u8);
    while let Some(chunk) = body.next().await {
        if cancel.load(Ordering::Relaxed) {
            return Err(String::new());
        }
        let chunk = chunk.map_err(|e| e.to_string())?;
        got += chunk.len() as u64;
        if got > asset.size {
            break;
        }
        hash.update(&chunk);
        file.write_all(&chunk).await.map_err(cannot_write)?;
        let percent = (got * 100 / asset.size.max(1)) as u8;
        if percent != shown {
            shown = percent;
            let _ = progress.send(UpdateMessage::Progress(percent));
        }
    }
    file.flush().await.map_err(cannot_write)?;
    file.get_ref().sync_all().await.map_err(cannot_write)?;
    let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if got != asset.size || digest != asset.sha256 {
        return Err(tr("the downloaded file is damaged").to_string());
    }
    // A cancel that arrived with the last piece still counts.
    if cancel.load(Ordering::Relaxed) {
        return Err(String::new());
    }
    Ok(())
}

fn installing(asset: Asset, program: PathBuf, cancel: Arc<AtomicBool>) -> Task<Message> {
    // Nothing starts until the task runs on the runtime.
    let messages = futures_util::stream::once(async move {
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            #[cfg(target_os = "macos")]
            let result =
                macos::install(VERSION.to_owned(), asset, program, cancel, sender.clone()).await;
            #[cfg(not(target_os = "macos"))]
            let result = install(asset, program, cancel, sender.clone()).await;
            let _ = sender.send(UpdateMessage::Downloaded(result));
        });
        futures_util::stream::unfold(receiver, |mut receiver| async move {
            let message = receiver.recv().await?;
            Some((Message::Update(message), receiver))
        })
    });
    Task::stream(messages.flatten())
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Whether the user put this version off, and the time isn't over.
fn postponed(folder: &Path, version: &str, now: u64) -> bool {
    std::fs::read(folder.join(FILE))
        .ok()
        .and_then(|body| serde_json::from_slice::<Postponed>(&body).ok())
        // A clock moved back doesn't silence the question for good.
        .is_some_and(|p| p.version == version && now < p.until && p.until - now <= LATER.as_secs())
}

fn postpone(folder: &Path, version: &str, now: u64) -> std::io::Result<()> {
    let until = now + LATER.as_secs();
    let version = version.to_string();
    let body = serde_json::to_vec(&Postponed { version, until })?;
    std::fs::write(folder.join(FILE), body)
}

/// Removes what the last update left beside the program.
pub fn clean_up() {
    #[cfg(windows)]
    {
        if !enabled() {
            return;
        }
        let Ok(program) = std::env::current_exe() else {
            return;
        };
        for ending in ["old", "new"] {
            let _ = std::fs::remove_file(beside(&program, ending));
        }
    }
}

/// Called only after playback has shut down and the instance lock is released.
pub fn restart_after_exit() {
    let Some(install) = RESTART.lock().take() else {
        return;
    };
    let start = || std::process::Command::new(&install.program).spawn();
    if let Err(error) = start() {
        tracing::error!(%error, "the new version can't be started");
        #[cfg(target_os = "macos")]
        if install.previous.is_some() {
            if let Err(error) = macos::rollback(&install).and_then(|()| start()) {
                tracing::error!(%error, "cannot restore and restart the previous app");
            }
        }
    }
}

impl Updater {
    fn due_at(&self, now: Instant) -> bool {
        self.checked
            .is_some_and(|at| now.saturating_duration_since(at) >= EVERY)
            && !self.in_flight
            && !self.asking
            && !matches!(
                self.status,
                Status::Checking | Status::Downloading(..) | Status::Installed(_) | Status::Ready
            )
    }
}

impl App {
    /// Closes the window so that `program` starts in its place.
    pub(crate) fn restart_into(&mut self, program: PathBuf) {
        *RESTART.lock() = Some(Installation::new(program));
        self.updater.status = Status::Ready;
    }

    /// Keeps the question about the offered version away for a day.
    fn put_off_update(&self) {
        if let Status::Available(release) | Status::Downloading(release, _) = &self.updater.status {
            let folder = &self.services.paths.data_dir;
            if let Err(error) = postpone(folder, &release.version, now()) {
                tracing::warn!(%error, "the reminder can't be saved");
            }
        }
    }

    /// Asks again in a window left open. Not while the question is on screen:
    /// it stays as it is until it is answered.
    pub(crate) fn update_due(&self) -> bool {
        enabled() && self.updater.due_at(Instant::now())
    }

    pub(crate) fn update_updater(&mut self, message: UpdateMessage) -> Task<Message> {
        // Gate manual checks, late replies and installs as well as the timer.
        let Some(repository) = RELEASE_REPOSITORY else {
            return Task::none();
        };
        match message {
            UpdateMessage::Check { asked } => {
                if matches!(
                    self.updater.status,
                    Status::Checking
                        | Status::Downloading(..)
                        | Status::Installed(_)
                        | Status::Ready
                ) {
                    return Task::none();
                }
                // A manual check can join an automatic check, including its errors.
                if asked {
                    self.updater.status = Status::Checking;
                }
                if self.updater.in_flight {
                    return Task::none();
                }
                self.updater.checked = Some(Instant::now());
                self.updater.in_flight = true;
                let cached = self.updater.cached.take();
                let request = async move {
                    let base = format!("https://api.github.com/repos/{repository}/releases");
                    let http = client(reqwest::redirect::Policy::none())?;
                    check(&http, &base, cached).await
                };
                return Task::perform(request, move |result| {
                    Message::Update(UpdateMessage::Checked { asked, result })
                });
            }
            UpdateMessage::Checked { asked, result } => {
                self.updater.in_flight = false;
                let asked = asked || matches!(self.updater.status, Status::Checking);
                let result = result.map(|(release, tag)| {
                    self.updater.cached = tag.map(|tag| (tag, release.clone()));
                    release
                });
                // A download started while the answer was on its way.
                if matches!(
                    self.updater.status,
                    Status::Downloading(..) | Status::Installed(_) | Status::Ready
                ) {
                    return Task::none();
                }
                // A silent check that finds nothing, or fails, doesn't take
                // away a version already offered: the next release may still be
                // getting its files.
                let offered = matches!(self.updater.status, Status::Available(_));
                match result {
                    Ok(Some(release)) => {
                        let folder = &self.services.paths.data_dir;
                        self.updater.install_error = None;
                        self.updater.asking = asked || !postponed(folder, &release.version, now());
                        self.updater.status = Status::Available(release);
                    }
                    Ok(None) if asked || !offered => self.updater.status = Status::Latest,
                    Ok(None) => {}
                    Err(error) => {
                        tracing::info!(%error, "updates not checked");
                        if asked {
                            self.updater.status =
                                Status::Failed(fill("Can’t check for updates: {0}", &[&error]));
                        } else if !offered {
                            self.updater.status = Status::Failed(String::new());
                        }
                    }
                }
            }
            UpdateMessage::Later => {
                self.updater.asking = false;
                self.put_off_update();
            }
            UpdateMessage::Install => {
                let Status::Available(release) = self.updater.status.clone() else {
                    return Task::none();
                };
                let program = std::env::current_exe();
                let (Some(asset), Ok(program)) = (release.asset.clone(), program) else {
                    self.updater.asking = false;
                    // Keep the next automatic check from asking again.
                    self.put_off_update();
                    return self.open_link(&release.page);
                };
                self.updater.install_error = None;
                self.updater.asking = true;
                self.updater.cancel = Arc::default();
                self.updater.status = Status::Downloading(release, 0);
                return installing(asset, program, self.updater.cancel.clone());
            }
            UpdateMessage::OpenRelease => {
                if let Status::Available(release) = &self.updater.status {
                    let page = release.page.clone();
                    self.updater.asking = false;
                    self.put_off_update();
                    return self.open_link(&page);
                }
            }
            UpdateMessage::Restart => {
                if let Some(installation) = self.updater.installed.take() {
                    *RESTART.lock() = Some(installation);
                    self.updater.asking = false;
                    self.updater.status = Status::Ready;
                }
            }
            UpdateMessage::Cancel => {
                if !matches!(self.updater.status, Status::Downloading(..)) {
                    return Task::none();
                }
                self.updater.cancel.store(true, Ordering::Relaxed);
                self.updater.asking = false;
                self.put_off_update();
            }
            UpdateMessage::Progress(percent) => {
                if let Status::Downloading(_, shown) = &mut self.updater.status {
                    *shown = percent;
                }
            }
            UpdateMessage::Downloaded(result) => {
                let Status::Downloading(release, _) = self.updater.status.clone() else {
                    return Task::none();
                };
                self.updater.asking = false;
                match result {
                    Ok(installation) if cfg!(target_os = "macos") => {
                        self.updater.installed = Some(installation);
                        self.updater.asking = true;
                        self.updater.status = Status::Installed(release.version);
                    }
                    Ok(installation) => {
                        *RESTART.lock() = Some(installation);
                        self.updater.status = Status::Ready;
                    }
                    // Stopped by the user: the release is still there.
                    Err(error) if error.is_empty() => {
                        self.updater.status = Status::Available(release);
                    }
                    Err(error) => {
                        tracing::warn!(%error, "update not installed");
                        self.updater.install_error =
                            Some(fill("Update not installed: {0}", &[&error]));
                        self.updater.asking = true;
                        self.updater.status = Status::Available(release);
                        self.put_off_update();
                    }
                }
            }
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn startup_timer_and_settings_check_soundjam_releases() {
        assert_eq!(RELEASE_REPOSITORY, Some("stfj/soundjam"));
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        startup().spawn(tx);
        let message = rx.recv().await.unwrap();
        assert!(matches!(
            message,
            Message::Update(UpdateMessage::Check { asked: false })
        ));
        // Inspect the scheduled check without starting a real network request.
        drop(app.dispatch(message));
        assert!(app.updater.in_flight);
        assert!(app.updater.checked.is_some());
        drop(app.update_updater(UpdateMessage::Check { asked: true }));
        assert_eq!(app.updater.status, Status::Checking);
        drop(app.update_updater(UpdateMessage::Checked {
            asked: false,
            result: Ok((None, None)),
        }));
        assert_eq!(app.updater.status, Status::Latest);
        assert!(!app.updater.asking);
        app.updater.checked = Some(Instant::now() - EVERY);
        assert!(app.update_due());
        let release = read_release(&release("v99.0.0", "null"), VERSION, None)
            .unwrap()
            .unwrap();
        drop(app.update_updater(UpdateMessage::Checked {
            asked: false,
            result: Ok((Some(release.clone()), None)),
        }));
        assert_eq!(app.updater.status, Status::Available(release));
        assert!(app.updater.asking);
        assert!(!app.update_due());
        app.services.engine.shutdown();
    }

    #[test]
    fn an_open_window_waits_five_minutes_between_checks() {
        let now = Instant::now();
        let mut updater = Updater::default();
        assert!(!updater.due_at(now));
        updater.checked = Some(now);
        let next = now + Duration::from_secs(300);
        assert!(!updater.due_at(next - Duration::from_secs(1)));
        assert!(updater.due_at(next));
        updater.in_flight = true;
        assert!(!updater.due_at(next));
        updater.in_flight = false;
        updater.asking = true;
        assert!(!updater.due_at(next));
    }

    fn local_client() -> reqwest::Client {
        reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap()
    }

    async fn replies(
        responses: Vec<(&'static str, String)>,
    ) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let handle = tokio::spawn(async move {
            let mut requests = vec![];
            for (status, body) in responses {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut lines = BufReader::new(&mut socket).lines();
                let mut headers = String::new();
                while let Some(line) = lines.next_line().await.unwrap() {
                    if line.is_empty() {
                        break;
                    }
                    headers.push_str(&line.to_lowercase());
                    headers.push('\n');
                }
                requests.push(headers);
                let response = format!("HTTP/1.1 {status}\r\nConnection: close\r\nETag: \"one\"\r\nContent-Length: {}\r\n\r\n{body}", body.len());
                socket.write_all(response.as_bytes()).await.unwrap();
            }
            requests
        });
        (url, handle)
    }

    #[tokio::test]
    async fn public_repo_without_releases_is_distinct_from_an_unreadable_repo() {
        let http = local_client();
        let (base, server) = replies(vec![
            ("404 Not Found", String::new()),
            ("200 OK", "[]".into()),
            ("404 Not Found", String::new()),
            ("404 Not Found", String::new()),
        ])
        .await;
        assert_eq!(check(&http, &base, None).await.unwrap(), (None, None));
        assert!(check(&http, &base, None).await.is_err());
        let requests = server.await.unwrap();
        assert!(requests.iter().all(|req| !req.contains("authorization:")));
    }

    #[tokio::test]
    #[ignore = "Requires the public GitHub API"]
    async fn check_public_github_releases() {
        let base = format!(
            "https://api.github.com/repos/{}/releases",
            RELEASE_REPOSITORY.unwrap()
        );
        let http = client(reqwest::redirect::Policy::none()).unwrap();
        check(&http, &base, None)
            .await
            .expect("Read Soundjam releases");
    }

    #[tokio::test]
    async fn an_unchanged_release_reuses_the_notes_without_a_second_list() {
        let http = local_client();
        let latest = String::from_utf8(release("v99.0.0", "null")).unwrap();
        let list = format!(
            "[{}]",
            latest.replace("\"assets\":", "\"body\":\"Notes\",\"assets\":")
        );
        let (url, server) = replies(vec![
            ("200 OK", latest),
            ("200 OK", list),
            ("304 Not Modified", String::new()),
        ])
        .await;
        let (found, tag) = check(&http, &url, None).await.unwrap();
        assert_eq!(found.as_ref().unwrap().notes.len(), 1);
        let previous = Some((tag.clone().unwrap(), found.clone()));
        assert_eq!(check(&http, &url, previous).await.unwrap(), (found, tag));
        let requests = server.await.unwrap();
        assert!(requests[0].starts_with("get /latest "));
        assert!(!requests[0].contains("if-none-match:"));
        assert!(requests[1].starts_with("get /?per_page=30 "));
        assert!(requests[2].contains("if-none-match: \"one\""));
    }

    #[tokio::test]
    async fn a_failed_notes_request_is_retried_and_a_stray_304_is_rejected() {
        let http = local_client();
        let latest = String::from_utf8(release("v99.0.0", "null")).unwrap();
        let (url, server) = replies(vec![
            ("200 OK", latest),
            ("503 Unavailable", String::new()),
            ("304 Not Modified", String::new()),
        ])
        .await;
        let (found, tag) = check(&http, &url, None).await.unwrap();
        assert!(found.is_some() && tag.is_none());
        assert!(check(&http, &url, None).await.is_err());
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_buffered_download_still_checks_size_digest_and_cancellation() {
        let body = "a".repeat(70_000);
        let http = local_client();
        let (url, server) = replies(vec![("200 OK", body.clone()); 4]).await;
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("download");
        let mut asset = Asset {
            version: "1.0.0".into(),
            url,
            size: body.len() as u64,
            sha256: format!("{:x}", Sha256::digest(body.as_bytes())),
        };
        let (send, mut recv) = tokio::sync::mpsc::unbounded_channel();
        let cancel = AtomicBool::new(false);
        download(&http, &asset, &path, &cancel, &send)
            .await
            .unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
        assert!(std::iter::from_fn(|| recv.try_recv().ok())
            .any(|m| matches!(m, UpdateMessage::Progress(100))));
        asset.size -= 1;
        assert!(download(&http, &asset, &path, &cancel, &send)
            .await
            .is_err());
        asset.size += 1;
        asset.sha256.clear();
        assert!(download(&http, &asset, &path, &cancel, &send)
            .await
            .is_err());
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(
            download(&http, &asset, &path, &cancel, &send).await,
            Err(String::new())
        );
        server.await.unwrap();
    }

    #[test]
    fn only_a_later_version_is_newer() {
        assert!(newer("v0.1.5", "0.1.4"));
        assert!(newer("v0.2.0", "0.1.9"));
        assert!(newer("0.10.0", "0.9.0"));
        assert!(newer("v0.1.10", "0.1.9"));
        assert!(!newer("v0.1.4", "0.1.4"));
        assert!(!newer("v0.1.3", "0.1.4"));
        assert!(!newer("nightly", "0.1.4"));
    }

    fn release(tag: &str, digest: &str) -> Vec<u8> {
        format!(
            r#"{{"tag_name":"{tag}","html_url":"https://github.com/stfj/soundjam/releases/tag/{tag}",
            "assets":[{{"name":"Soundjam-{version}-macos-arm64.zip","size":3,
            "browser_download_url":"https://github.com/stfj/soundjam/releases/download/{tag}/Soundjam-{version}-macos-arm64.zip","digest":{digest}}},
            {{"name":"apple-music-rust-windows-x64.exe","size":3,
            "browser_download_url":"https://github.com/stfj/soundjam/releases/download/{tag}/apple-music-rust-windows-x64.exe","digest":{digest}}}]}}"#, version=tag.trim_start_matches('v')
        )
        .into_bytes()
    }

    #[test]
    fn a_release_is_read() {
        let windows = asset_name("windows", "x86_64");
        let body = release("v0.2.0", &format!(r#""sha256:{}""#, "ABCD".repeat(16)));
        let found = read_release(&body, "0.1.4", windows).unwrap().unwrap();
        assert_eq!(found.version, "0.2.0");
        assert_eq!(found.asset.unwrap().sha256, "abcd".repeat(16));

        // Without a digest, or on Linux, the page is offered instead.
        let body = release("v0.2.0", "null");
        let found = read_release(&body, "0.1.4", windows).unwrap().unwrap();
        assert!(!found.installs_itself());
        let found = read_release(&body, "0.1.4", None).unwrap().unwrap();
        assert!(!found.installs_itself());

        // Nothing newer, or no program for this computer yet.
        assert_eq!(read_release(&body, "0.2.0", windows).unwrap(), None);
        let arm = asset_name("windows", "aarch64");
        assert_eq!(read_release(&body, "0.1.4", arm).unwrap(), None);
    }

    #[test]
    fn mac_chooses_the_exact_versioned_archive_and_requires_a_digest() {
        let mac = asset_name("macos", "aarch64");
        let body = release("0.2.15", &format!(r#""sha256:{}""#, "ABCD".repeat(16)));
        let offer = |bytes: &[u8]| read_release(bytes, "0.2.14", mac).unwrap().unwrap();
        let asset = offer(&body).asset.unwrap();
        assert_eq!(asset.version, "0.2.15");
        assert!(asset
            .url
            .ends_with("/0.2.15/Soundjam-0.2.15-macos-arm64.zip"));
        assert!(read_release(&body, "0.2.14", asset_name("macos", "x86_64"))
            .unwrap()
            .is_none());
        for digest in ["null", r#""sha256:1234""#, r#""sha512:abcd""#] {
            assert!(!offer(&release("0.2.15", digest)).installs_itself());
        }
        let mut json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        json["assets"][0]["browser_download_url"] = "https://example.org/untrusted.zip".into();
        assert!(!offer(&serde_json::to_vec(&json).unwrap()).installs_itself());
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn installing_does_not_interrupt_playback_or_restart_until_asked() {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        let release = read_release(&release("v99.0.0", "null"), VERSION, None)
            .unwrap()
            .unwrap();
        app.updater.status = Status::Downloading(release.clone(), 0);
        drop(app.update_updater(UpdateMessage::Progress(46)));
        assert_eq!(app.updater.status, Status::Downloading(release.clone(), 46));
        drop(app.update_updater(UpdateMessage::Downloaded(Err("invalid signature".into()))));
        assert!(app.updater.asking);
        assert!(app
            .updater
            .install_error
            .as_ref()
            .unwrap()
            .contains("invalid signature"));
        assert_eq!(app.updater.status, Status::Available(release.clone()));
        app.updater.status = Status::Downloading(release, 100);
        let path = PathBuf::from("/Applications/Soundjam.app/Contents/MacOS/Soundjam");
        drop(
            app.update_updater(UpdateMessage::Downloaded(Ok(Installation::new(
                path.clone(),
            )))),
        );
        assert!(app.updater.asking);
        assert_eq!(app.updater.status, Status::Installed("99.0.0".into()));
        assert!(RESTART.lock().is_none());
        drop(app.update_updater(UpdateMessage::Later));
        assert!(!app.updater.asking);
        app.updater.checked = Some(Instant::now() - EVERY);
        assert!(!app.update_due());
        drop(app.update_updater(UpdateMessage::Check { asked: true }));
        assert!(!app.updater.in_flight);
        drop(app.update_updater(UpdateMessage::Restart));
        assert_eq!(app.updater.status, Status::Ready);
        assert_eq!(RESTART.lock().take().unwrap().program, path);
        app.services.engine.shutdown();
    }

    #[test]
    fn only_stable_releases_from_soundjam_are_offered() {
        let body = release("v99.0.0", "null");
        let mut data: serde_json::Value = serde_json::from_slice(&body).unwrap();
        for flag in ["draft", "prerelease"] {
            data[flag] = true.into();
            assert_eq!(
                read_release(data.to_string().as_bytes(), VERSION, None).unwrap(),
                None
            );
            data[flag] = false.into();
        }
        data["html_url"] = "https://github.com/other/fork/releases/tag/v99.0.0".into();
        assert!(read_release(data.to_string().as_bytes(), VERSION, None).is_err());
    }

    #[test]
    fn the_notes_lose_their_marks() {
        let body = "<!-- hidden\r\nstill -->## What's Changed\r\n\r\n## Fixes\r\n\
            - **Songs** play (#23)\r\n* See [the page](https://x.test/a) and `crash.log`\r\n\
            - Less memory by @someone in https://github.com/o/r/pull/1\r\n\
            A [bracket] stays.\r\n\r\n**Full Changelog**: https://x.test";
        assert_eq!(
            note_lines(body),
            [
                Line::Heading("Fixes".into()),
                Line::Item("Songs play (#23)".into()),
                Line::Item("See the page and crash.log".into()),
                Line::Item("Less memory".into()),
                Line::Text("A [bracket] stays.".into()),
            ]
        );
    }

    #[test]
    fn every_release_skipped_is_told() {
        let entry = |tag: &str, body: &str, extra: &str| {
            format!(r#"{{"tag_name":"{tag}","html_url":"u","body":{body}{extra}}}"#)
        };
        let list = format!(
            "[{}]",
            [
                entry("v0.3.0", r#""too new""#, ""),
                entry("v0.1.9", r#""- nine""#, ""),
                entry("v0.2.0", r#""- two""#, ""),
                entry("v0.1.10", "null", ""),
                entry("v0.1.11", r#""draft""#, r#","draft":true"#),
                entry("v0.1.12", r#""beta""#, r#","prerelease":true"#),
                entry("v0.1.8", r#""had it""#, ""),
            ]
            .join(",")
        );
        let notes = read_notes(list.as_bytes(), "0.1.8", "0.2.0").unwrap();
        let versions: Vec<&str> = notes.iter().map(|n| n.version.as_str()).collect();
        assert_eq!(versions, ["0.2.0", "0.1.9"]);
    }

    #[test]
    fn later_lasts_a_day_for_that_version() {
        let folder = tempfile::tempdir().unwrap();
        postpone(folder.path(), "0.2.0", 1_000).unwrap();
        assert!(postponed(folder.path(), "0.2.0", 2_000));
        assert!(!postponed(folder.path(), "0.3.0", 2_000));
        assert!(!postponed(folder.path(), "0.2.0", 1_000 + LATER.as_secs()));
        assert!(!postponed(folder.path(), "0.2.0", 0));
    }

    #[test]
    fn the_program_is_replaced_or_left_as_it_was() {
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("app.exe");
        std::fs::write(&program, "one").unwrap();

        // A new file that isn't there leaves the old program in place.
        assert!(replace(&program, &beside(&program, "new")).is_err());
        assert_eq!(std::fs::read_to_string(&program).unwrap(), "one");

        std::fs::write(beside(&program, "new"), "two").unwrap();
        replace(&program, &beside(&program, "new")).unwrap();
        assert_eq!(std::fs::read_to_string(&program).unwrap(), "two");
        assert_eq!(
            std::fs::read_to_string(beside(&program, "old")).unwrap(),
            "one"
        );
    }
}
