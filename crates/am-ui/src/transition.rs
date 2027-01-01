//! The passage from a song to the next one: which song follows, and having it
//! ready in time to begin over the end of the current one.

pub(crate) mod handoff;

use crate::lang::tr;
use crate::loading::Wanted;
use std::sync::Arc;
use std::time::{Duration, Instant};

use am_audio::source::FileTrackSource;
use am_audio::{Mix, MixLength, MixRequest, Ruled, Rules, Score, Shape, TrackSource, Transport};
use am_config::Transition;
use am_core::Track;

use parking_lot::Mutex;

use crate::{App, Message, Repeat, SourceSlot, Task};

/// How long before the fade the next song is asked for. A slow connection
/// needs some seconds to give its beginning.
const LEAD_MS: u64 = 20_000;
/// How long a song is played before AutoMix listens to it and to the next one:
/// who is looking for something else does not need it.
const CALM_MS: u64 = 8_000;
/// With less than this left there is no time to wait.
const HURRY_MS: u64 = 100_000;
/// How long before it begins a mix is made.
const MIX_LEAD_MS: u64 = 45_000;
/// Whole concerts are not listened to in advance.
const LONGEST_MS: u64 = 15 * 60_000;
/// Room left between a mix that has just been made and its beginning.
const MARGIN_MS: u64 = 1_500;
/// With more than this left, there is time for another mix when one fails.
const AGAIN_MS: u64 = 20_000;
/// The fade used when a mix could not be made.
const PLAIN: Duration = Duration::from_secs(4);
/// How long the words of a song are waited for.
const WORDS: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq)]
enum Passage {
    /// Zero-fade handoff at track EOF, including consecutive album tracks in AutoMix.
    Gapless,
    Fade(Duration),
    AutoMix(MixLength),
}

impl Passage {
    fn mixes(self) -> bool {
        matches!(self, Passage::AutoMix(_))
    }
}

/// The song that comes after the current one.
pub(crate) struct Upcoming {
    id: String,
    passage: Passage,
    stage: Stage,
    /// Where the mix begins, once it is chosen, in seconds.
    leaves: Option<f64>,
    /// A mix failed, and another one is on its way.
    again: bool,
    /// Dropping the upcoming song cancels its in-flight preparation.
    request: Option<tokio::sync::watch::Sender<()>>,
}

/// What has been done for it so far.
enum Stage {
    /// AutoMix is listening to the two songs.
    Listening,
    /// The mix is chosen, and is made shortly before it begins.
    Chosen(Box<Chosen>),
    /// There is no mix for these songs: a short fade takes its place.
    Plain,
    /// The song is being opened, or mixed.
    Preparing,
    /// The engine has it.
    Ready,
}

struct Chosen {
    mix: Mix,
    score: Score,
    shapes: [Arc<Shape>; 2],
}

/// What AutoMix knows of a song.
#[derive(Clone)]
struct Known {
    shape: Arc<Shape>,
    /// When each line is sung, for the songs that tell it.
    words: Option<Arc<Vec<(f64, f64)>>>,
}

/// The songs AutoMix has listened to, the last ones at the end.
#[derive(Default)]
pub(crate) struct Heard(Vec<(String, Known)>);

impl Heard {
    /// A few hours of music, some megabytes (tighter on Android to bound RAM).
    const MOST: usize = if cfg!(target_os = "android") { 16 } else { 40 };

    fn get(&self, id: &str) -> Option<Known> {
        let known = self.0.iter().find(|song| song.0 == id);
        known.map(|song| song.1.clone())
    }

    fn keep(&mut self, id: &str, known: Known) {
        self.0.retain(|song| song.0 != id);
        if self.0.len() == Self::MOST {
            self.0.remove(0);
        }
        self.0.push((id.to_owned(), known));
    }
}

/// Bounds concurrent offline AutoMix analysis / blend work so background
/// threads do not starve real-time audio decoding on mobile CPUs.
static ANALYSIS_GATE: std::sync::LazyLock<tokio::sync::Semaphore> =
    std::sync::LazyLock::new(|| {
        tokio::sync::Semaphore::new(if cfg!(target_os = "android") { 1 } else { 2 })
    });

/// What is needed to open a song without playing it.
#[derive(Clone)]
struct Opener {
    catalog: am_catalog::Catalog,
    apple: Option<Arc<am_applemusic::AppleClient>>,
    keys: Arc<dyn am_applemusic::KeySource>,
    ram_cache: Option<Arc<am_applemusic::RamCachePolicy>>,
    preloader: Option<am_applemusic::PreloadManager>,
    preload_context: Option<am_applemusic::PreloadContext>,
    format: am_core::AudioFormat,
}

impl Opener {
    /// Listens to a whole song, in the smallest copy there is of it.
    async fn study(&self, id: &str, downloaded: bool, wanted: &Wanted) -> Result<Known, String> {
        let small = Self {
            format: am_core::AudioFormat::Normal,
            ram_cache: None,
            preloader: None,
            preload_context: None,
            ..self.clone()
        };
        let (source, words) = tokio::join!(small.open(id, downloaded), self.words(id));
        let source = wanted.guard(source?);
        let _permit = ANALYSIS_GATE.acquire().await.map_err(|e| e.to_string())?;
        let shape = tokio::task::spawn_blocking(move || am_audio::study(source)).await;
        let shape = shape.map_err(|e| e.to_string())?;
        Ok(Known {
            shape: Arc::new(shape.map_err(|e| e.to_string())?),
            words: words.map(Arc::new),
        })
    }

