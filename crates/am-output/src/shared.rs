//! `cpal`-backed shared-mode stream.
//!
//! Shared mode is the portable default: it cooperates with the OS mixer, which
//! also means the OS may resample and re-quantise. That is why the engine treats a
//! shared sink as "not bit-perfect" regardless of matching formats.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

use am_core::SampleKind;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};

use super::{
    AudioSink, DeviceFormat, DeviceInfo, OpenMode, OpenRequest, OutputError, Packer, SinkCaps,
};

/// `cpal` cannot express 24-bit samples, so they are carried in the next size up
/// with the value left-shifted to the most significant bits.
pub fn container_kind(kind: SampleKind) -> SampleKind {
    match kind {
        SampleKind::S24 => SampleKind::S32,
        other => other,
    }
}

fn err_cb(err: cpal::StreamError) {
    tracing::error!(%err, "cpal stream error");
}

/// Whether the stream ends with `err`. The other systems go on after a passing
/// error, such as one of ALSA, while Android closes the stream for any.
fn is_lost(err: &cpal::StreamError) -> bool {
    cfg!(target_os = "android") || matches!(err, cpal::StreamError::DeviceNotAvailable)
}

/// Writes `src` (in `kind`) into `dst` (a different sample type).
pub fn write_converted<T>(src: &[u8], kind: SampleKind, dst: &mut [T], gain: f32)
where
    T: SizedSample + FromSample<f32>,
{
    let width = kind.bytes();
    for (slot, chunk) in dst.iter_mut().zip(src.chunks_exact(width)) {
        *slot = T::from_sample(super::fmt::to_f32(chunk, kind) * gain);
    }
}

/// How much sound is kept ready. On Linux the number of frames would be a very short
/// time at the highest rates, and the sound would break as soon as the processor is
/// busy: there the library's own tenth of a second is used, whatever the rate.
fn buffer_size(frames: u32) -> cpal::BufferSize {
    if frames == 0 || cfg!(target_os = "linux") {
        cpal::BufferSize::Default
    } else {
        cpal::BufferSize::Fixed(frames)
    }
}

/// The rates of music between `lowest` and `highest`, and `highest` itself: a mixer
/// that takes any rate tells only the two ends.
fn rates(lowest: u32, highest: u32) -> Vec<u32> {
    const MUSIC: [u32; 6] = [44_100, 48_000, 88_200, 96_000, 176_400, 192_000];
    let mut rates: Vec<u32> = MUSIC
        .into_iter()
        .filter(|rate| (lowest..highest).contains(rate))
        .collect();
    rates.push(highest);
    rates
}

/// The packer, kept by whoever opens the stream too: a device may refuse the first try.
type SharedPacker = Arc<Mutex<Box<dyn Packer>>>;

/// What the callbacks and the sink have in common.
#[derive(Clone)]
struct Feed {
    frames: Arc<AtomicU64>,
    underruns: Arc<AtomicU64>,
    running: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    volume: Arc<std::sync::atomic::AtomicU32>,
    packer: SharedPacker,
}

/// One way to ask the device for a stream.
type Attempt = (cpal::StreamConfig, DeviceFormat);

/// What to ask for, best first: the format of the song, the one the device says it
/// uses, and another one it declares. Each with our buffer and then with its own,
/// which on a Mac is the only one some outputs take.
fn attempts(formats: &[(u16, DeviceFormat)], frames: u32) -> Vec<Attempt> {
    let sizes = [buffer_size(frames), cpal::BufferSize::Default];
    let mut attempts: Vec<Attempt> = Vec::new();
    for &(channels, format) in formats {
        for buffer_size in sizes {
            let config = cpal::StreamConfig {
                channels,
                sample_rate: cpal::SampleRate(format.sample_rate),
                buffer_size,
            };
            if !attempts.contains(&(config.clone(), format)) {
                attempts.push((config, format));
            }
        }
    }
    attempts
}

