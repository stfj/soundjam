//! What the Settings and Account pages ask for: folders, room on the disk,
//! listening counts.

use crate::lang::{fill, tr};
use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use am_audio::Transport;
use am_core::Track;
use chrono::{Datelike, Months, NaiveDate};

use crate::collections::{resolve, KIND};
use crate::{artwork_disk, App, Message, Screen, SourceSlot, Task};

/// Songs shown among the most played.
const MOST_PLAYED: u32 = 5;

/// Room taken on the disk, in bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Storage {
    pub covers: u64,
}

/// What was played on this computer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Listening {
    pub plays: i64,
    pub songs: usize,
    pub listened_ms: u64,
    pub finished: i64,
    pub skipped: i64,
    pub most_played: Vec<(Track, i64)>,
}

/// The Account page reads these together so the dates agree across midnight.
#[derive(Debug, Clone)]
pub struct ListeningReport {
    periods: [Listening; 3],
    week: Option<Box<am_db::listening::Week>>,
}

/// Build the queue only on request. Keep the first day each song led.
pub(crate) fn weekly_highlights(week: &am_db::listening::Week) -> Vec<Track> {
    let mut tracks = Vec::with_capacity(7);
    for (song, _) in week.days.iter().filter_map(|day| day.top.as_deref()) {
        if crate::queue::playable(song) && !tracks.iter().any(|track: &Track| track.id == song.id) {
            tracks.push(song.clone());
        }
    }
    tracks
}

async fn listening_report(db: am_db::Db, today: NaiveDate) -> Result<Box<ListeningReport>, String> {
    let periods = listening(db.clone(), today).await?;
    let week = if periods[0].plays == 0 {
        None
    } else {
        match am_db::listening::week(&db, KIND, today).await {
            Ok(week) if week.plays() > 0 || week.previous > 0 => Some(Box::new(week)),
            Ok(_) => None,
            Err(error) => {
                tracing::warn!(%error, "weekly listening counts not available");
                None
            }
        }
    };
    Ok(Box::new(ListeningReport { periods, week }))
}

/// Load all time, this year and this month when Account opens. Switching
/// between them then needs no database round trip.
async fn listening(db: am_db::Db, today: NaiveDate) -> Result<[Listening; 3], String> {
    let month = today.with_day(1).unwrap();
    let year = month.with_month(1).unwrap();
    let periods = [
        None,
        Some(year..year + Months::new(12)),
        Some(month..month + Months::new(1)),
    ];
    let mut views: [Listening; 3] = Default::default();
    let skips = am_db::listening::skips(&db, KIND, today)
        .await
        .map_err(|e| e.to_string())?;
    let mut tracks = HashMap::new();
    for ((view, dates), skipped) in views.iter_mut().zip(periods).zip(skips) {
        let summary = db
            .play_summary(KIND, dates, MOST_PLAYED)
            .await
            .map_err(|e| e.to_string())?;
        view.plays = summary.plays;
        view.songs = summary.unique;
        view.listened_ms = summary.listened_ms;
        view.finished = summary.finished;
        view.skipped = skipped;
        // Each remaining period is a subset of this one.
        if summary.plays == 0 {
            break;
        }
        for (id, count) in summary.top {
            // The same song often leads all three lists. Look it up once,
            // even if its cached metadata is missing.
            let track = match tracks.entry(id) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    let track = resolve(&db, [entry.key().clone()]).await?.pop();
                    entry.insert(track)
                }
            };
            if let Some(track) = track {
                view.most_played.push((track.clone(), count));
            }
        }
    }
    Ok(views)
}

impl App {
    /// Invalidate a read started before the history or account changed.
    pub(crate) fn clear_listening(&mut self) {
        self.listening_request = self.listening_request.wrapping_add(1);
        self.listening = None;
        self.listening_week = None;
    }

    /// Opens the song of now again, to go on with it in another format. What
    /// is on this computer stays in the one it has.
    fn reopen_in(&mut self, format: am_core::AudioFormat) -> Task<Message> {
        self.forget_transition();
        let Some(id) = self.now.as_ref().map(|track| track.id.0.clone()) else {
            return Task::none();
        };
        let here = am_catalog::is_local(&id) || self.is_downloaded(&id) || self.on_radio();
        if here || !matches!(self.transport, Transport::Playing | Transport::Paused) {
            return Task::none();
        }
        self.open_again(id, format)
    }