    /// Opens a song to be heard as `rules` say.
    async fn open_with(
        &self,
        id: &str,
        downloaded: bool,
        rules: Rules,
    ) -> Result<Box<dyn TrackSource>, String> {
        Ok(Ruled::over(self.open(id, downloaded).await?, rules))
    }

    async fn open(&self, id: &str, downloaded: bool) -> Result<Box<dyn TrackSource>, String> {
        let path = if let Some(row) = am_catalog::local_row(id) {
            let path = self.catalog.local_path(row).await;
            Some(path.map_err(|e| e.to_string())?)
        } else if downloaded {
            let path = self.catalog.offline_path(id).await;
            path.map_err(|e| e.to_string())?
        } else {
            None
        };
        if let Some(path) = path {
            let opened = tokio::task::spawn_blocking(move || FileTrackSource::open(path)).await;
            let opened = opened.map_err(|e| e.to_string())?;
            return Ok(Box::new(opened.map_err(|e| e.to_string())?));
        }
        let apple = self.apple.as_ref();
        let apple = apple.ok_or(tr("Apple Music is not connected"))?;
        if let Some(entry) = self
            .preloader
            .as_ref()
            .zip(self.preload_context.as_ref())
            .and_then(|(preloader, context)| preloader.take_for_playback(id, context))
        {
            match entry.open_source().await {
                Ok(opened) => return Ok(Box::new(opened)),
                Err(error) => {
                    tracing::debug!(song_id = id, %error, "preloaded transition open failed, retrying fresh");
                }
            }
        }
        let opened = am_applemusic::AppleTrackSource::open(
            apple,
            id,
            self.keys.clone(),
            None,
            self.format,
            None,
            self.ram_cache.clone(),
        );
        Ok(Box::new(opened.await.map_err(|e| e.to_string())?))
    }

    /// When each line of a song is sung.
    async fn words(&self, id: &str) -> Option<Vec<(f64, f64)>> {
        if am_catalog::is_local(id) {
            return None;
        }
        let lines = tokio::time::timeout(WORDS, self.catalog.lyrics(id)).await;
        let sung = am_applemusic::lyrics::sung(&lines.ok()?.ok()?);
        (!sung.is_empty()).then_some(sung)
    }
}

/// Music that a mix would spoil: only the silence around it is taken away.
fn untouched(track: &Track) -> bool {
    let genre = track
        .info
        .genre
        .as_deref()
        .unwrap_or_default()
        .to_lowercase();
    [
        "classic",
        "klassik",
        "opera",
        "clásic",
        "класси",
        "クラシック",
        "古典",
        "클래식",
    ]
    .iter()
    .any(|name| genre.contains(name))
        && !genre.contains("rock")
}

/// Whether `next` comes right after `track` in their album.
fn album_goes_on(track: &Track, next: &Track) -> bool {
    let same_album = match (&track.album_id, &next.album_id) {
        (Some(a), Some(b)) => a == b,
        _ => !track.album.is_empty() && track.album == next.album && track.artist == next.artist,
    };
    let after = match (track.track_number, next.track_number) {
        (Some(a), Some(b)) => {
            a > 0 && a.checked_add(1) == Some(b) && track.disc_number == next.disc_number
        }
        _ => false,
    };
    same_album && after
}

impl App {
    fn passage(&self, current: &Track, next: &Track) -> Option<Passage> {
        let audio = &self.services.config.lock().audio;
        // AutoMix leaves consecutive album tracks intact. Still prepare the
        // next song for a gapless handoff, just as in exclusive mode.
        if (!self.using_airplay() && audio.output_mode.is_exclusive())
            || audio.transition == Transition::AutoMix && album_goes_on(current, next)
        {
            return audio.gapless.then_some(Passage::Gapless);
        }
        match audio.transition {
            Transition::None => audio.gapless.then_some(Passage::Gapless),
            Transition::Fade => Some(Passage::Fade(Duration::from_secs_f32(
                audio.fade_secs.clamp(1.0, 12.0),
            ))),
            Transition::AutoMix => Some(Passage::AutoMix(match audio.mix_length {
                am_config::MixLength::Short => MixLength::Short,
                am_config::MixLength::Medium => MixLength::Medium,
                am_config::MixLength::Long => MixLength::Long,
            })),
        }
    }

    /// Current format and output target used to key and invalidate preloader entries.
    pub(crate) fn preload_context(&self) -> am_applemusic::PreloadContext {
        let config = self.services.config.lock();
        #[cfg(target_os = "macos")]
        if self.using_airplay() {
            return am_applemusic::PreloadContext::new(
                config.apple_music.format,
                false,
                Some(am_output::airplay::KEY.into()),
            );
        }
        am_applemusic::PreloadContext::new(
            config.apple_music.format,
            config.audio.output_mode.is_exclusive(),
            config.audio.device.clone(),
        )
    }

    /// Edits can change the next song before the next position update.
    /// Cancel the old preparation immediately, even with preloading off.
    pub(crate) fn sync_preloader(&mut self) {
        self.discard_changed_transition();
        self.sync_preload_window();
    }

