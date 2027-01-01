//! Control of the playback of another device, and handoff between devices.
//!
//! While another device is controlled, the player shows its queue and its song.
//! What was here is put aside in [`Aside`] and comes back afterwards.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use am_audio::{PathReport, Transport};
use am_connect::protocol::{is_elsewhere, window, DeviceStatus, MOST_TRACKS, SHOWN_TRACKS};
use am_connect::{
    ConnectConfig, ConnectEvent, ConnectHandle, ConnectManager, DeviceSummary, Failure,
    PlaybackProgress, PlaybackSnapshot, RemoteCommand, RepeatMode, TrackSummary, TransportState,
    TrustedPeer,
};
use am_core::Track;
use rust_glass::icon::Icon;
use tokio::sync::mpsc;

use crate::lang::{fill, tr};
use crate::session::SessionTransport;
use crate::{f32_to_ms, App, Message, PendingRestore, Repeat, StationPlayback, Task};

/// The position is sent again after this time even if nothing changed.
const PROGRESS_EVERY: Duration = Duration::from_secs(10);
/// A difference from the expected position that is a jump, not a delay.
const JUMP_MS: u64 = 1_500;
/// The volume just chosen here is not moved back by an older one on its way.
const VOLUME_SETTLES: Duration = Duration::from_millis(1_500);

type Events = mpsc::Receiver<ConnectEvent>;

#[derive(Debug, Clone)]
pub enum ConnectAction {
    /// A device chosen in the list: hands it the playback, or controls it when it
    /// already plays. Pairs first if needed.
    Select(String),
    /// Brings the playback of the controlled device here.
    PlayHere,
    /// Goes back to what was here. The other device goes on.
    StopControl,
    PairDevice,
    ClosePairing,
    PinChanged(String),
    SubmitPin,
    Unpair(String),
    SetEnabled(bool),
    SetDeviceName(String),
    Started {
        handle: ConnectHandle,
        events: Arc<parking_lot::Mutex<Option<Events>>>,
    },
    StartFailed(String),
}

/// What the pairing window shows.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Pairing {
    /// This device waits for another one to ask.
    Open,
    /// The code to type on the other device.
    Code { name: String, pin: String },
    /// The other device shows the code.
    Asks {
        name: String,
        input: String,
        error: Option<String>,
        /// Typed, and not answered yet.
        sent: bool,
    },
}

/// What was playing here, while another device is controlled.
#[derive(Debug, Clone)]
pub(crate) struct Aside {
    pub queue: Vec<Track>,
    pub queue_entries: crate::queue::Entries,
    pub queue_index: usize,
    pub unshuffled: Option<Vec<Track>>,
    pub shuffle: bool,
    pub repeat: Repeat,
    pub station: Option<StationPlayback>,
    pub queue_source: Option<String>,
    pub now: Option<Track>,
    pub position_ms: u64,
    volume: f32,
}

/// The device under control.
struct Remote {
    device_id: String,
    aside: Box<Aside>,
    /// Songs of its queue before the first one shown here.
    offset: usize,
    /// Position, when it was told and how fast it goes.
    clock: (u64, Instant, f32),
    volume_chosen: Option<Instant>,
}

/// What the devices that follow this one know.
struct Told {
    ids: Vec<am_core::Id>,
    offset: usize,
    /// The length of the whole queue.
    of: usize,
    source: Option<String>,
    progress: PlaybackProgress,
    at: Instant,
}

#[derive(Default)]
pub(crate) struct ConnectState {
    pub waker: Option<Arc<dyn Fn() + Send + Sync>>,
    pub handle: Option<ConnectHandle>,
    events: Option<Events>,
    starting: bool,
    pub start_error: Option<String>,
    pub devices: Vec<DeviceSummary>,
    pub trusted: Vec<TrustedPeer>,
    pub pairing: Option<Pairing>,
    /// The device chosen in the list, until it is connected.
    pub wanted: Option<String>,
    remote: Option<Remote>,
    transfer_to: Option<String>,
    taking: bool,
    told_status: Option<DeviceStatus>,
    told: Option<Told>,
    /// Counts what the window may have to show.
    changes: u64,
}

impl ConnectState {
    pub fn device_name(cfg: &am_config::ConnectConfig) -> String {
        cfg.device_name
            .clone()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(am_connect::default_device_name)
    }

    pub fn device(&self, device_id: &str) -> Option<&DeviceSummary> {
        self.devices.iter().find(|d| d.device_id == device_id)
    }

    /// The device under control.
    pub fn remote_id(&self) -> Option<&str> {
        self.remote.as_ref().map(|remote| remote.device_id.as_str())
    }