/// The first attempt that the device takes, or why it refused the last one.
fn first_taken<S>(
    attempts: Vec<Attempt>,
    mut open: impl FnMut(&cpal::StreamConfig, DeviceFormat) -> Result<S, String>,
) -> Result<(S, cpal::StreamConfig, DeviceFormat), String> {
    let mut refusal = String::from("the device declares no format");
    for (config, format) in attempts {
        match open(&config, format) {
            Ok(stream) => return Ok((stream, config, format)),
            Err(error) => {
                refusal = format!(
                    "{error} ({} Hz, {} ch, buffer {:?})",
                    format.sample_rate, config.channels, config.buffer_size
                );
                tracing::warn!(%refusal, "the output refused");
            }
        }
    }
    Err(refusal)
}

/// Builds a typed stream whose sample type is chosen by `T`.
fn build_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    source_kind: SampleKind,
    feed: &Feed,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    let f_cb = feed.frames.clone();
    let u_cb = feed.underruns.clone();
    let r_cb = feed.running.clone();
    let v_cb = feed.volume.clone();
    let packer = feed.packer.clone();
    let sample_bytes = source_kind.bytes();
    let channels = usize::from(config.channels);
    let frame_bytes = sample_bytes * channels;
    // Reused across callbacks: allocating in the audio callback can cause dropouts.
    let mut scratch = Vec::<u8>::new();
    let mut raised = false;

    let alive_err = feed.alive.clone();
    let error_slot = feed.error.clone();
    let stream = device
        .build_output_stream::<T, _, _>(
            config,
            move |data: &mut [T], _info| {
                if !raised {
                    raised = true;
                    super::priority::first();
                }
                // Many Linux devices ignore the pause, and nobody says so: the
                // callback goes on, and must neither play nor use up the song.
                if !r_cb.load(Ordering::Relaxed) {
                    data.fill(T::from_sample(0.0f32));
                    return;
                }
                // The packer always speaks the source format; convert to the
                // device sample type only on this final hop.
                // `data` is interleaved samples, so the frame count needs dividing.
                let frames = data.len() / channels.max(1);
                let bytes = frames * frame_bytes;
                if scratch.len() < bytes {
                    scratch.resize(bytes, 0);
                }
                // Only this callback ever takes it, so it never waits.
                let mut packer = packer.lock().unwrap_or_else(PoisonError::into_inner);
                let got = packer.fill(&mut scratch[..bytes], frames);
                if got < frames {
                    u_cb.fetch_add((frames - got) as u64, Ordering::Relaxed);
                }
                let gain = f32::from_bits(v_cb.load(Ordering::Relaxed));
                write_converted(&scratch[..got * frame_bytes], source_kind, data, gain);
                // Silence the frames the packer could not supply.
                for slot in data.iter_mut().skip(got * channels) {
                    *slot = T::from_sample(0.0f32);
                }
                f_cb.fetch_add(got as u64, Ordering::Relaxed);
            },
            move |err| {
                let lost = is_lost(&err);
                err_cb(err);
                if !lost {
                    return;
                }
                alive_err.store(false, Ordering::Release);
                let mut slot = error_slot.lock().unwrap_or_else(PoisonError::into_inner);
                if slot.is_none() {
                    *slot = Some("audio stream disconnected".to_string());
                }
            },
            None,
        )
        .map_err(|e| e.to_string())?;
    Ok(stream)
}

/// The host of `cpal`, with COM kept running on Windows.
///
/// `cpal` keeps one device enumerator for the whole program, but initialises COM only
/// for the thread that asks. When the last such thread ends, COM unloads and the next
/// call reaches an object that is gone: an access violation.
fn host() -> cpal::Host {
    #[cfg(windows)]
    crate::wasapi::keep_com_running();
    cpal::default_host()
}

/// A resolved default comes back from the engine as an explicit key.
/// Only use the current default when that key still matches.
fn open_device(host: &cpal::Host, key: Option<&str>) -> Result<cpal::Device, OutputError> {
    let default = host.default_output_device();
    let Some(key) = key else {
        return default.ok_or(OutputError::NoDevice);
    };
    if let Some(device) = default.filter(|d| device_key(d).is_ok_and(|k| k == key)) {
        return Ok(device);
    }
    host.output_devices()
        .map_err(|e| OutputError::Backend {
            backend: "cpal",
            message: e.to_string(),
        })?
        .find(|d| device_key(d).is_ok_and(|k| k == key))
        .ok_or_else(|| OutputError::DeviceNotFound(key.to_owned()))
}