    fn open_again(&self, id: String, format: am_core::AudioFormat) -> Task<Message> {
        let Some(apple) = self.services.apple.read().clone() else {
            return Task::none();
        };
        let keys = self.services.key_source.clone();
        let cache = self.services.ram_cache.clone();
        Task::perform(
            async move {
                let opened = am_applemusic::AppleTrackSource::open(
                    &apple,
                    &id,
                    keys,
                    None,
                    format,
                    None,
                    Some(cache),
                );
                let source = SourceSlot::new();
                let error = match opened.await {
                    Ok(opened) => {
                        source.put(Box::new(opened));
                        None
                    }
                    Err(error) => Some(error.to_string()),
                };
                Message::FormatOpened {
                    id,
                    format,
                    source,
                    error,
                }
            },
            |message| message,
        )
    }

    pub(crate) fn using_airplay(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.airplay.is_some()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn leave_airplay(&mut self) {
        if self.airplay.is_some() {
            self.forget_transition();
            self.airplay = None;
            am_output::airplay::close();
        }
    }

    /// Keep the hardware preference intact. A new session always starts on
    /// the saved local output, including its original exclusive-mode setting.
    #[cfg(target_os = "macos")]
    pub(crate) fn set_airplay(&mut self, route: Option<am_output::airplay::Route>) {
        if self.airplay == route {
            return;
        }
        let device = if let Some(route) = route {
            self.forget_transition();
            if route == am_output::airplay::Route::Mac {
                am_output::airplay::close();
            }
            self.airplay = Some(route);
            Some(route.key().to_owned())
        } else {
            self.leave_airplay();
            self.services.config.lock().audio.device.clone()
        };
        self.preloader
            .invalidate_mismatched(&self.preload_context());
        self.services.engine.reconfigure(self.open_mode(), device);
    }

    /// Whether the device is used by this program alone, to receive the samples of the
    /// songs as they are.
    pub(crate) fn is_direct(&self) -> bool {
        self.open_mode() == am_output::OpenMode::Exclusive
    }

    pub(crate) fn open_mode(&self) -> am_output::OpenMode {
        if self.using_airplay() {
            am_output::OpenMode::Shared
        } else {
            self.hardware_mode()
        }
    }

    pub(crate) fn hardware_mode(&self) -> am_output::OpenMode {
        if self.services.config.lock().audio.output_mode.is_exclusive() {
            am_output::OpenMode::Exclusive
        } else {
            am_output::OpenMode::Shared
        }
    }

    fn toggle_bit_perfect(&mut self) -> Task<Message> {
        #[cfg(target_os = "macos")]
        self.leave_airplay();
        let direct = !self.is_direct();
        self.forget_transition();
        let device = {
            let mut config = self.services.config.lock();
            config.audio.output_mode = if direct {
                am_config::OutputMode::Exclusive
            } else {
                am_config::OutputMode::Shared
            };
            config.audio.device.clone()
        };
        self.preloader
            .invalidate_mismatched(&self.preload_context());
        let mode = self.open_mode();
        // The two modes call the same device in two ways; the name is what they share.
        let name = device.as_deref().and_then(|key| {
            let known = am_output::chosen(&self.devices, key);
            known.map(|device| device.name.clone())
        });
        self.devices.clear();
        let list = Task::perform(
            async move {
                let list = tokio::task::spawn_blocking(move || am_output::enumerate_for(mode));
                let list = list.await.map_err(|e| e.to_string())?;
                list.map_err(|e| e.to_string())
            },
            move |result| Message::OutputsChanged {
                mode,
                key: device.clone(),
                name: name.clone(),
                result,
            },
        );
        list
    }

    /// The outputs of the mode just chosen are known: the same one is used.
    fn outputs_changed(
        &mut self,
        mode: am_output::OpenMode,
        key: Option<String>,
        name: Option<String>,
        result: Result<Vec<am_output::DeviceInfo>, String>,
    ) -> Task<Message> {
        if self.using_airplay() || mode != self.open_mode() {
            // Changed again in the meantime.
            return Task::none();
        }
        match result {
            Ok(devices) => self.devices = devices,
            Err(error) => self.error = Some(error),
        }
        let find = |wanted: Option<&str>| am_output::chosen(&self.devices, wanted?);
        let same = find(name.as_deref()).or_else(|| find(key.as_deref()));
        let device = same.map(|device| device.key.clone());
        self.services.config.lock().audio.device = device.clone();
        self.preloader
            .invalidate_mismatched(&self.preload_context());
        self.services.engine.reconfigure(mode, device);
        if !self.is_direct() {
            return Task::none();
        }
        // The song of now was brought to the format of the mixer when it was opened.
        let Some(id) = self.now.as_ref().map(|track| track.id.0.clone()) else {
            return Task::none();
        };
        if self.on_radio() || !matches!(self.transport, Transport::Playing | Transport::Paused) {
            return Task::none();
        }
        let format = self.config().apple_music.format;
        if !am_catalog::is_local(&id) && !self.is_downloaded(&id) {
            return self.open_again(id, format);
        }
        let catalog = self.services.catalog.clone_refs();
        Task::perform(
            async move {
                let path = match am_catalog::local_row(&id) {
                    Some(row) => catalog.local_path(row).await.map(Some),
                    None => catalog.offline_path(&id).await,
                };
                let source = SourceSlot::new();
                let error = match path {
                    Ok(Some(path)) => {
                        let open = move || am_audio::source::FileTrackSource::open(path);
                        match tokio::task::spawn_blocking(open).await {
                            Ok(Ok(opened)) => {
                                source.put(Box::new(opened));
                                None
                            }
                            Ok(Err(error)) => Some(error.to_string()),
                            Err(error) => Some(error.to_string()),
                        }
                    }
                    Ok(None) => Some("the file is gone".to_string()),
                    Err(error) => Some(error.to_string()),
                };
                Message::FormatOpened {
                    id,
                    format,
                    source,
                    error,
                }
            },
            |message| message,
        )
    }

    pub(crate) fn format_opened(
        &mut self,
        id: &str,
        format: am_core::AudioFormat,
        source: &SourceSlot,
        error: Option<String>,
    ) {
        if let Some(error) = error {
            // The song goes on as it was; the next one will be in the new format.
            tracing::warn!(%error, "the song was not opened in another format");
            return;
        }
        let still = self.now.as_ref().is_some_and(|now| now.id.0 == id)
            && self.config().apple_music.format == format
            && matches!(self.transport, Transport::Playing | Transport::Paused);
        if let Some(source) = source.take().filter(|_| still) {
            let source = self.ruled(id, source);
            let position = Duration::from_millis(self.position_ms);
            self.services
                .engine
                .resume(source, position, self.transport);
        }
    }

    pub(crate) fn update_settings(&mut self, message: Message) -> Task<Message> {
        match message {
            // Taken by the next song: the one playing is not interrupted.
            Message::SetFormat(format) => {
                let before =
                    std::mem::replace(&mut self.services.config.lock().apple_music.format, format);
                if before == format {
                    return Task::none();
                }
                self.preloader
                    .invalidate_mismatched(&self.preload_context());
                self.sync_preloader();
                return self.reopen_in(format);
            }
            Message::ToggleBitPerfect => return self.toggle_bit_perfect(),
            Message::OutputsChanged {
                mode,
                key,
                name,
                result,
            } => return self.outputs_changed(mode, key, name, result),
            Message::SetTransition(transition) => {
                self.services.config.lock().audio.transition = transition;
            }
            Message::ToggleGapless => {
                let enabled = {
                    let mut config = self.services.config.lock();
                    config.audio.gapless = !config.audio.gapless;
                    config.audio.gapless
                };
                if !enabled {
                    self.forget_transition();
                }
            }
            Message::SetPreloadCount(count) => {
                let (min, max) = am_config::AppleMusicConfig::PRELOAD_RANGE;
                let count = count.clamp(min, max);
                self.services.config.lock().apple_music.preload_count = count;
                if count == 0 {
                    self.preloader.clear();
                } else {
                    self.sync_preloader();
                }
            }
            Message::SetFade(seconds) => {
                let (least, most) = am_config::AudioConfig::FADES;
                self.services.config.lock().audio.fade_secs = seconds.clamp(least, most);
            }
            Message::SetMixLength(length) => {
                self.services.config.lock().audio.mix_length = length;
            }
            Message::ToggleResume => {
                let mut config = self.services.config.lock();
                config.audio.resume_last_queue = !config.audio.resume_last_queue;
            }
            Message::ToggleRestartOnPrevious => {
                let mut config = self.services.config.lock();
                config.audio.restart_on_previous = !config.audio.restart_on_previous;
            }
            Message::PickFolder => {
                return Task::perform(
                    crate::local_editor::pick_folder(tr("Choose a music folder")),
                    Message::FolderPicked,
                );
            }
            Message::RescanFolders => {
                let folders = self
                    .library
                    .local_folders
                    .iter()
                    .map(PathBuf::from)
                    .collect();
                return self.scan_folders(folders);
            }
            Message::MeasureStorage => {
                let covers = self.services.paths.artwork_cache.clone();
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || Storage {
                            covers: artwork_disk::size(&covers),
                        })
                        .await
                        .unwrap_or_default()
                    },
                    Message::StorageMeasured,
                );
            }
            Message::StorageMeasured(storage) => self.storage = Some(storage),
            Message::ClearCovers => {
                let covers = self.services.paths.artwork_cache.clone();
                return Task::perform(
                    async move {
                        let clear = move || artwork_disk::prune(&covers, 0);
                        let _ = tokio::task::spawn_blocking(clear).await;
                    },
                    |()| Message::MeasureStorage,
                );
            }
            Message::OpenLogs => {
                if let Err(error) = am_platform::reveal_path(&self.services.paths.log_dir) {
                    self.error = Some(error.to_string());
                }
            }
            Message::SetHistoryLimit(limit) if limit != self.recent.limit() => {
                self.clear_listening();
                self.recent.set_limit(limit);
                return self.recent.read(self.db());
            }
            Message::ClearHistory => {
                self.clear_listening();
                self.played.clear();
                return self.recent.clear(self.db());
            }
            Message::HistoryCleared(Err(error)) => {
                self.error = Some(error);
                return self.recent.read(self.db());
            }
            Message::PlayHighlights(request)
                if self.screen == Screen::Account && self.listening_request == request =>
            {
                let Some(week) = &self.listening_week else {
                    return Task::none();
                };
                let tracks = weekly_highlights(week);
                if tracks.is_empty() {
                    return Task::none();
                }
                // One action, without unshuffling and rebuilding the old queue.
                self.play_after_load = None;
                self.shuffle = false;
                let task = self.play_tracks(tracks, 0);
                self.queue_source = Some(tr("Last 7 Days on This PC").to_owned());
                return task;
            }
            Message::LoadListening if self.screen == Screen::Account => {
                self.listening_request = self.listening_request.wrapping_add(1);
                let request = self.listening_request;
                let db = self.db();
                let ready = self.recent.ready(&db);
                return Task::perform(
                    async move {
                        ready.await?;
                        listening_report(db, chrono::Local::now().date_naive()).await
                    },
                    move |result| Message::ListeningLoaded { request, result },
                );
            }
            Message::ListeningLoaded { request, result }
                if self.screen == Screen::Account && self.listening_request == request =>
            {
                match result {
                    Ok(report) => {
                        self.listening = Some(report.periods);
                        self.listening_week = report.week;
                    }
                    Err(error) => tracing::warn!(%error, "listening counts not available"),
                }
            }
            _ => {}
        }
        Task::none()
    }

    /// Adds the songs found in `folders` to the library.
    pub(crate) fn scan_folders(&mut self, folders: Vec<PathBuf>) -> Task<Message> {
        if folders.is_empty() {
            return Task::none();
        }
        let db = self.db();
        let library = self.services.config.lock().library.clone();
        let config = am_local::ScanConfig {
            extensions: library.extensions,
            min_file_bytes: library.min_file_bytes,
            max_depth: 24,
            max_files: 200_000,
        };
        Task::perform(
            async move {
                let (mut found, mut missing) = (0, Vec::new());
                for folder in folders {
                    match am_local::scan_folder(&db, &folder, &config).await {
                        Ok(report) => found += report.imported,
                        // One on a disk that is not connected must not stop the others.
                        Err(error) => missing.push(error.to_string()),
                    }
                }
                if !missing.is_empty() {
                    return Err(missing.join("\n"));
                }
                Ok(match found {
                    0 => tr("No new songs").to_string(),
                    1 => tr("1 song found").to_string(),
                    found => fill("{0} songs found", &[&found]),
                })
            },
            Message::Scanned,
        )
    }

    /// The engine measures itself only while its page is open.
    pub(crate) fn follow_diagnostics(&mut self) {
        let on = self.screen == Screen::Diagnostics;
        if self.debug != on {
            self.debug = on;
            self.services.engine.set_debug(on);
            if !on {
                self.stats = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn airplay_preserves_hardware_and_restores_bit_perfect() {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        {
            let mut config = app.services.config.lock();
            config.audio.device = Some("local-dac".into());
            config.audio.output_mode = am_config::OutputMode::Exclusive;
        }
        let before = app.preload_context();
        assert!(app.is_direct());
        drop(app.update(Message::AirPlayChoice(Ok(Some(
            am_output::airplay::Route::Player,
        )))));
        assert!(app.using_airplay());
        assert!(!app.is_direct());
        assert_eq!(app.output_label(), "AirPlay");
        assert_eq!(
            app.preload_context(),
            am_applemusic::PreloadContext::new(
                before.format(),
                false,
                Some(am_output::airplay::KEY.into()),
            )
        );
        assert_eq!(
            app.services.config.lock().audio.device.as_deref(),
            Some("local-dac")
        );
        drop(app.update(Message::AirPlayChoice(Ok(Some(
            am_output::airplay::Route::Mac,
        )))));
        assert_eq!(
            app.preload_context(),
            am_applemusic::PreloadContext::new(
                before.format(),
                false,
                Some(am_output::airplay::MAC_KEY.into()),
            )
        );
        drop(app.update(Message::AirPlayChoice(Ok(None))));
        assert!(!app.using_airplay());
        assert!(app.is_direct());
        assert_eq!(app.preload_context(), before);
        drop(app.update(Message::AirPlayChoice(Ok(Some(
            am_output::airplay::Route::Player,
        )))));
        drop(app.update(Message::SelectDevice(None)));
        assert!(!app.using_airplay());
        assert!(app.is_direct());
        assert!(app.services.config.lock().audio.device.is_none());
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn listening_resolves_the_same_song_in_every_period() {
        let db = am_db::Db::open_memory().await.unwrap();
        let track: Track = serde_json::from_value(serde_json::json!({
            "id": "one", "title": "Song", "artist": "Artist", "album": "Album",
            "qualities": [], "has_lyrics": false, "is_favourite": false
        }))
        .unwrap();
        crate::collections::remember(&db, &track).await.unwrap();
        db.record_play(KIND, track.id.as_str(), 0, false)
            .await
            .unwrap();
        let (_, when) = db.play_stats(track.id.as_str()).await.unwrap();
        let utc = chrono::NaiveDateTime::parse_from_str(&when.unwrap(), "%F %T").unwrap();
        let day = utc.and_utc().with_timezone(&chrono::Local).date_naive();
        for view in listening(db, day).await.unwrap() {
            assert_eq!(view.most_played, [(track.clone(), 1)]);
        }
    }

    #[tokio::test]
    async fn a_late_account_read_cannot_restore_cleared_history() {
        let services = crate::glass::preview_tests::services().await;
        let mut app = App::new(services.clone()).0;
        app.screen = Screen::Account;
        let db = app.db();
        let today = chrono::Local::now().date_naive();
        assert!(listening_report(db.clone(), today)
            .await
            .unwrap()
            .week
            .is_none());
        db.record_play(KIND, "one", 0, false).await.unwrap();
        let request = app.listening_request;
        let result = listening_report(db.clone(), today).await;
        assert_eq!(result.as_ref().unwrap().periods[0].plays, 1);
        app.screen = Screen::Home;
        drop(app.dispatch(Message::ListeningLoaded {
            request,
            result: result.clone(),
        }));
        assert!(app.listening.is_none());
        app.screen = Screen::Account;
        drop(app.dispatch(Message::ListeningLoaded {
            request,
            result: result.clone(),
        }));
        assert!(app.listening_week.is_some());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        app.dispatch(Message::ClearHistory).spawn(tx);
        drop(app.dispatch(rx.recv().await.unwrap()));
        assert_eq!(db.play_count(KIND).await.unwrap(), 0);
        drop(app.dispatch(Message::ListeningLoaded { request, result }));
        assert!(app.listening.is_none());
        assert!(app.listening_week.is_none());
        drop(app);
        services.engine.shutdown();
    }

    #[tokio::test]
    async fn listening_keeps_unresolved_plays_in_the_totals() {
        let db = am_db::Db::open_memory().await.unwrap();
        db.record_play(KIND, "missing", 0, false).await.unwrap();
        let (_, when) = db.play_stats("missing").await.unwrap();
        let utc = chrono::NaiveDateTime::parse_from_str(&when.unwrap(), "%F %T").unwrap();
        let day = utc.and_utc().with_timezone(&chrono::Local).date_naive();
        for view in listening(db.clone(), day).await.unwrap() {
            assert_eq!((view.plays, view.songs), (1, 1));
            assert!(view.most_played.is_empty());
        }

        let month = if day.month() == 1 { 2 } else { 1 };
        let another_month = NaiveDate::from_ymd_opt(day.year(), month, 1).unwrap();
        let [all, year, month] = listening(db.clone(), another_month).await.unwrap();
        assert_eq!((all.plays, year.plays, month.plays), (1, 1, 0));
        let [all, year, month] = listening(db, another_month + Months::new(12))
            .await
            .unwrap();
        assert_eq!((all.plays, year.plays, month.plays), (1, 0, 0));
    }
}