    pub fn aside(&self) -> Option<&Aside> {
        self.remote.as_ref().map(|remote| &*remote.aside)
    }

    fn name_of(&self, device_id: &str) -> String {
        self.device(device_id)
            .map_or_else(|| tr("Remote device").into(), |device| device.name.clone())
    }

    pub fn fingerprint(&self) -> u64 {
        self.changes
    }
}

fn to_transport(state: TransportState) -> Transport {
    match state {
        TransportState::Idle => Transport::Idle,
        TransportState::Playing => Transport::Playing,
        TransportState::Paused => Transport::Paused,
        TransportState::Ended => Transport::Ended,
    }
}

fn transport_state(transport: Transport) -> TransportState {
    match transport {
        Transport::Idle => TransportState::Idle,
        Transport::Playing => TransportState::Playing,
        Transport::Paused => TransportState::Paused,
        Transport::Ended => TransportState::Ended,
    }
}

fn to_repeat(mode: RepeatMode) -> Repeat {
    match mode {
        RepeatMode::Off => Repeat::Off,
        RepeatMode::All => Repeat::All,
        RepeatMode::One => Repeat::One,
    }
}

fn repeat_mode(repeat: Repeat) -> RepeatMode {
    match repeat {
        Repeat::Off => RepeatMode::Off,
        Repeat::All => RepeatMode::All,
        Repeat::One => RepeatMode::One,
    }
}

/// Where a song is `since` after it was at `position_ms`.
fn moved_on(position_ms: u64, since: Duration, speed: f32) -> u64 {
    position_ms.saturating_add((since.as_secs_f64() * 1_000.0 * f64::from(speed)) as u64)
}

/// Whether the other devices have to be told, given what they know.
fn is_news(told: &PlaybackProgress, since: Duration, now: &PlaybackProgress) -> bool {
    if since >= PROGRESS_EVERY {
        return now.transport == TransportState::Playing;
    }
    let expected = if told.transport == TransportState::Playing {
        moved_on(told.position_ms, since, told.speed)
    } else {
        told.position_ms
    };
    let same = PlaybackProgress {
        position_ms: now.position_ms,
        ..told.clone()
    };
    same != *now || expected.abs_diff(now.position_ms) > JUMP_MS
}

impl App {
    pub(crate) fn is_remote_controlling(&self) -> bool {
        self.connect.remote.is_some()
    }

    // ---- On, off, and what arrives ----

    /// Follows the setting, then handles what arrived. Runs on every tick.
    pub(crate) fn poll_connect(&mut self) -> Task<Message> {
        let enabled = self.services.config.lock().connect.enabled;
        if !enabled {
            if self.connect.handle.is_some() {
                return self.stop_connect();
            }
            return Task::none();
        }
        if self.connect.handle.is_none() {
            return self.start_connect();
        }
        let mut tasks = Vec::new();
        for _ in 0..64 {
            let Some(Ok(event)) = self.connect.events.as_mut().map(|rx| rx.try_recv()) else {
                break;
            };
            self.connect.changes += 1;
            tasks.push(self.connect_event(event));
        }
        self.follow_remote_clock();
        self.tell_devices(false);
        Task::batch(tasks)
    }

    fn start_connect(&mut self) -> Task<Message> {
        if self.connect.starting || self.connect.start_error.is_some() {
            return Task::none();
        }
        self.connect.starting = true;
        let cfg = self.services.config.lock().connect.clone();
        let config = ConnectConfig {
            data_dir: self.services.paths.data_dir.clone(),
            device_name: ConnectState::device_name(&cfg),
            port: cfg.port,
            // The tests introduce the devices to each other.
            discovery: !cfg!(test),
        };
        let waker = self.connect.waker.clone();
        Task::perform(ConnectManager::spawn(config, waker), |started| {
            Message::Connect(match started {
                Ok((handle, events)) => ConnectAction::Started {
                    handle,
                    events: Arc::new(parking_lot::Mutex::new(Some(events))),
                },
                Err(error) => ConnectAction::StartFailed(error.to_string()),
            })
        })
    }

    /// Closes the port and every connection.
    fn stop_connect(&mut self) -> Task<Message> {
        let task = self.leave_remote();
        if let Some(handle) = self.connect.handle.take() {
            handle.shutdown();
        }
        self.connect = ConnectState {
            waker: self.connect.waker.take(),
            changes: self.connect.changes + 1,
            ..Default::default()
        };
        task
    }