    /// Synchronizes the 2-tier background preloader with the upcoming queue window.
    pub(crate) fn sync_preload_window(&self) {
        let preload_count =
            usize::from(self.services.config.lock().apple_music.preload_count.min(5));
        let context = self.preload_context();
        if preload_count == 0
            || self.repeat == Repeat::One
            || self.on_radio()
            || self.stops_after_song()
            || self.pending_restore.is_some()
            || self.is_remote_controlling()
        {
            self.preloader.clear();
            return;
        }
        let Some(apple) = self.services.apple.read().clone() else {
            self.preloader.clear();
            return;
        };
        if !self.loading.may_look_ahead(Instant::now())
            || !matches!(self.transport, Transport::Playing | Transport::Paused)
        {
            return;
        }
        let mut window = Vec::with_capacity(preload_count);
        let mut cursor = self.queue_index;
        let len = self.queue.len();
        // Past a shuffled boundary only the opener is known. Once it starts
        // the new queue will supply the rest of the preload window.
        let preload_count = if self.shuffled_repeat() {
            preload_count.min(len.saturating_sub(cursor + 1).max(1))
        } else {
            preload_count
        };
        for offset in 0..preload_count {
            let next_index = if offset == 0 {
                self.following_index()
            } else if cursor + 1 < len {
                Some(cursor + 1)
            } else if self.repeat == Repeat::All && len > 1 {
                Some(0)
            } else {
                None
            };
            let Some(next_index) = next_index else {
                break;
            };
            if next_index == self.queue_index {
                break;
            }
            cursor = next_index;
            let Some(track) = self.queue.get(cursor) else {
                break;
            };
            let id = track.id.0.as_str();
            if am_applemusic::radio::is_radio(id)
                || am_catalog::is_local(id)
                || self.is_downloaded(id)
            {
                continue;
            }
            let tier = if offset == 0 {
                am_applemusic::PreloadTier::Hot
            } else {
                am_applemusic::PreloadTier::Warm
            };
            window.push(am_applemusic::PreloadRequest {
                song_id: id.to_owned(),
                tier,
            });
        }
        self.preloader.sync_window(
            &window,
            &context,
            apple,
            self.services.key_source.clone(),
            Some(self.services.ram_cache.clone()),
        );
    }

    /// Two songs are being mixed right now.
    pub fn is_mixing(&self) -> bool {
        self.mixing.is_some()
    }

    /// The beats per minute of the mix at this moment, which go from those of
    /// a song to those of the other.
    pub fn mix_bpm(&self) -> Option<u32> {
        let (since, mix) = (self.mixing?, self.mix.as_ref()?);
        let bpm = mix.bpm(since.as_secs_f64());
        bpm.map(|bpm| bpm.round() as u32)
    }

    /// Where the mix with the next song will begin, in milliseconds.
    pub fn mix_begins(&self) -> Option<u64> {
        let leaves = self.upcoming_song.as_ref()?.leaves?;
        Some((leaves * 1000.0) as u64)
    }

    /// Resolve the queue slot and its transition together. The progress
    /// updates that check this don't need their own copy of the track.
    fn passes_to(&self) -> Option<(usize, Passage)> {
        let now = self.now.as_ref()?;
        if self.repeat == Repeat::One || self.on_radio() || self.stops_after_song() {
            return None;
        }
        let index = self.following_index()?;
        let next = self.queue.get(index)?;
        if am_applemusic::radio::is_radio(next.id.as_str()) {
            return None;
        }
        Some((index, self.passage(now, next)?))
    }

    fn matches_queue(&self, target: Option<(usize, Passage)>) -> bool {
        self.upcoming_song.as_ref().is_none_or(|song| {
            target.is_some_and(|(index, passage)| {
                song.id == self.queue[index].id.0 && song.passage == passage
            })
        })
    }

    fn discard_changed_transition(&mut self) -> bool {
        if self.upcoming_song.is_none() || self.matches_queue(self.passes_to()) {
            return false;
        }
        self.forget_transition();
        true
    }

    /// Keeps the engine ready for the song that follows, whatever happens to
    /// the queue. Called while the current one plays.
    pub(crate) fn prepare_transition(&mut self) -> Task<Message> {
        let wanted = self.passes_to();
        if !self.matches_queue(wanted) {
            self.forget_transition();
        }
        let (Some((index, passage)), Some(duration)) = (wanted, self.duration_ms()) else {
            return Task::none();
        };
        if self.transport != Transport::Playing || self.loading.is_refused(Instant::now()) {
            return Task::none();
        }
        let next = &self.queue[index];
        let position = self.position_ms;
        let left = duration.saturating_sub(position);
        let nears = |fade: Duration| left <= fade.as_millis() as u64 + LEAD_MS;
        let Some(song) = self.upcoming_song.as_mut() else {
            let stage = match passage {
                Passage::Gapless => {
                    if left > LEAD_MS {
                        return Task::none();
                    }
                    // In exclusive mode, only pre-queue when the upcoming track matches
                    // the active sink format; otherwise keep it Hot in RAM so TrackEnded
                    // switches the DAC rate cleanly without spawning a mismatched deck.
                    if self.is_direct() {
                        let Some(sink_fmt) = self.path.sink_format else {
                            return Task::none();
                        };
                        let context = self.preload_context();
                        if let Some((_, next_q)) = self.preloader.peek(&next.id.0, &context) {
                            let matches = sink_fmt.sample_kind == next_q.sample_kind
                                && sink_fmt.sample_rate == next_q.sample_rate
                                && sink_fmt.channels == next_q.channels.count();
                            if !matches {
                                return Task::none();
                            }
                        }
                    }
                    Stage::Preparing
                }
                Passage::Fade(fade) if !nears(fade) => return Task::none(),
                Passage::AutoMix(_) if position < CALM_MS && left > HURRY_MS => {
                    return Task::none();
                }
                Passage::Fade(_) => Stage::Preparing,
                Passage::AutoMix(_) => {
                    // Only a mix needs to check for custom cue points.
                    let now = self.now.as_ref().map_or("", |now| now.id.as_str());
                    let points = self.has_points(now, &next.id.0);
                    let long = |ms: Option<u64>| ms.is_some_and(|ms| ms > LONGEST_MS);
                    if points || long(Some(duration)) || long(next.duration_ms) {
                        Stage::Plain
                    } else {
                        Stage::Listening
                    }
                }
            };
            let mut request = None;
            let task = match (&stage, passage) {
                (Stage::Listening, Passage::AutoMix(length)) => {
                    let wanted = self.loading.wanted().for_request(&mut request);
                    self.choose_mix(next, left, length, wanted)
                }
                (Stage::Preparing, _) => {
                    let wanted = self.loading.wanted().for_request(&mut request);
                    self.open_song(next, wanted)
                }
                _ => Task::none(),
            };
            self.upcoming_song = Some(Upcoming {
                id: next.id.0.clone(),
                passage,
                stage,
                leaves: None,
                request,
                again: false,
            });
            return task;
        };
        let begins = song.leaves.map(|leaves| (leaves * 1000.0) as u64);
        let soon = begins.is_some_and(|begins| begins <= position + MIX_LEAD_MS);
        match std::mem::replace(&mut song.stage, Stage::Preparing) {
            Stage::Chosen(chosen) if soon => {
                let wanted = self.loading.wanted().for_request(&mut song.request);
                self.make_mix(next, *chosen, wanted)
            }
            Stage::Plain if nears(PLAIN) => {
                let wanted = self.loading.wanted().for_request(&mut song.request);
                self.open_song(next, wanted)
            }
            stage => {
                song.stage = stage;
                Task::none()
            }
        }
    }