/// Opens a shared stream.
///
/// The requested format is used verbatim when the device supports it; otherwise the
/// device default is used and reported back through [`AudioSink::format`].
pub fn open(
    request: &OpenRequest,
    packer: Box<dyn Packer>,
) -> Result<Box<dyn AudioSink>, OutputError> {
    let host = host();
    let device = open_device(&host, request.device.as_deref())?;
    open_on(request, packer, device, true)
}

// Open the enumerated HAL device, not a DefaultOutput unit that would follow
// the default back to the Mac if the receiver disappears.
#[cfg(target_os = "macos")]
pub(crate) fn open_airplay(
    request: &OpenRequest,
    packer: Box<dyn Packer>,
    id: u32,
) -> Result<Box<dyn AudioSink>, OutputError> {
    let device = host()
        .devices()
        .map_err(|_| OutputError::NoDevice)?
        .find(|device| {
            let cpal::platform::DeviceInner::CoreAudio(mac) = device.as_inner();
            mac.audio_device_id() == id
        })
        .ok_or(OutputError::Unavailable(
            "The selected AirPlay speaker disconnected.",
        ))?;
    let mut request = request.clone();
    request.format = DeviceFormat::new(SampleKind::F32, 44_100, 2);
    request.buffer_frames = 0;
    open_on(&request, packer, device, false)
}

fn open_on(
    request: &OpenRequest,
    packer: Box<dyn Packer>,
    device: cpal::Device,
    autoplay: bool,
) -> Result<Box<dyn AudioSink>, OutputError> {
    let source_kind = request.samples;
    let chosen_kind = container_kind(request.format.sample_kind);

    let channels = u16::from(request.format.channels);
    let key = device_key(&device).unwrap_or_default();
    let known = taken().get(&key).cloned();
    let supported: Vec<_> = known.unwrap_or_else(|| {
        let configs = device.supported_output_configs();
        configs.map(Iterator::collect).unwrap_or_default()
    });
    let honoured = supported.iter().any(|range| {
        range.channels() == channels
            && range.min_sample_rate().0 <= request.format.sample_rate
            && range.max_sample_rate().0 >= request.format.sample_rate
            && format_kind(range.sample_format()) == chosen_kind
    });
    let mut formats = Vec::new();
    if honoured {
        formats.push((channels, request.format));
    }
    let default = device.default_output_config();
    if let Ok(default) = &default {
        let format = DeviceFormat::new(
            format_kind(default.sample_format()),
            default.sample_rate().0,
            default.channels() as u8,
        );
        formats.push((default.channels(), format));
    }
    // A Mac output whose own format `cpal` does not know still declares what it takes.
    if let Some(range) = supported.first() {
        let rate = request
            .format
            .sample_rate
            .clamp(range.min_sample_rate().0, range.max_sample_rate().0);
        let kind = format_kind(range.sample_format());
        let format = DeviceFormat::new(kind, rate, range.channels() as u8);
        formats.push((range.channels(), format));
    }

    let feed = Feed {
        frames: Arc::new(AtomicU64::new(0)),
        underruns: Arc::new(AtomicU64::new(0)),
        running: Arc::new(AtomicBool::new(autoplay)),
        alive: Arc::new(AtomicBool::new(true)),
        error: Arc::new(Mutex::new(None)),
        volume: request.volume.clone(),
        packer: Arc::new(Mutex::new(packer)),
    };

    let attempts = attempts(&formats, request.buffer_frames);
    let (stream, config, device_format) = first_taken(attempts, |config, format| {
        let build = match format.sample_kind {
            SampleKind::U8 => build_stream::<u8>,
            SampleKind::S16 => build_stream::<i16>,
            SampleKind::S24 | SampleKind::S32 => build_stream::<i32>,
            SampleKind::F32 => build_stream::<f32>,
            SampleKind::F64 => build_stream::<f64>,
        };
        build(&device, config, source_kind, &feed)
    })
    .map_err(|mut message| {
        // It may have changed: the next attempt asks it again.
        taken().remove(&key);
        if let Err(error) = &default {
            message = format!("{message}; {error}");
        }
        OutputError::Backend {
            backend: "cpal",
            message,
        }
    })?;
    if autoplay {
        stream.play().map_err(|e| OutputError::Backend {
            backend: "cpal",
            message: e.to_string(),
        })?;
    }

    Ok(Box::new(CpalSink {
        device_format,
        buffer_frames: match config.buffer_size {
            cpal::BufferSize::Fixed(frames) => frames,
            // A tenth of a second on Linux, about a hundredth elsewhere.
            cpal::BufferSize::Default if cfg!(target_os = "linux") => {
                device_format.sample_rate / 10
            }
            cpal::BufferSize::Default => device_format.sample_rate / 100,
        },
        stream,
        frames: feed.frames,
        underruns: feed.underruns,
        running: feed.running,
        alive: feed.alive,
        error: feed.error,
    }))
}