    pub(crate) fn update_connect(&mut self, action: ConnectAction) -> Task<Message> {
        self.connect.changes += 1;
        match action {
            ConnectAction::Started { handle, events } => {
                self.connect.starting = false;
                // Switched off while it was starting.
                if !self.services.config.lock().connect.enabled {
                    handle.shutdown();
                    return Task::none();
                }
                self.connect.events = events.lock().take();
                self.connect.handle = Some(handle);
            }
            ConnectAction::StartFailed(error) => {
                self.connect.starting = false;
                self.error = Some(fill(
                    "Control between devices did not start: {0}",
                    &[&error],
                ));
                self.connect.start_error = Some(error);
            }
            ConnectAction::SetEnabled(enabled) => {
                self.services.config.lock().connect.enabled = enabled;
                self.connect.start_error = None;
                return self.poll_connect();
            }
            ConnectAction::SetDeviceName(name) => {
                let name = name.trim().to_string();
                let name = {
                    let mut config = self.services.config.lock();
                    config.connect.device_name = (!name.is_empty()).then_some(name);
                    ConnectState::device_name(&config.connect)
                };
                if let Some(handle) = &self.connect.handle {
                    handle.rename(&name);
                }
            }
            ConnectAction::Select(device_id) => return self.select_device(device_id),
            ConnectAction::PlayHere => {
                if let (Some(handle), Some(id)) = (&self.connect.handle, self.connect.remote_id()) {
                    handle.take(id);
                    self.connect.taking = true;
                }
            }
            ConnectAction::StopControl => return self.leave_remote(),
            ConnectAction::PairDevice => {
                if let Some(handle) = &self.connect.handle {
                    handle.open_pairing();
                    self.connect.pairing = Some(Pairing::Open);
                }
            }
            ConnectAction::ClosePairing => {
                let pairing = self.connect.pairing.take();
                if let (Some(handle), Some(pairing)) = (&self.connect.handle, pairing) {
                    if matches!(pairing, Pairing::Asks { .. }) {
                        handle.stop_asking();
                        self.connect.wanted = None;
                    } else {
                        handle.close_pairing();
                    }
                }
            }
            ConnectAction::PinChanged(typed) => {
                if let Some(Pairing::Asks { input, error, .. }) = &mut self.connect.pairing {
                    *input = typed.chars().filter(char::is_ascii_digit).take(6).collect();
                    *error = None;
                }
            }
            ConnectAction::SubmitPin => {
                let handle = self.connect.handle.as_ref();
                if let (Some(handle), Some(Pairing::Asks { input, sent, .. })) =
                    (handle, &mut self.connect.pairing)
                {
                    if input.len() == 6 && !*sent {
                        handle.type_pin(input);
                        *sent = true;
                    }
                }
            }
            ConnectAction::Unpair(device_id) => {
                if let Some(handle) = &self.connect.handle {
                    handle.unpair(&device_id);
                }
            }
        }
        Task::none()
    }