    /// Whether the engine has the song `id`, whole, to begin after this one. A mix
    /// does not have its beginning.
    pub(crate) fn prepared(&self, id: &str) -> bool {
        self.upcoming_song.as_ref().is_some_and(|song| {
            song.id == id && song.leaves.is_none() && matches!(song.stage, Stage::Ready)
        })
    }

    /// Goes on at once with the song that was prepared for the end of the last one.
    pub(crate) fn begin_prepared(&mut self, track: &Track) -> Task<Message> {
        let engine = &self.services.engine;
        engine.set_effect(self.effect_for(Some(track)));
        let label = self.handoffs.request();
        self.lastfm.expect_deck(label.clone());
        engine.play_next(label.clone());
        self.loading.leave();
        self.transport = Transport::Playing;
        self.status = None;
        Task::batch([self.record_play(track, label), self.expect_similar(track)])
    }

    /// The song prepared so far is not the next one any more.
    pub(crate) fn forget_transition(&mut self) {
        let song = self.upcoming_song.take();
        if song.is_some_and(|song| matches!(song.stage, Stage::Ready)) {
            self.services.engine.drop_next();
        }
    }

    /// Elsewhere in the song, a mix that should have begun by now has to be
    /// chosen again. One that is still to come is as good as before.
    pub(crate) fn moved_in_song(&mut self) {
        self.listening_time.seek(self.position_ms);
        self.lastfm.interrupt();
        let position = self.position_ms + MARGIN_MS;
        let late = |song: &Upcoming| match song.stage {
            Stage::Plain => true,
            _ => song
                .leaves
                .is_some_and(|leaves| leaves * 1000.0 < position as f64),
        };
        let song = self.upcoming_song.as_ref();
        let song = song.filter(|song| song.passage.mixes());
        if song.is_some_and(|song| self.is_mixing() || late(song)) {
            self.forget_transition();
        }
    }

    fn opener(&self) -> Opener {
        let context = self.preload_context();
        Opener {
            catalog: self.services.catalog.clone_refs(),
            apple: self.services.apple.read().clone(),
            keys: self.services.key_source.clone(),
            ram_cache: Some(self.services.ram_cache.clone()),
            preloader: Some(self.preloader.clone()),
            format: context.format(),
            preload_context: Some(context),
        }
    }

    /// Opens `track` without playing it.
    fn open_song(&self, track: &Track, request: Wanted) -> Task<Message> {
        let id = track.id.0.clone();
        let opener = self.opener();
        let downloaded = self.is_downloaded(&id);
        let slot = SourceSlot::new();
        let source = slot.clone();
        let song = id.clone();
        let rules = self.engine_rules(&id);
        request.clone().perform(
            async move {
                source.put(opener.open_with(&song, downloaded, rules).await?);
                Ok(())
            },
            move |result| Message::NextSongOpened {
                request,
                id,
                result,
                source: slot,
            },
        )
    }