/// A stable key for a device, so settings survive restarts.
pub fn device_key(device: &cpal::Device) -> Result<String, OutputError> {
    device.name().map_err(|e| OutputError::Backend {
        backend: "cpal",
        message: e.to_string(),
    })
}

fn format_kind(f: cpal::SampleFormat) -> SampleKind {
    match f {
        cpal::SampleFormat::U8 => SampleKind::U8,
        cpal::SampleFormat::I16 => SampleKind::S16,
        cpal::SampleFormat::I32 => SampleKind::S32,
        cpal::SampleFormat::F32 => SampleKind::F32,
        cpal::SampleFormat::F64 => SampleKind::F64,
        cpal::SampleFormat::I8 => SampleKind::U8,
        cpal::SampleFormat::U16 => SampleKind::S16,
        cpal::SampleFormat::U32 => SampleKind::S32,
        _ => SampleKind::S16,
    }
}

/// The devices with their names only, which cost nothing. What a device takes has to
/// be asked to the device itself, and that takes up to a fifth of a second for each.
fn named() -> Result<Vec<(cpal::Device, DeviceInfo)>, OutputError> {
    let host = host();
    let default_key = host
        .default_output_device()
        .and_then(|d| device_key(&d).ok());
    let devices = host.output_devices().map_err(|e| OutputError::Backend {
        backend: "cpal",
        message: e.to_string(),
    })?;
    let named = devices.filter_map(|device| {
        let key = device_key(&device).ok()?;
        let is_default = default_key.as_deref() == Some(key.as_str());
        Some((device, device_info(key, is_default)))
    });
    Ok(named.collect())
}

fn device_info(key: String, is_default: bool) -> DeviceInfo {
    DeviceInfo {
        is_default,
        name: key.clone(),
        formats: Vec::new(),
        max_channels: 2,
        exclusive_capable: false,
        open_modes: vec![OpenMode::Shared],
        key,
    }
}

/// What each device said it takes, by its key. The answer takes from a fifth of a
/// second to some seconds, too long to ask it between a song and the next.
static TAKEN: LazyLock<Mutex<HashMap<String, Vec<cpal::SupportedStreamConfigRange>>>> =
    LazyLock::new(Default::default);

fn taken() -> MutexGuard<'static, HashMap<String, Vec<cpal::SupportedStreamConfigRange>>> {
    TAKEN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Adds to `info` what the device takes.
fn described((device, mut info): (cpal::Device, DeviceInfo)) -> DeviceInfo {
    let Ok(configs) = device.supported_output_configs() else {
        return info;
    };
    let configs: Vec<_> = configs.collect();
    taken().insert(info.key.clone(), configs.clone());
    let channels = configs.iter().map(|range| range.channels()).max();
    info.max_channels = channels.unwrap_or(2) as u8;
    info.formats = configs
        .iter()
        .flat_map(|range| {
            let kind = format_kind(range.sample_format());
            let channels = range.channels() as u8;
            rates(range.min_sample_rate().0, range.max_sample_rate().0)
                .into_iter()
                .map(move |rate| DeviceFormat::new(kind, rate, channels))
        })
        .collect();
    info
}