    fn connect_event(&mut self, event: ConnectEvent) -> Task<Message> {
        match event {
            ConnectEvent::Devices(devices) => {
                self.connect.devices = devices;
                return self.devices_changed();
            }
            ConnectEvent::Trusted(trusted) => self.connect.trusted = trusted,
            ConnectEvent::NotSaved(error) => {
                self.error = Some(fill("Paired devices not saved: {0}", &[&error]));
            }
            // Only while the window is open: it may have just been closed.
            ConnectEvent::PairingOpen => {
                if let Some(Pairing::Code { .. }) = self.connect.pairing {
                    self.connect.pairing = Some(Pairing::Open);
                }
            }
            ConnectEvent::PairingCode { name, pin } => {
                if let Some(Pairing::Open | Pairing::Code { .. }) = self.connect.pairing {
                    self.connect.pairing = Some(Pairing::Code { name, pin });
                }
            }
            ConnectEvent::PairingClosed => {
                if let Some(Pairing::Open | Pairing::Code { .. }) = self.connect.pairing {
                    self.connect.pairing = None;
                    self.notify(Icon::Info, tr("Pairing is closed again"));
                }
            }
            ConnectEvent::PairingAsks { device_id, name } => {
                if self.connect.wanted.as_deref() != Some(&device_id) {
                    return Task::none();
                }
                // The reason for a second code stays in sight.
                let error = match self.connect.pairing.take() {
                    Some(Pairing::Asks { error, .. }) => error,
                    _ => None,
                };
                self.connect.pairing = Some(Pairing::Asks {
                    name,
                    input: String::new(),
                    error,
                    sent: false,
                });
            }
            ConnectEvent::Paired { name, .. } => {
                self.connect.pairing = None;
                self.notify(Icon::Check, fill("Paired with “{0}”", &[&name]));
            }
            ConnectEvent::Failed {
                device_id,
                name,
                failure,
            } => {
                if self.connect.wanted.as_deref() == Some(&device_id) {
                    self.reaching_failed(&name, failure);
                }
            }
            ConnectEvent::StateWanted => self.tell_devices(true),
            ConnectEvent::State { from, snapshot } => {
                if self.connect.remote_id() == Some(&from) {
                    return self.show_remote_state(*snapshot);
                }
            }
            ConnectEvent::Progress { from, progress } => {
                if self.connect.remote_id() == Some(&from) {
                    return self.show_remote_progress(progress);
                }
            }
            ConnectEvent::Command(command) => {
                let left = self.leave_remote();
                let done = self.obey_command(command);
                self.tell_devices(false);
                return Task::batch([left, done]);
            }
            ConnectEvent::Transfer { from, snapshot } => {
                let begun = self.continue_playback(*snapshot);
                if let Some(handle) = &self.connect.handle {
                    handle.answer_transfer(&from, begun.is_some());
                }
                return begun.unwrap_or_else(Task::none);
            }
            ConnectEvent::TransferAnswer { from, ok } => {
                if self.connect.transfer_to.as_deref() != Some(&from) {
                    return Task::none();
                }
                self.connect.transfer_to = None;
                let name = self.connect.name_of(&from);
                if ok {
                    self.notify(Icon::Check, fill("Playing on “{0}”", &[&name]));
                    return self.control(from);
                }
                self.error = Some(fill("“{0}” can’t play these songs", &[&name]));
            }
            ConnectEvent::TakeRequest { from } => {
                // What plays on a third device is not here to be given.
                if !self.is_remote_controlling() {
                    let snapshot = self.playback_snapshot(MOST_TRACKS);
                    if let Some(handle) = &self.connect.handle {
                        handle.hand_over(&from, snapshot);
                    }
                }
            }
            ConnectEvent::Handoff { from, snapshot } => {
                if self.connect.remote_id() != Some(&from) || !self.connect.taking {
                    return Task::none();
                }
                self.connect.taking = false;
                let Some(begun) = self.continue_playback(*snapshot) else {
                    self.error = Some(tr("There are no songs to play.").into());
                    return Task::none();
                };
                if let Some(handle) = &self.connect.handle {
                    handle.handoff_done(&from);
                }
                return begun;
            }
            ConnectEvent::HandoffDone => {
                if !self.is_remote_controlling() {
                    return self.update(Message::Pause);
                }
            }
        }
        Task::none()
    }

    fn reaching_failed(&mut self, name: &str, failure: Failure) {
        if failure == Failure::WrongCode {
            // Another code is on its way.
            if let Some(Pairing::Asks { error, .. }) = &mut self.connect.pairing {
                let text = tr("Wrong code. The other device now shows a new one.");
                *error = Some(text.into());
            }
            return;
        }
        self.connect.wanted = None;
        if let Some(Pairing::Asks { .. }) = self.connect.pairing {
            self.connect.pairing = None;
        }
        let text = match failure {
            Failure::Closed => {
                "On “{0}”, open Settings > Integrations > Other Devices and choose Pair a Device. Then try again."
            }
            Failure::Busy => "“{0}” is pairing with another device",
            Failure::Cancelled => "Pairing cancelled on “{0}”",
            Failure::NotGenuine => "“{0}” did not prove that it showed the code. It was not paired.",
            Failure::Unreachable | Failure::WrongCode => "“{0}” can’t be reached",
        };
        self.error = Some(fill(text, &[&name]));
    }

    // ---- Choosing a device ----

    fn select_device(&mut self, device_id: String) -> Task<Message> {
        // What it is doing decides what the choice means.
        let told = |device: &DeviceSummary| device.connected && device.status.is_some();
        if self.connect.device(&device_id).is_some_and(told) {
            self.connect.wanted = None;
            return self.use_device(device_id);
        }
        if let Some(handle) = &self.connect.handle {
            handle.reach(&device_id);
            self.connect.wanted = Some(device_id);
        }
        Task::none()
    }