    /// Listens to the current song and to `next`, if that was not done yet,
    /// and chooses how to pass from the one to the other.
    fn choose_mix(
        &self,
        next: &Track,
        left: u64,
        length: MixLength,
        request: Wanted,
    ) -> Task<Message> {
        let Some(now) = self.now.as_ref() else {
            return Task::none();
        };
        let (current, id) = (now.id.0.clone(), next.id.0.clone());
        let known = [self.heard.get(&current), self.heard.get(&id)];
        let downloaded = [self.is_downloaded(&current), self.is_downloaded(&id)];
        let opener = self.opener();
        let untouched = untouched(now) || untouched(next);
        let last = self.mix.as_ref().map(|mix| mix.style);
        // Time to make it, less when the end is already near.
        let earliest = self.position_ms + (left / 4).clamp(MARGIN_MS, 12_000);
        let (asked, choice) = (Instant::now(), ChoiceSlot::default());
        let (slot, from, to) = (choice.clone(), current.clone(), id.clone());
        let listening = request.clone();
        request.clone().perform(
            async move {
                let [old, new] = known;
                let study = async |id: &str, downloaded: bool, known: Option<Known>| match known {
                    Some(known) => Ok(known),
                    None => opener.study(id, downloaded, &listening).await,
                };
                let songs = tokio::join!(
                    study(&from, downloaded[0], old),
                    study(&to, downloaded[1], new),
                );
                let failed = [&songs.0, &songs.1].map(|song| song.as_ref().err().cloned());
                let songs = [songs.0.ok(), songs.1.ok()];
                slot.0.lock().songs = songs.clone();
                let [Some(old), Some(new)] = songs else {
                    return Err(failed.into_iter().flatten().collect::<Vec<_>>().join("; "));
                };
                let mix = tokio::task::spawn_blocking(move || {
                    // The song went on in the meantime.
                    let earliest = earliest as f64 / 1000.0 + asked.elapsed().as_secs_f64();
                    am_audio::plan(&MixRequest {
                        current: &old.shape,
                        next: &new.shape,
                        current_words: old.words.as_ref().map(|words| words.as_slice()),
                        next_words: new.words.as_ref().map(|words| words.as_slice()),
                        earliest,
                        untouched,
                        length,
                        last,
                    })
                });
                slot.0.lock().mix = mix.await.map_err(|e| e.to_string())?;
                Ok(())
            },
            move |result| Message::MixChosen {
                request,
                from: current,
                id,
                result,
                choice,
            },
        )
    }

    /// The song the mix from `from` to `id` was asked for, if it still is.
    fn mixed_with(&mut self, from: &str, id: &str) -> Option<&mut Upcoming> {
        self.now.as_ref().filter(|now| now.id.0 == from)?;
        let song = self.upcoming_song.as_mut()?;
        (song.id == id && song.passage.mixes()).then_some(song)
    }

    pub(crate) fn mix_chosen(
        &mut self,
        from: &str,
        id: &str,
        result: Result<(), String>,
        choice: &ChoiceSlot,
    ) -> Task<Message> {
        let Choice { songs, mix } = std::mem::take(&mut *choice.0.lock());
        for (id, known) in [from, id].into_iter().zip(&songs) {
            if let Some(known) = known {
                self.heard.keep(id, known.clone());
            }
        }
        let position = self.position_ms;
        let song = self.mixed_with(from, id);
        let Some(song) = song.filter(|song| matches!(song.stage, Stage::Listening)) else {
            return Task::none();
        };
        let ([Some(old), Some(new)], Some((mix, score))) = (songs, mix) else {
            return self.no_mix(&result);
        };
        if mix.leaves * 1000.0 < (position + MARGIN_MS) as f64 {
            // Somebody moved in the song: it is chosen again from there.
            self.forget_transition();
            return Task::none();
        }
        song.request = None;
        song.leaves = Some(mix.leaves);
        song.stage = Stage::Chosen(Box::new(Chosen {
            mix,
            score,
            shapes: [old.shape, new.shape],
        }));
        Task::none()
    }

    /// The mix failed, or came too late. Another one is chosen from here on;
    /// the second time, or near the end, a short fade takes its place.
    fn no_mix(&mut self, result: &Result<(), String>) -> Task<Message> {
        let wanted = self.passes_to();
        let left = self.duration_ms().unwrap_or_default();
        let left = left.saturating_sub(self.position_ms);
        let Some(song) = self.upcoming_song.as_mut() else {
            return Task::none();
        };
        // An edit can put the album back in order while analysis is in flight.
        // Don't retry the old mix or fall back to a fade for a different pair.
        let Some((index, Passage::AutoMix(length))) = wanted.filter(|(index, passage)| {
            self.queue[*index].id.0 == song.id && *passage == song.passage
        }) else {
            self.forget_transition();
            return self.prepare_transition();
        };
        song.request = None;
        song.leaves = None;
        if !song.again && left > AGAIN_MS {
            tracing::info!(?result, "no mix yet, another one is chosen");
            song.again = true;
            song.stage = Stage::Listening;
            let wanted = self.loading.wanted().for_request(&mut song.request);
            return self.choose_mix(&self.queue[index], left, length, wanted);
        }
        tracing::warn!(?result, "no mix for this song, a fade takes its place");
        song.stage = Stage::Plain;
        Task::none()
    }

    /// Mixes the end of the current song with the beginning of `next`.
    fn make_mix(&self, next: &Track, chosen: Chosen, request: Wanted) -> Task<Message> {
        let Some(now) = self.now.as_ref() else {
            return Task::none();
        };
        let (current, id) = (now.id.0.clone(), next.id.0.clone());
        let opener = self.opener();
        let downloaded = (self.is_downloaded(&current), self.is_downloaded(&id));
        let made = MixSlot::default();
        let rendering = request.clone();
        let rules = self.engine_rules(&id);
        let (slot, from, to) = (made.clone(), current.clone(), id.clone());
        request.clone().perform(
            async move {
                let (old, new) = tokio::join!(
                    opener.open(&from, downloaded.0),
                    opener.open_with(&to, downloaded.1, rules),
                );
                let Chosen { mix, score, shapes } = chosen;
                let request = am_audio::BlendRequest {
                    // The old source is read only while rendering. The new
                    // one continues playing after this request has ended.
                    current: rendering.guard(old?),
                    next: new?,
                    shapes,
                    mix,
                    score,
                };
                let _permit = ANALYSIS_GATE.acquire().await.map_err(|e| e.to_string())?;
                let blend = tokio::task::spawn_blocking(move || am_audio::blend(request)).await;
                let blend = blend.map_err(|e| e.to_string())?;
                *slot.0.lock() = blend.map_err(|e| e.to_string())?;
                Ok(())
            },
            move |result| Message::MixMade {
                request,
                from: current,
                id,
                result,
                mix: made,
            },
        )
    }