/// Lists shared-mode devices.
pub fn enumerate() -> Result<Vec<DeviceInfo>, OutputError> {
    Ok(named()?.into_iter().map(described).collect())
}

/// The device `wanted`, or the default one, without asking anything to the others.
pub fn find(wanted: Option<&str>) -> Result<Option<DeviceInfo>, OutputError> {
    if wanted.is_none() {
        // In CPAL, iterating output_devices probes the formats of every
        // candidate. On ALSA that can also open unrelated PCM devices.
        let Some(device) = host().default_output_device() else {
            return Ok(None);
        };
        let Ok(key) = device_key(&device) else {
            return Ok(None);
        };
        let default = described((device, device_info(key, true)));
        // Match the output_devices filter, including a default with no
        // usable output reported on a machine without a sound card.
        return Ok((!default.formats.is_empty()).then_some(default));
    }
    // An explicit choice can also be the key of another backend.
    let mut devices = named()?;
    let infos: Vec<_> = devices.iter().map(|(_, info)| info.clone()).collect();
    let Some(key) = super::wanted(&infos, wanted).map(|info| info.key.clone()) else {
        return Ok(None);
    };
    let at = devices.iter().position(|(_, info)| info.key == key);
    Ok(at.map(|at| described(devices.swap_remove(at))))
}

pub fn clear_device_cache() {
    taken().clear();
}

pub struct CpalSink {
    pub(crate) device_format: DeviceFormat,
    pub(crate) buffer_frames: u32,
    pub(crate) stream: cpal::Stream,
    pub(crate) frames: Arc<AtomicU64>,
    pub(crate) underruns: Arc<AtomicU64>,
    pub(crate) running: Arc<AtomicBool>,
    pub(crate) alive: Arc<AtomicBool>,
    pub(crate) error: Arc<Mutex<Option<String>>>,
}

// SAFETY: `cpal::Stream` is a handle to a thread plus raw pointers; it is created,
// used and dropped on the engine thread.
unsafe impl Send for CpalSink {}

impl Drop for CpalSink {
    /// Dropping a `cpal` stream does not always end it: on a Mac, one opened on a
    /// device chosen by name keeps itself alive (`cpal` 0.15 holds a clone of it
    /// for its disconnection listener) and goes on playing. It must be stopped.
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Err(error) = self.stream.pause() {
            tracing::debug!(%error, "the output did not stop");
        }
    }
}

impl AudioSink for CpalSink {
    fn format(&self) -> DeviceFormat {
        self.device_format
    }

    fn caps(&self) -> SinkCaps {
        SinkCaps {
            format_matches_source: false,
            path_untouched: false,
            exclusive: false,
            open_mode: OpenMode::Shared,
        }
    }

    fn latency_ms(&self) -> f32 {
        if self.device_format.sample_rate == 0 {
            return f32::NAN;
        }
        self.buffer_frames as f32 / self.device_format.sample_rate as f32 * 1000.0
    }

    fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed) && self.alive.load(Ordering::Acquire)
    }

    fn last_error(&self) -> Option<String> {
        self.error
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn start(&mut self) -> Result<(), OutputError> {
        self.running.store(true, Ordering::Relaxed);
        self.stream.play().map_err(|e| OutputError::Backend {
            backend: "cpal",
            message: e.to_string(),
        })
    }

    fn stop(&mut self) -> Result<(), OutputError> {
        self.running.store(false, Ordering::Relaxed);
        self.stream.pause().map_err(|e| OutputError::Backend {
            backend: "cpal",
            message: e.to_string(),
        })
    }

    fn frames_written(&self) -> u64 {
        self.frames.load(Ordering::Relaxed)
    }

    fn underruns(&self) -> u64 {
        self.underruns.load(Ordering::Relaxed)
    }

    fn describe(&self) -> String {
        format!(
            "cpal/shared {} Hz/{} ch/{}",
            self.device_format.sample_rate,
            self.device_format.channels,
            self.device_format.sample_kind.as_str()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires an audio device"]
    fn a_paused_stream_takes_nothing_more() {
        let taken = Arc::new(AtomicU64::new(0));
        let count = taken.clone();
        let silence = move |out: &mut [u8], frames: usize| {
            out.fill(0);
            count.fetch_add(frames as u64, Ordering::Relaxed);
            frames
        };
        let format = DeviceFormat::new(SampleKind::S16, 48_000, 2);
        let request = OpenRequest::new(format, OpenMode::Shared, 1024);
        let mut sink = open(&request, Box::new(silence)).expect("audio device");
        let wait = || std::thread::sleep(std::time::Duration::from_millis(400));
        wait();
        sink.stop().expect("stop");
        wait();
        let before = taken.load(Ordering::Relaxed);
        wait();
        assert!(before > 0 && taken.load(Ordering::Relaxed) == before);
        sink.start().expect("start");
        wait();
        assert!(taken.load(Ordering::Relaxed) > before);
    }

    /// A new sink replaces the old one when the next song has another format.
    /// The old one must not go on taking the song, or it plays twice as fast.
    #[test]
    #[ignore = "requires an audio device"]
    fn a_dropped_stream_takes_nothing_more() {
        let taken = Arc::new(AtomicU64::new(0));
        let count = taken.clone();
        let silence = move |out: &mut [u8], frames: usize| {
            out.fill(0);
            count.fetch_add(frames as u64, Ordering::Relaxed);
            frames
        };
        let format = DeviceFormat::new(SampleKind::S16, 48_000, 2);
        let mut request = OpenRequest::new(format, OpenMode::Shared, 1024);
        // By name, as the engine asks for it: `cpal` handles that differently on a Mac.
        let device = host().default_output_device().expect("audio device");
        request.device = Some(device_key(&device).expect("name"));
        let sink = open(&request, Box::new(silence)).expect("audio device");
        let wait = || std::thread::sleep(std::time::Duration::from_millis(400));
        wait();
        drop(sink);
        wait();
        let before = taken.load(Ordering::Relaxed);
        wait();
        assert!(before > 0, "the stream never asked for sound");
        assert_eq!(taken.load(Ordering::Relaxed), before);
    }

    /// Some devices take less at a time than is asked of them.
    #[test]
    #[ignore = "requires an audio device"]
    fn a_device_that_refuses_the_buffer_still_plays() {
        let taken = Arc::new(AtomicU64::new(0));
        let count = taken.clone();
        let silence = move |out: &mut [u8], frames: usize| {
            out.fill(0);
            count.fetch_add(frames as u64, Ordering::Relaxed);
            frames
        };
        let format = DeviceFormat::new(SampleKind::S16, 44_100, 2);
        // More than any device takes.
        let request = OpenRequest::new(format, OpenMode::Shared, 1 << 24);
        let _sink = open(&request, Box::new(silence)).expect("audio device");
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(taken.load(Ordering::Relaxed) > 0);
    }

    /// Every core has several threads that never rest, as in a heavy game.
    #[test]
    #[ignore = "requires an audio device and keeps the processor busy"]
    fn the_sound_is_on_time_on_a_busy_computer() {
        use std::time::{Duration, Instant};

        let latest = Arc::new(AtomicU64::new(0));
        let (worst, mut before) = (latest.clone(), None::<Instant>);
        let silence = move |out: &mut [u8], frames: usize| {
            out.fill(0);
            if let Some(before) = before.replace(Instant::now()) {
                worst.fetch_max(before.elapsed().as_millis() as u64, Ordering::Relaxed);
            }
            frames
        };
        let format = DeviceFormat::new(SampleKind::S16, 48_000, 2);
        let request = OpenRequest::new(format, OpenMode::Shared, 2048);
        let mut sink = open(&request, Box::new(silence)).expect("audio device");
        std::thread::sleep(Duration::from_secs(1));
        latest.store(0, Ordering::Relaxed);
        let busy = Arc::new(AtomicBool::new(true));
        let cores = std::thread::available_parallelism().map_or(4, usize::from);
        let load: Vec<_> = (0..cores * 4)
            .map(|_| {
                let busy = busy.clone();
                std::thread::spawn(move || {
                    while busy.load(Ordering::Relaxed) {
                        std::hint::spin_loop();
                    }
                })
            })
            .collect();
        std::thread::sleep(Duration::from_secs(5));
        busy.store(false, Ordering::Relaxed);
        for thread in load {
            thread.join().expect("load");
        }
        sink.stop().expect("stop");
        let latest = latest.load(Ordering::Relaxed);
        println!("asked for sound every {latest} ms at worst");
        assert!((1..90).contains(&latest), "{latest} ms");
    }

    #[test]
    #[ignore = "requires an audio device"]
    fn the_device_found_alone_is_the_one_in_the_list() {
        let all = enumerate().expect("devices");
        let default = all.iter().find(|device| device.is_default);
        let begun = std::time::Instant::now();
        assert_eq!(find(None).expect("devices").as_ref(), default);
        println!("the default device was found in {:?}", begun.elapsed());
        if let Some(default) = default {
            let selected = open_device(&host(), Some(&default.key)).expect("resolved default");
            assert_eq!(device_key(&selected).expect("name"), default.key);
        }
        for device in &all {
            let found = find(Some(&device.key)).expect("devices");
            assert_eq!(found.map(|found| found.key), Some(device.key.clone()));
        }
        assert_eq!(find(Some("no such device")).expect("devices"), None);
    }

    #[test]
    fn conversion_applies_the_gain() {
        let source = [0x00u8, 0x40, 0x00, 0xc0];
        let mut out = [0f32; 2];
        write_converted(&source, SampleKind::S16, &mut out, 0.5);
        assert!((out[0] - 0.25).abs() < 1e-4, "{}", out[0]);
        assert!((out[1] + 0.25).abs() < 1e-4, "{}", out[1]);
    }

    #[test]
    fn a_mixer_that_takes_any_rate_takes_those_of_music() {
        assert!(rates(1, 384_000).contains(&44_100));
        assert_eq!(rates(1, 384_000).last(), Some(&384_000));
        assert_eq!(rates(48_000, 48_000), [48_000]);
        assert_eq!(rates(44_100, 96_000), [44_100, 48_000, 88_200, 96_000]);
    }

    #[test]
    fn only_a_lost_device_ends_the_stream() {
        let passing = cpal::BackendSpecificError {
            description: "`alsa::poll()` returned POLLERR".into(),
        };
        assert!(is_lost(&cpal::StreamError::DeviceNotAvailable));
        assert!(!is_lost(&passing.into()));
    }

    #[test]
    fn a_refused_buffer_leaves_the_device_its_own() {
        let format = DeviceFormat::new(SampleKind::F32, 48_000, 2);
        let (_, config, _) = first_taken(attempts(&[(2, format)], 2048), |config, _| match config
            .buffer_size
        {
            cpal::BufferSize::Fixed(_) => Err("no".into()),
            cpal::BufferSize::Default => Ok(()),
        })
        .expect("its own buffer");
        assert_eq!(config.buffer_size, cpal::BufferSize::Default);
    }

    #[test]
    fn a_refusal_says_what_was_asked() {
        let format = DeviceFormat::new(SampleKind::F32, 48_000, 2);
        let refused = first_taken(attempts(&[(2, format)], 2048), |_, _| {
            Err::<(), _>("no".into())
        });
        let message = refused.expect_err("refused");
        assert!(message.starts_with("no (48000 Hz, 2 ch"), "{message}");
    }

    #[test]
    fn s24_is_carried_as_s32() {
        assert_eq!(container_kind(SampleKind::S24), SampleKind::S32);
        assert_eq!(container_kind(SampleKind::S16), SampleKind::S16);
    }
}