    fn devices_changed(&mut self) -> Task<Message> {
        let connected = |connect: &ConnectState, id: Option<&str>| {
            let device = id.and_then(|id| connect.device(id));
            device.is_some_and(|device| device.connected)
        };
        if !connected(&self.connect, self.connect.transfer_to.as_deref()) {
            self.connect.transfer_to = None;
        }
        let mut tasks = Vec::new();
        if self.is_remote_controlling() && !connected(&self.connect, self.connect.remote_id()) {
            tasks.push(self.leave_remote());
            self.notify(Icon::Info, tr("Remote device disconnected"));
        }
        if let Some(id) = self.connect.wanted.clone() {
            if connected(&self.connect, Some(&id)) {
                tasks.push(self.select_device(id));
            }
        }
        Task::batch(tasks)
    }

    /// Hands the playback to a connected device, or controls the one there.
    fn use_device(&mut self, device_id: String) -> Task<Message> {
        let device = self.connect.device(&device_id);
        let plays = device
            .and_then(|device| device.status.as_ref())
            .is_some_and(|status| status.is_playing);
        // From a controlled device there is nothing here to hand over.
        if plays || self.now.is_none() || self.is_remote_controlling() {
            return self.control(device_id);
        }
        let snapshot = self.playback_snapshot(MOST_TRACKS);
        if let Some(handle) = &self.connect.handle {
            handle.transfer(&device_id, snapshot);
            self.connect.transfer_to = Some(device_id);
        }
        Task::none()
    }

    /// Puts aside what is here and shows the playback of a device.
    fn control(&mut self, device_id: String) -> Task<Message> {
        let Some(handle) = self.connect.handle.clone() else {
            return Task::none();
        };
        let aside = match self.connect.remote.take() {
            Some(remote) => {
                if remote.device_id != device_id {
                    handle.watch(&remote.device_id, false);
                }
                remote.aside
            }
            None => {
                self.cancel_restore();
                self.scrubbing = None;
                let aside = Aside {
                    queue: std::mem::take(&mut self.queue),
                    queue_entries: std::mem::take(&mut self.queue_entries),
                    queue_index: self.queue_index,
                    unshuffled: self.unshuffled.take(),
                    shuffle: self.shuffle,
                    repeat: self.repeat,
                    station: self.station.take(),
                    queue_source: self.queue_source.take(),
                    now: self.now.take(),
                    position_ms: self.position_ms,
                    volume: self.volume,
                };
                // A page of a station still on its way is not for this queue.
                self.station_generation += 1;
                self.stop_playback();
                self.preloader.clear();
                Box::new(aside)
            }
        };
        self.connect.remote = Some(Remote {
            device_id: device_id.clone(),
            aside,
            offset: 0,
            clock: (0, Instant::now(), 0.0),
            volume_chosen: None,
        });
        self.clear_shown();
        self.save_session_state();
        handle.watch(&device_id, true);
        self.tell_devices(true);
        Task::none()
    }

    fn clear_shown(&mut self) {
        self.queue_history.clear();
        self.queue.clear();
        self.queue_entries = Default::default();
        self.queue_index = 0;
        self.unshuffled = None;
        self.queue_source = None;
        self.station = None;
        self.now = None;
        self.position_ms = 0;
        self.duration_ms = None;
        self.scrubbing = None;
        self.transport = Transport::Idle;
        self.path = PathReport::empty();
        self.lyrics.clear();
    }

    /// Stops controlling and brings back what was here, paused where it was.
    fn leave_remote(&mut self) -> Task<Message> {
        let Some(remote) = self.connect.remote.take() else {
            return Task::none();
        };
        self.connect.taking = false;
        if let Some(handle) = &self.connect.handle {
            handle.watch(&remote.device_id, false);
        }
        self.clear_shown();
        let aside = *remote.aside;
        self.queue = aside.queue;
        self.queue_entries = aside.queue_entries;
        self.queue_index = aside.queue_index;
        self.unshuffled = aside.unshuffled;
        self.shuffle = aside.shuffle;
        self.repeat = aside.repeat;
        self.queue_source = aside.queue_source;
        self.volume = aside.volume;
        self.station = aside.station.map(|mut station| {
            // A page that was on its way has been dropped.
            station.loading = false;
            station.play_when_loaded = false;
            station
        });
        match aside.now {
            Some(track) => self.resume_at(track, aside.position_ms, SessionTransport::Paused),
            None => Task::none(),
        }
    }

    /// Loads a song at a position, playing or not.
    fn resume_at(
        &mut self,
        track: Track,
        position_ms: u64,
        transport: SessionTransport,
    ) -> Task<Message> {
        self.pending_restore = Some(PendingRestore {
            track_id: track.id.0.clone(),
            position_ms,
            transport,
            started: true,
        });
        let task = self.play_inner(track);
        self.position_ms = position_ms;
        self.transport = transport.into();
        task
    }

    // ---- Controlling another device ----