    pub(crate) fn mix_made(
        &mut self,
        from: &str,
        id: String,
        result: Result<(), String>,
        mix: &MixSlot,
    ) -> Task<Message> {
        if self.discard_changed_transition() {
            return self.prepare_transition();
        }
        let position = self.position_ms;
        let song = self.mixed_with(from, &id);
        let Some(song) = song.filter(|song| matches!(song.stage, Stage::Preparing)) else {
            return Task::none();
        };
        let in_time =
            |blend: &am_audio::Blend| blend.mix.leaves * 1000.0 > (position + MARGIN_MS / 3) as f64;
        let Some(blend) = mix.0.lock().take().filter(in_time) else {
            return self.no_mix(&result);
        };
        // The rendered sources can have a different encoder delay from
        // the copies used for planning. Seek handling and the marker must
        // use the same cue the engine receives.
        song.leaves = Some(blend.mix.leaves);
        song.stage = Stage::Ready;
        song.request = None;
        self.mix = Some(blend.mix);
        self.services
            .engine
            .queue_blend(self.handoffs.issue(), blend);
        Task::none()
    }

    pub(crate) fn next_song_opened(
        &mut self,
        id: String,
        result: Result<(), String>,
        source: SourceSlot,
    ) {
        if self.discard_changed_transition() {
            return;
        }
        let direct = self.is_direct();
        let sink_format = self.path.sink_format;
        let Some(song) = self.upcoming_song.as_mut().filter(|song| {
            song.id == id && song.leaves.is_none() && matches!(song.stage, Stage::Preparing)
        }) else {
            return;
        };
        song.request = None;
        match (result, source.take()) {
            (Ok(()), Some(source)) => {
                if direct && song.passage == Passage::Gapless {
                    let next_q = source.quality();
                    let matches = sink_format.is_some_and(|sink_fmt| {
                        sink_fmt.sample_kind == next_q.sample_kind
                            && sink_fmt.sample_rate == next_q.sample_rate
                            && sink_fmt.channels == next_q.channels.count()
                    });
                    if !matches {
                        self.upcoming_song = None;
                        return;
                    }
                }
                song.stage = Stage::Ready;
                let fade = match song.passage {
                    Passage::Gapless => Duration::ZERO,
                    Passage::Fade(fade) => fade,
                    Passage::AutoMix(_) => PLAIN,
                };
                self.services
                    .engine
                    .queue_next(self.handoffs.issue(), source, fade);
            }
            // The end of the current song tries again, and says what is wrong.
            (result, _) => tracing::warn!(?result, "next song not ready for the fade"),
        }
    }

    /// The engine began the prepared song: the player moves on to it.
    pub(crate) fn next_song_started(&mut self, id: &str) -> Task<Message> {
        let still_next = self.upcoming_song.as_ref().is_some_and(|song| {
            matches!(song.stage, Stage::Ready)
                && self.repeat != Repeat::One
                && !self.stops_after_song()
                && self
                    .following_index()
                    .is_some_and(|index| self.queue[index].id.0 == song.id)
        });
        match self.handoffs.arrive(id, still_next) {
            handoff::Arrival::Ignore => return Task::none(),
            handoff::Arrival::Reopen => {
                // This deck has already started. Don't credit its label to a
                // different song. Take the ordinary end-of-track path instead.
                self.upcoming_song = None;
                self.mixing = None;
                self.services.engine.silence();
                let next = self.apply_engine_event(am_audio::Event::TrackEnded);
                self.handoffs.reopening();
                return next;
            }
            handoff::Arrival::Advance => self.upcoming_song = None,
        }
        self.listening_time.finish(true);
        let end = self.finish_activity(7);
        self.skipped = 0;
        let Some(track) = self.advance() else {
            return end;
        };
        self.prune_station_history();
        self.sync_preloader();
        let shown = self.show_song(&track);
        self.lastfm.expect_deck(id.to_owned());
        self.follow_effect();
        if self.transport != Transport::Paused && !self.handoffs.pause_pending {
            self.transport = Transport::Playing;
        }
        self.status = None;
        let played = self.record_play(&track, id.to_owned());
        let similar = self.expect_similar(&track);
        Task::batch([end, shown, played, similar])
    }
}

#[cfg(test)]
impl App {
    /// As if AutoMix were to begin a mix `leaves` seconds into the song.
    pub(crate) fn expect_mix(&mut self, leaves: f64) -> String {
        self.upcoming_song = Some(Upcoming {
            id: self
                .following_index()
                .map(|i| self.queue[i].id.0.clone())
                .unwrap_or_default(),
            passage: Passage::AutoMix(MixLength::default()),
            stage: Stage::Ready,
            leaves: Some(leaves),
            again: false,
            request: None,
        });
        self.handoffs.issue()
    }
}

/// Carries a mix through a message, to the only one that takes it.
#[derive(Clone, Default)]
pub struct MixSlot(Arc<Mutex<Option<am_audio::Blend>>>);

/// The same for what AutoMix found out about two songs, and the mix it chose.
#[derive(Clone, Default)]
pub struct ChoiceSlot(Arc<Mutex<Choice>>);

#[derive(Default)]
struct Choice {
    songs: [Option<Known>; 2],
    mix: Option<(Mix, Score)>,
}

impl std::fmt::Debug for MixSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MixSlot")
    }
}

