//! Session-only macOS output. AVKit owns receiver discovery and routing.
//! The same AVPlayer stays selected across pauses and changes of track.
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use super::{
    AudioSink, DeviceFormat, DeviceInfo, OpenMode, OpenRequest, OutputError, Packer, SinkCaps,
};
use am_core::SampleKind;

/// Internal device key. It is never enumerated as local hardware or persisted.
pub const KEY: &str = "avkit:airplay";
pub const MAC_KEY: &str = "coreaudio:airplay";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Player,
    Mac,
}

impl Route {
    pub fn key(self) -> &'static str {
        match self {
            Self::Player => KEY,
            Self::Mac => MAC_KEY,
        }
    }
}

pub fn is_route(key: Option<&str>) -> bool {
    matches!(key, Some(KEY | MAC_KEY))
}
const RATE: u32 = 44_100;
const CHANNELS: usize = 2;

fn format() -> DeviceFormat {
    DeviceFormat::new(SampleKind::F32, RATE, CHANNELS as u8)
}

pub(super) fn device(key: &str) -> DeviceInfo {
    DeviceInfo {
        key: key.into(),
        name: "AirPlay".into(),
        is_default: false,
        formats: vec![format()],
        max_channels: CHANNELS as u8,
        exclusive_capable: false,
        open_modes: vec![OpenMode::Shared],
    }
}

unsafe extern "C" {
    fn am_airplay_choose(mode: i32, context: *mut c_void, finish: extern "C" fn(*mut c_void, i32));
    fn am_airplay_start(token: u64);
    fn am_airplay_pause(token: u64);
    fn am_airplay_discard(token: u64, resume: bool);
    fn am_airplay_close();
}

type Selection = Result<Option<Route>, &'static str>;
type Completion = Box<dyn FnOnce(Selection) + Send>;

/// The callback runs on the main queue only on confirmation or error.
pub fn choose(route: Option<Route>, callback: impl FnOnce(Selection) + Send + 'static) {
    extern "C" fn finish(context: *mut c_void, answer: i32) {
        // SAFETY: the sheet consumes this allocation exactly once, including on cancel.
        let callback = unsafe { Box::from_raw(context.cast::<Completion>()) };
        let result = match answer {
            0 => Ok(None),
            1 => Ok(Some(Route::Player)),
            3 => match super::coreaudio::airplay_output() {
                Some(_) => Ok(Some(Route::Mac)),
                None => Err("Choose an AirPlay speaker in Control Center → Sound first, then click Use Mac Route."),
            },
            2 => return,
            _ => Err("Cannot open the AirPlay picker. Close other dialogs and try again."),
        };
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| callback(result)));
    }
    let context = Box::into_raw(Box::new(Box::new(callback) as Completion));
    // SAFETY: the context is owned by finish. AppKit work is dispatched to the main queue.
    let mode = match route {
        None => 0,
        Some(Route::Player) => 1,
        Some(Route::Mac) => 3,
    };
    unsafe { am_airplay_choose(mode, context.cast(), finish) };
}

pub fn close() {
    // SAFETY: player teardown runs on the main queue.
    unsafe { am_airplay_close() };
}

struct Feed {
    token: u64,
    packer: Mutex<Box<dyn Packer>>,
    volume: Arc<AtomicU32>,
    running: AtomicBool,
    written: AtomicU64,
    missed: AtomicU64,
    error: Mutex<Option<String>>,
}

impl Feed {
    fn fill(&self, samples: &mut [f32]) -> usize {
        samples.fill(0.0);
        let Ok(mut packer) = self.packer.lock() else {
            return 0;
        };
        if !self.running.load(Ordering::Acquire) {
            return 0;
        }
        let frames = samples.len() / CHANNELS;
        // SAFETY: Rust floats can represent all bit patterns. The packer fills
        // interleaved native-endian F32 and has exclusive access during fill.
        let bytes = unsafe {
            std::slice::from_raw_parts_mut(
                samples.as_mut_ptr().cast::<u8>(),
                std::mem::size_of_val(samples),
            )
        };
        let got = packer.fill(bytes, frames).min(frames);
        let gain = f32::from_bits(self.volume.load(Ordering::Relaxed));
        for sample in &mut samples[..got * CHANNELS] {
            *sample = (*sample * gain).clamp(-1.0, 1.0);
        }
        samples[got * CHANNELS..].fill(0.0);
        self.written.fetch_add(got as u64, Ordering::Relaxed);
        self.missed
            .fetch_add((frames - got) as u64, Ordering::Relaxed);
        got
    }
}

// A late delegate call can only address its own live feed, even if another
// song has already replaced the sink. No Rust pointers are retained by AVKit.
static CURRENT: Mutex<Weak<Feed>> = Mutex::new(Weak::new());
static NEXT: AtomicU64 = AtomicU64::new(1);

fn current(token: u64) -> Option<Arc<Feed>> {
    CURRENT
        .lock()
        .ok()?
        .upgrade()
        .filter(|feed| feed.token == token)
}

#[no_mangle]
unsafe extern "C" fn am_airplay_render(token: u64, out: *mut f32, frames: usize) -> usize {
    // SAFETY: AMStream passes one aligned, writable chunk of its private ring.
    let samples = unsafe { std::slice::from_raw_parts_mut(out, frames * CHANNELS) };
    samples.fill(0.0);
    if let Some(feed) = current(token) {
        if let Ok(got) =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| feed.fill(samples)))
        {
            return got;
        } else {
            samples.fill(0.0);
            if let Ok(mut error) = feed.error.lock() {
                *error = Some("AirPlay audio mixing failed".into());
            }
        }
    }
    0
}