    /// Sends a command to the device under control. False when there is none.
    pub(crate) fn command_remote(&self, command: RemoteCommand) -> bool {
        let (Some(handle), Some(id)) = (&self.connect.handle, self.connect.remote_id()) else {
            return self.is_remote_controlling();
        };
        handle.command(id, command);
        true
    }

    /// Whether `message` was for the device under control. The changes to the
    /// queue are caught where they are made, in `queue.rs`.
    pub(crate) fn goes_to_remote(&mut self, message: &Message) -> bool {
        if !self.is_remote_controlling() {
            return false;
        }
        let command = match message {
            // The keys that stop the music stop the video in front of it.
            Message::TogglePlay if self.video.open.is_some() => return false,
            Message::TogglePlay => RemoteCommand::TogglePlay,
            Message::Pause => RemoteCommand::Pause,
            Message::Next => RemoteCommand::Next,
            Message::Previous => RemoteCommand::Previous,
            Message::Seek(ms) => self.seek_remote(f32_to_ms(*ms)),
            Message::SeekReleased => match self.scrubbing {
                Some(ms) => self.seek_remote(f32_to_ms(ms)),
                None => return true,
            },
            Message::SetVolume(volume) => {
                self.volume = *volume;
                if let Some(remote) = &mut self.connect.remote {
                    remote.volume_chosen = Some(Instant::now());
                }
                RemoteCommand::SetVolume { volume: *volume }
            }
            Message::SetRepeat(repeat) => RemoteCommand::SetRepeat {
                mode: repeat_mode(*repeat),
            },
            Message::CycleRepeat => RemoteCommand::SetRepeat {
                mode: match self.repeat {
                    Repeat::Off => RepeatMode::All,
                    Repeat::All => RepeatMode::One,
                    Repeat::One => RepeatMode::Off,
                },
            },
            Message::PlayQueued(index) => {
                let Some(track) = self.queue.get(*index) else {
                    return true;
                };
                let offset = self.connect.remote.as_ref().map_or(0, |r| r.offset);
                RemoteCommand::JumpTo {
                    index: offset + index,
                    id: track.id.0.clone(),
                }
            }
            _ => return false,
        };
        self.command_remote(command)
    }

    fn seek_remote(&mut self, position_ms: u64) -> RemoteCommand {
        self.scrubbing = None;
        self.position_ms = position_ms;
        if let Some(remote) = &mut self.connect.remote {
            remote.clock = (position_ms, Instant::now(), remote.clock.2);
        }
        RemoteCommand::Seek { position_ms }
    }

    fn show_remote_state(&mut self, snapshot: PlaybackSnapshot) -> Task<Message> {
        if let Some(remote) = &mut self.connect.remote {
            remote.offset = snapshot.queue_offset;
        }
        self.queue = snapshot.queue;
        self.queue_source = snapshot.queue_source;
        self.unshuffled = None;
        self.number_received_queue();
        self.show_remote_progress(snapshot.progress)
    }

    fn show_remote_progress(&mut self, progress: PlaybackProgress) -> Task<Message> {
        let Some(remote) = &mut self.connect.remote else {
            return Task::none();
        };
        let playing = progress.transport == TransportState::Playing;
        let speed = if playing { progress.speed } else { 0.0 };
        remote.clock = (progress.position_ms, Instant::now(), speed);
        let volume_settled = remote
            .volume_chosen
            .is_none_or(|chosen| chosen.elapsed() > VOLUME_SETTLES);
        if volume_settled {
            self.volume = progress.volume;
        }
        let index = progress.queue_index.saturating_sub(remote.offset);
        self.queue_index = index.min(self.queue.len().saturating_sub(1));
        self.shuffle = progress.shuffle;
        self.repeat = to_repeat(progress.repeat);
        let current = self.queue.get(self.queue_index).cloned();
        let task = match current {
            Some(track) if self.now.as_ref().is_some_and(|now| now.id == track.id) => Task::none(),
            Some(track) => self.show_song(&track),
            None => {
                self.now = None;
                self.duration_ms = None;
                Task::none()
            }
        };
        self.transport = to_transport(progress.transport);
        self.position_ms = progress.position_ms;
        self.path = PathReport::empty();
        self.path.source = progress.quality;
        self.path.sink = Some(progress.output);
        if progress.bit_perfect {
            self.path.caps = Some(am_output::SinkCaps {
                format_matches_source: true,
                path_untouched: true,
                exclusive: true,
                open_mode: am_output::OpenMode::Exclusive,
            });
        }
        task
    }