impl std::fmt::Debug for ChoiceSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ChoiceSlot")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(id: &str) -> Track {
        Track {
            id: am_core::Id::new(id.to_owned()),
            title: id.into(),
            artist: String::new(),
            album: String::new(),
            album_id: None,
            artist_id: None,
            artwork: None,
            duration_ms: Some(200_000),
            disc_number: None,
            track_number: None,
            qualities: Vec::new(),
            has_lyrics: false,
            is_favourite: false,
            info: Default::default(),
        }
    }

    /// The song `b` follows `a`, which is near its end, and their mix is on
    /// its way.
    async fn mixing() -> App {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        app.services.config.lock().audio.transition = Transition::AutoMix;
        app.queue = vec![song("a"), song("b")];
        app.now = Some(song("a"));
        app.duration_ms = Some(200_000);
        app.position_ms = 150_000;
        app.transport = Transport::Playing;
        app.upcoming_song = Some(Upcoming {
            id: "b".into(),
            passage: Passage::AutoMix(MixLength::Medium),
            stage: Stage::Preparing,
            leaves: Some(160.0),
            again: false,
            request: None,
        });
        app
    }

    fn stage(app: &App) -> &Stage {
        &app.upcoming_song.as_ref().expect("the next song").stage
    }

    #[tokio::test]
    async fn a_late_start_does_not_credit_a_replacement_or_resume_after_pause() {
        for (paused, pending) in [(false, false), (true, false), (false, true)] {
            let mut app = mixing().await;
            app.queue.push(song("c"));
            app.queue.push(song("d"));
            let label = app.expect_mix(160.0);
            if paused {
                app.transport = Transport::Paused;
            }
            if pending {
                drop(app.dispatch(Message::Pause));
            }
            assert!(app.remove_upcoming("b"));
            assert!(app.upcoming_song.is_none());
            drop(app.next_song_started(&label));
            assert_eq!(app.now.as_ref().unwrap().id.as_str(), "c");
            assert_eq!(app.queue_index, 1);
            assert!(!app.handoffs.prepared(&label));
            let duration = app.duration_ms;
            drop(app.apply_engine_event(am_audio::Event::Position {
                position_ms: 900,
                duration_ms: Some(1_000),
            }));
            drop(app.apply_engine_event(am_audio::Event::TrackEnded));
            assert_eq!((app.position_ms, app.duration_ms), (0, duration));
            assert_eq!(app.queue_index, 1);
            if paused || pending {
                assert_eq!(app.transport, Transport::Ended);
                assert!(!app.loading.is_pending());
            }
            drop(app.next_song_started(&label));
            assert_eq!(app.queue_index, 1);
            app.services.engine.shutdown();
        }
    }

    #[tokio::test]
    async fn a_foreign_start_cannot_take_the_current_preparation() {
        let mut app = mixing().await;
        let label = app.expect_mix(160.0);
        drop(app.next_song_started("unrelated"));
        assert!(matches!(stage(&app), Stage::Ready));
        assert_eq!(app.queue_index, 0);
        drop(app.next_song_started(&label));
        assert_eq!(app.queue_index, 1);
        assert!(app.handoffs.prepared(&label));
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn a_mix_that_fails_is_chosen_again_once() {
        let mut app = mixing().await;
        let _ = app.mix_made("a", "b".into(), Ok(()), &MixSlot::default());
        assert!(matches!(stage(&app), Stage::Listening));
        assert_eq!(app.mix_begins(), None);
        let offline = Err("offline".to_owned());
        let _ = app.mix_chosen("a", "b", offline.clone(), &ChoiceSlot::default());
        assert!(matches!(stage(&app), Stage::Plain));
        app.services.engine.shutdown();
        // Near the end there is no time for another one.
        let mut app = mixing().await;
        app.position_ms = 185_000;
        let _ = app.mix_made("a", "b".into(), offline, &MixSlot::default());
        assert!(matches!(stage(&app), Stage::Plain));
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn an_old_answer_for_the_same_pair_cannot_replace_the_new_plan() {
        let mut app = mixing().await;
        let song = app.upcoming_song.as_mut().unwrap();
        let request = app.loading.wanted().for_request(&mut song.request);
        let fresh = app.loading.wanted().for_request(&mut song.request);
        let late = Message::MixMade {
            request: request.clone(),
            from: "a".into(),
            id: "b".into(),
            result: Err("late".into()),
            mix: MixSlot::default(),
        };
        drop(app.dispatch(late));
        assert!(matches!(stage(&app), Stage::Preparing));
        assert_eq!(app.mix_begins(), Some(160_000));
        assert!(!fresh.is_over());
        drop(app.dispatch(Message::MixMade {
            request: fresh,
            from: "a".into(),
            id: "b".into(),
            result: Err("retry".into()),
            mix: MixSlot::default(),
        }));
        assert!(matches!(stage(&app), Stage::Listening));
        drop(app.dispatch(Message::MixChosen {
            request,
            from: "a".into(),
            id: "b".into(),
            result: Err("late".into()),
            choice: ChoiceSlot::default(),
        }));
        assert!(matches!(stage(&app), Stage::Listening));
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn another_length_asks_for_another_mix() {
        let mut app = mixing().await;
        let _ = app.prepare_transition();
        assert!(matches!(stage(&app), Stage::Preparing));
        let _ = app.update_settings(Message::SetMixLength(am_config::MixLength::Long));
        let _ = app.prepare_transition();
        assert!(matches!(stage(&app), Stage::Listening));
        let passage = app.upcoming_song.as_ref().map(|song| song.passage);
        assert_eq!(passage, Some(Passage::AutoMix(MixLength::Long)));
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn automix_prepares_an_ordered_album_without_blending_it() {
        let mut app = mixing().await;
        let mut first = song("a");
        first.album = "Record".into();
        first.track_number = Some(1);
        let mut second = song("b");
        second.album = first.album.clone();
        second.track_number = Some(2);
        app.now = Some(first.clone());
        app.queue = vec![first, second];
        app.position_ms = 199_000;
        // A failed blend for the old order arrives before the next progress update.
        let _ = app.mix_made("a", "b".into(), Ok(()), &MixSlot::default());
        let next = app.upcoming_song.as_ref().unwrap();
        assert_eq!(next.passage, Passage::Gapless);
        assert!(matches!(next.stage, Stage::Preparing));
        assert!(next.leaves.is_none());

        let _ = app.update_settings(Message::ToggleGapless);
        assert!(app.passes_to().is_none());
        app.queue[1].track_number = Some(4);
        assert!(app.passes_to().is_some_and(|(_, p)| p.mixes()));
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn gapless_toggle_gates_passage_and_preload_count_clamps() {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        let (current, next) = (song("a"), song("b"));
        assert_eq!(app.passage(&current, &next), Some(Passage::Gapless));
        let _ = app.update_settings(Message::ToggleGapless);
        assert_eq!(app.passage(&current, &next), None);
        app.services.config.lock().audio.output_mode = am_config::OutputMode::Exclusive;
        assert_eq!(app.passage(&current, &next), None);
        let _ = app.update_settings(Message::ToggleGapless);
        assert_eq!(app.passage(&current, &next), Some(Passage::Gapless));

        let _ = app.update_settings(Message::SetPreloadCount(9));
        assert_eq!(app.config().apple_music.preload_count, 5);
        let _ = app.update_settings(Message::SetPreloadCount(0));
        assert_eq!(app.config().apple_music.preload_count, 0);
        assert_eq!(app.preloader.stats().entries, 0);
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn format_mode_and_device_changes_invalidate_preloader_even_while_loading() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listener");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let Ok(n) = socket.read(&mut buf).await else {
                        return;
                    };
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let raw_path = req.split_whitespace().nth(1).unwrap_or_default();
                    let path = raw_path.split('?').next().unwrap_or(raw_path).to_string();
                    let (status, ctype, body) = if path.starts_with("/v1/catalog/") {
                        let id = path.split('/').next_back().unwrap_or("1");
                        let body = serde_json::json!({"data": [{
                            "id": id,
                            "type": "songs",
                            "attributes": {"extendedAssetUrls": {
                                "enhancedHls": format!("http://{addr}/master-{id}.m3u8")
                            }}
                        }]})
                        .to_string()
                        .into_bytes();
                        ("200 OK", "application/json", body)
                    } else if path.starts_with("/master-") {
                        let body = b"#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"audio-alac-stereo-48000-16\"\n#EXT-X-STREAM-INF:BANDWIDTH=128000,AUDIO=\"audio-alac-stereo-48000-16\"\nmedia.m3u8\n".to_vec();
                        ("200 OK", "application/vnd.apple.mpegurl", body)
                    } else if path == "/media.m3u8" {
                        let body = b"#EXTM3U\n#EXTINF:6.0,\nseg0.mp4\n".to_vec();
                        ("200 OK", "application/vnd.apple.mpegurl", body)
                    } else if path == "/seg0.mp4" {
                        ("200 OK", "application/octet-stream", b"seg".to_vec())
                    } else {
                        ("404 Not Found", "text/plain", b"missing".to_vec())
                    };
                    let header = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(header.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                });
            }
        });

        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        let client = Arc::new(
            am_applemusic::AppleClient::new(am_applemusic::ClientConfig {
                host: format!("http://{addr}"),
                ..Default::default()
            })
            .expect("client"),
        );
        app.services.config.lock().audio.device = Some("dac-a".into());
        app.services.config.lock().apple_music.format = am_core::AudioFormat::HiRes;
        let populate = |app: &App| {
            let ctx = app.preload_context();
            app.preloader.sync_window(
                &[am_applemusic::PreloadRequest {
                    song_id: "1".into(),
                    tier: am_applemusic::PreloadTier::Warm,
                }],
                &ctx,
                client.clone(),
                app.services.key_source.clone(),
                None,
            );
        };
        let wait_ready = |app: &App| {
            let preloader = app.preloader.clone();
            async move {
                tokio::time::timeout(Duration::from_secs(5), async {
                    loop {
                        let stats = preloader.stats();
                        if stats.entries == 1 && stats.in_flight == 0 {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(15)).await;
                    }
                })
                .await
                .expect("entry cached");
            }
        };

        populate(&app);
        wait_ready(&app).await;
        app.loading.begin();
        drop(app.update_settings(Message::SetFormat(am_core::AudioFormat::Lossless)));
        assert_eq!(app.preloader.stats().entries, 0);

        populate(&app);
        wait_ready(&app).await;
        drop(app.update_settings(Message::ToggleBitPerfect));
        assert_eq!(app.preloader.stats().entries, 0);

        populate(&app);
        wait_ready(&app).await;
        drop(app.update(Message::SelectDevice(Some("dac-b".into()))));
        assert_eq!(app.preloader.stats().entries, 0);

        // Preload=Off stays untouched with zero entries and zero background work.
        let _ = app.update_settings(Message::SetPreloadCount(0));
        app.sync_preloader();
        assert_eq!(app.preloader.stats().entries, 0);
        assert_eq!(app.preloader.stats().in_flight, 0);
        assert_eq!(app.preloader.stats().window, 0);

        app.services.engine.shutdown();
        server.abort();
    }
}