#[no_mangle]
unsafe extern "C" fn am_airplay_error(token: u64, reason: *const c_char) {
    if let Some(feed) = current(token) {
        // SAFETY: the native caller holds its error string until this returns.
        let reason = unsafe { CStr::from_ptr(reason) }.to_string_lossy();
        if let Ok(mut error) = feed.error.lock() {
            *error = Some(format!("AirPlay: {reason}"));
        }
    }
}

pub(super) fn open(
    request: &OpenRequest,
    packer: Box<dyn Packer>,
) -> Result<Box<dyn AudioSink>, OutputError> {
    if request.mode != OpenMode::Shared {
        return Err(OutputError::ModeUnsupported("AirPlay".into(), request.mode));
    }
    if request.samples != SampleKind::F32 {
        return Err(OutputError::FormatRejected(request.format));
    }
    if request.device.as_deref() == Some(MAC_KEY) {
        let id = super::coreaudio::airplay_output().ok_or(OutputError::Unavailable(
            "AirPlay disconnected. Select the receiver in Control Center → Sound.",
        ))?;
        return super::shared::open_airplay(request, packer, id);
    }
    let feed = Arc::new(Feed {
        token: NEXT.fetch_add(1, Ordering::Relaxed),
        packer: Mutex::new(packer),
        volume: request.volume.clone(),
        running: AtomicBool::new(false),
        written: AtomicU64::new(0),
        missed: AtomicU64::new(0),
        error: Mutex::new(None),
    });
    let mut slot = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    if slot
        .upgrade()
        .is_some_and(|f| f.running.load(Ordering::Acquire))
    {
        return Err(OutputError::DeviceBusy);
    }
    *slot = Arc::downgrade(&feed);
    Ok(Box::new(AirPlaySink(feed)))
}

struct AirPlaySink(Arc<Feed>);

impl Drop for AirPlaySink {
    fn drop(&mut self) {
        self.0.running.store(false, Ordering::Release);
        self.discard_buffered();
    }
}

impl AudioSink for AirPlaySink {
    fn format(&self) -> DeviceFormat {
        format()
    }
    fn caps(&self) -> SinkCaps {
        SinkCaps {
            format_matches_source: false,
            path_untouched: false,
            exclusive: false,
            open_mode: OpenMode::Shared,
        }
    }
    // AVKit does not expose the receiver's actual end-to-end latency.
    fn latency_ms(&self) -> f32 {
        f32::NAN
    }
    fn is_running(&self) -> bool {
        self.0.running.load(Ordering::Acquire) && self.last_error().is_none()
    }
    fn start(&mut self) -> Result<(), OutputError> {
        if !self.0.running.swap(true, Ordering::AcqRel) {
            // SAFETY: the main queue receives only a numeric generation.
            unsafe { am_airplay_start(self.0.token) };
        }
        Ok(())
    }
    fn stop(&mut self) -> Result<(), OutputError> {
        if self.0.running.swap(false, Ordering::AcqRel) {
            // SAFETY: a delayed pause cannot stop a replacement feed.
            unsafe { am_airplay_pause(self.0.token) };
        }
        Ok(())
    }
    fn discard_buffered(&mut self) {
        // SAFETY: the native side checks ownership before touching the player.
        unsafe { am_airplay_discard(self.0.token, self.is_running()) };
    }
    fn frames_written(&self) -> u64 {
        self.0.written.load(Ordering::Relaxed)
    }
    fn underruns(&self) -> u64 {
        self.0.missed.load(Ordering::Relaxed)
    }
    fn describe(&self) -> String {
        "AirPlay · 44.1 kHz stereo".into()
    }
    fn last_error(&self) -> Option<String> {
        self.0
            .error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_only_and_silent_until_started() {
        let device = super::super::find_for(OpenMode::Shared, Some(KEY))
            .unwrap()
            .unwrap();
        assert!(!device.can_open(OpenMode::Exclusive));
        let mut request = OpenRequest::new(format(), OpenMode::Exclusive, 512);
        request.device = Some(KEY.into());
        assert!(open(&request, Box::new(|_: &mut [u8], _| 0)).is_err());
        request.mode = OpenMode::Shared;
        request.volume.store(0.5_f32.to_bits(), Ordering::Relaxed);
        let sink = super::super::open(
            &request,
            Box::new(|out: &mut [u8], _: usize| {
                out[..4].copy_from_slice(&0.5_f32.to_ne_bytes());
                out[4..8].copy_from_slice(&(-0.5_f32).to_ne_bytes());
                1
            }),
        )
        .unwrap();
        assert!(!sink.caps().bit_perfect());
        let feed = CURRENT.lock().unwrap().upgrade().unwrap();
        let mut data = [1.0; 4];
        assert_eq!(feed.fill(&mut data), 0);
        assert_eq!(data, [0.0; 4]);
        feed.running.store(true, Ordering::Release);
        assert_eq!(feed.fill(&mut data), 1);
        assert_eq!(data, [0.25, -0.25, 0.0, 0.0]);
        assert_eq!((sink.frames_written(), sink.underruns()), (1, 1));
        feed.running.store(false, Ordering::Release);
        drop(sink);
        let token = feed.token;
        drop(feed);
        assert!(current(token).is_none());
    }
}