    /// Moves the playhead of the controlled device between two messages.
    fn follow_remote_clock(&mut self) {
        let Some(remote) = &self.connect.remote else {
            return;
        };
        let (position, at, speed) = remote.clock;
        let position = moved_on(position, at.elapsed(), speed);
        self.position_ms = self.duration_ms.map_or(position, |end| position.min(end));
    }

    // ---- Being controlled ----

    /// Where the sound comes out.
    pub(crate) fn output_label(&self) -> String {
        if self.using_airplay() {
            return "AirPlay".into();
        }
        self.path
            .sink
            .clone()
            .unwrap_or_else(|| tr("System default").into())
    }

    fn playback_progress(&self) -> PlaybackProgress {
        PlaybackProgress {
            transport: transport_state(self.transport),
            queue_index: self.queue_index,
            position_ms: self.position_ms,
            speed: self.effect().speed,
            volume: self.volume,
            shuffle: self.shuffle,
            repeat: repeat_mode(self.repeat),
            quality: self.path.source,
            bit_perfect: self.path.is_bit_perfect(),
            output: self.output_label(),
        }
    }

    /// The song that plays may not be in the queue: it is then the only one.
    fn plays_from_queue(&self) -> bool {
        let queued = self.queue.get(self.queue_index).map(|track| &track.id);
        self.now.is_none() || queued == self.now.as_ref().map(|track| &track.id)
    }

    fn playback_snapshot(&self, most: usize) -> PlaybackSnapshot {
        let mut progress = self.playback_progress();
        if let (false, Some(now)) = (self.plays_from_queue(), &self.now) {
            progress.queue_index = 0;
            return PlaybackSnapshot {
                progress,
                queue: vec![now.clone()],
                queue_offset: 0,
                queue_source: None,
            };
        }
        let shown = window(self.queue.len(), self.queue_index, most);
        PlaybackSnapshot {
            progress,
            queue_offset: shown.start,
            queue: self.queue[shown].to_vec(),
            queue_source: self.queue_source.clone(),
        }
    }

    /// Tells the connected devices what changed here, or everything. Does nothing
    /// while there are none.
    fn tell_devices(&mut self, everything: bool) {
        let Some(handle) = self.connect.handle.clone().filter(|h| h.peers() > 0) else {
            self.connect.told_status = None;
            self.connect.told = None;
            return;
        };
        // A device that controls another one plays nothing itself.
        let elsewhere = self.is_remote_controlling();
        let current = self.now.as_ref().filter(|_| !elsewhere);
        let status = DeviceStatus {
            output: self.output_label(),
            is_playing: !elsewhere && self.transport == Transport::Playing,
            current: current.map(|track| TrackSummary {
                title: track.title.clone(),
                artist: track.artist.clone(),
            }),
        };
        if everything || self.connect.told_status.as_ref() != Some(&status) {
            handle.publish_status(status.clone());
            self.connect.told_status = Some(status);
        }
        if handle.watchers() == 0 || elsewhere {
            self.connect.told = None;
            return;
        }
        let now = Instant::now();
        let mut progress = self.playback_progress();
        let from_queue = self.plays_from_queue();
        let told = self.connect.told.as_mut().filter(|_| !everything);
        if let Some(told) = told {
            let shown = told.offset..told.offset + told.ids.len();
            let same_queue = if from_queue {
                let songs = self.queue.get(shown.clone()).unwrap_or_default();
                songs.iter().map(|song| &song.id).eq(&told.ids)
                    && told.of == self.queue.len()
                    && (shown.contains(&self.queue_index) || self.queue.is_empty())
                    && told.source == self.queue_source
            } else {
                progress.queue_index = 0;
                told.ids.len() == 1 && self.now.as_ref().map(|t| &t.id) == told.ids.first()
            };
            if same_queue {
                if is_news(&told.progress, now - told.at, &progress) {
                    handle.publish_progress(progress.clone());
                    told.progress = progress;
                    told.at = now;
                }
                return;
            }
        }
        let snapshot = self.playback_snapshot(SHOWN_TRACKS);
        self.connect.told = Some(Told {
            ids: snapshot.queue.iter().map(|song| song.id.clone()).collect(),
            offset: snapshot.queue_offset,
            of: self.queue.len(),
            source: snapshot.queue_source.clone(),
            progress: snapshot.progress.clone(),
            at: now,
        });
        handle.publish_state(snapshot);
    }

    fn obey_command(&mut self, command: RemoteCommand) -> Task<Message> {
        match command {
            RemoteCommand::Pause => return self.update(Message::Pause),
            RemoteCommand::TogglePlay => return self.update(Message::TogglePlay),
            RemoteCommand::Next => return self.update(Message::Next),
            RemoteCommand::Previous => return self.update(Message::Previous),
            RemoteCommand::Seek { position_ms } => {
                return self.update(Message::Seek(position_ms as f32));
            }
            RemoteCommand::SetVolume { volume } => return self.update(Message::SetVolume(volume)),
            RemoteCommand::SetShuffle { enabled } => {
                if self.shuffle != enabled {
                    self.toggle_shuffle();
                }
            }
            RemoteCommand::SetRepeat { mode } => {
                self.repeat = to_repeat(mode);
                self.sync_preloader();
            }
            RemoteCommand::PlayTracks {
                mut tracks,
                start,
                queue_source,
            } => {
                self.find_here(&mut tracks);
                let playable = tracks.get(start).is_some_and(crate::queue::playable);
                let task = self.play_tracks(tracks, start);
                if playable {
                    self.queue_source = queue_source;
                }
                return task;
            }
            RemoteCommand::Enqueue { mut tracks } => {
                self.find_here(&mut tracks);
                self.enqueue(tracks);
            }
            RemoteCommand::PlayNext { track } => {
                let mut tracks = vec![*track];
                self.find_here(&mut tracks);
                tracks
                    .into_iter()
                    .for_each(|track| self.enqueue_first(track));
            }
            RemoteCommand::JumpTo { index, id } => {
                if self.queue.get(index).is_some_and(|track| track.id.0 == id) {
                    return self.update(Message::PlayQueued(index));
                }
            }
            // A remote edit must not become a local keyboard shortcut.
            RemoteCommand::Remove { id } => {
                if self.remove_upcoming(&id) {
                    self.queue_history.clear();
                }
            }
            RemoteCommand::ClearUpcoming => {
                self.clear_upcoming();
            }
            RemoteCommand::Move { from, to, id } => {
                if self.upcoming().get(from).is_some_and(|t| t.id.0 == id) {
                    self.move_upcoming(from, to);
                    self.queue_history.clear();
                }
            }
        }
        Task::none()
    }

    /// Looks for the files of another device among the ones here. The songs that
    /// are not here can't be played.
    fn find_here(&mut self, tracks: &mut [Track]) {
        if !tracks.iter().any(|track| is_elsewhere(&track.id.0)) {
            return;
        }
        let title = |track: &Track| track.title.to_lowercase();
        let mut by_title: HashMap<String, Vec<&Track>> = HashMap::new();
        for local in &self.library.local_tracks {
            by_title.entry(title(local)).or_default().push(local);
        }
        let mut missing = false;
        for track in tracks.iter_mut().filter(|t| is_elsewhere(&t.id.0)) {
            let mut same = by_title.get(&title(track)).into_iter().flatten();
            match same.find(|local| Self::same_song(local, track)) {
                Some(found) => *track = (*found).clone(),
                None => {
                    track.info.unavailable = true;
                    missing = true;
                }
            }
        }
        if missing {
            let text = tr("Some local files of the other device aren’t on this one");
            self.notify(Icon::Info, text);
        }
    }

    /// Goes on with the playback of another device. `None`, and nothing changes,
    /// when no song of it can be played here.
    fn continue_playback(&mut self, mut snapshot: PlaybackSnapshot) -> Option<Task<Message>> {
        self.find_here(&mut snapshot.queue);
        let progress = snapshot.progress;
        let wanted = progress.queue_index.saturating_sub(snapshot.queue_offset);
        let queue = snapshot.queue;
        let index = (wanted..queue.len()).find(|&i| crate::queue::playable(&queue[i]))?;
        let track = queue[index].clone();

        // What was put aside here is replaced, as with any other choice.
        if let (Some(handle), Some(remote)) = (&self.connect.handle, self.connect.remote.take()) {
            handle.watch(&remote.device_id, false);
            self.volume = remote.aside.volume;
        }
        self.station = None;
        self.station_generation += 1;
        self.skipped = 0;
        self.scrubbing = None;
        self.unshuffled = progress.shuffle.then(|| queue.clone());
        self.queue = queue;
        self.number_received_queue();
        self.queue_index = index;
        self.shuffle = progress.shuffle;
        self.repeat = to_repeat(progress.repeat);
        self.queue_source = snapshot.queue_source;
        let position = if index == wanted {
            progress.position_ms
        } else {
            0
        };
        let transport = if progress.transport == TransportState::Playing {
            SessionTransport::Playing
        } else {
            SessionTransport::Paused
        };
        Some(self.resume_at(track, position, transport))
    }
}

#[cfg(test)]
mod tests;
