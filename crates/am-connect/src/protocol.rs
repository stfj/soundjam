//! What the devices say to each other once the connection is encrypted.

use am_core::{SourceQuality, Track};
use serde::{Deserialize, Serialize};

use crate::identity::clean_name;

/// The most songs that travel at once: a whole queue handed to another device.
pub const MOST_TRACKS: usize = 5_000;
/// The most songs shown to a device that controls this one.
pub const SHOWN_TRACKS: usize = 500;
/// How many of those are before the current one.
const SHOWN_BEFORE: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DevicePlatform {
    Windows,
    Linux,
    MacOs,
    Android,
    TvOs,
    #[serde(other)]
    Unknown,
}

impl DevicePlatform {
    pub fn current() -> Self {
        Self::parse(std::env::consts::OS)
    }

    /// From the name Rust gives to the system.
    pub fn parse(os: &str) -> Self {
        match os {
            "windows" => Self::Windows,
            "linux" => Self::Linux,
            "macos" => Self::MacOs,
            "android" => Self::Android,
            "tvos" => Self::TvOs,
            _ => Self::Unknown,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Windows => "Windows",
            Self::Linux => "Linux",
            Self::MacOs => "macOS",
            Self::Android => "Android",
            Self::TvOs => "Apple TV",
            Self::Unknown => "Soundjam",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportState {
    Idle,
    Playing,
    Paused,
    Ended,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepeatMode {
    Off,
    All,
    One,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackSummary {
    pub title: String,
    pub artist: String,
}

/// What a paired device is doing, for the list of devices.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceStatus {
    pub output: String,
    pub is_playing: bool,
    pub current: Option<TrackSummary>,
}

/// One line of the list of devices.
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceSummary {
    pub device_id: String,
    pub name: String,
    pub platform: DevicePlatform,
    pub paired: bool,
    /// Ready for commands.
    pub connected: bool,
    pub status: Option<DeviceStatus>,
}

/// Everything about the playback except the queue. Sent often, so it is small.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaybackProgress {
    pub transport: TransportState,
    /// In the whole queue of the device that plays.
    pub queue_index: usize,
    /// When it was sent. The receiver counts from its own clock.
    pub position_ms: u64,
    pub speed: f32,
    pub volume: f32,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    pub quality: Option<SourceQuality>,
    pub bit_perfect: bool,
    pub output: String,
}

/// The playback with its queue, or the part of it around the current song.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaybackSnapshot {
    pub progress: PlaybackProgress,
    pub queue: Vec<Track>,
    /// Songs of the whole queue that come before the first one here.
    pub queue_offset: usize,
    pub queue_source: Option<String>,
}

/// The part of a queue of `len` songs to send, at most `most` around `index`.
pub fn window(len: usize, index: usize, most: usize) -> std::ops::Range<usize> {
    let last_start = len.saturating_sub(most);
    let start = index.saturating_sub(SHOWN_BEFORE.min(most)).min(last_start);
    start..(start + most).min(len)
}

/// What a device can ask of the one it controls.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum RemoteCommand {
    Pause,
    TogglePlay,
    Next,
    Previous,
    Seek {
        position_ms: u64,
    },
    SetVolume {
        volume: f32,
    },
    SetShuffle {
        enabled: bool,
    },
    SetRepeat {
        mode: RepeatMode,
    },
    PlayTracks {
        tracks: Vec<Track>,
        start: usize,
        queue_source: Option<String>,
    },
    Enqueue {
        tracks: Vec<Track>,
    },
    PlayNext {
        track: Box<Track>,
    },
    /// Plays a song of the queue. Nothing happens if another one took its place.
    JumpTo {
        index: usize,
        id: String,
    },
    /// Removes an upcoming song.
    Remove {
        id: String,
    },
    ClearUpcoming,
    /// Counted from the song after the current one.
    Move {
        from: usize,
        to: usize,
        id: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    /// Nobody opened the pairing on that device.
    Closed,
    /// It is pairing with another device.
    Busy,
    WrongCode,
    Cancelled,
}

/// The messages inside the encryption.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum Wire {
    /// The other device is a trusted one.
    Ready,
    /// The other device is not.
    Unknown,
    Ping,

    PairRequest,
    PairChallenge {
        message: Vec<u8>,
    },
    PairProof {
        message: Vec<u8>,
        proof: Vec<u8>,
    },
    PairAccepted {
        answer: Vec<u8>,
    },
    PairRefused {
        reason: Refusal,
    },

    // From here on, only between paired devices.
    Status(DeviceStatus),
    /// Whether to send the state of the playback.
    Watch {
        on: bool,
    },
    State(Box<PlaybackSnapshot>),
    Progress(PlaybackProgress),
    Command(RemoteCommand),
    /// Go on with this playback.
    Transfer(Box<PlaybackSnapshot>),
    TransferAnswer {
        ok: bool,
    },
    /// Hand over the playback.
    Take,
    Handoff(Box<PlaybackSnapshot>),
    HandoffDone,
}

/// Marks the identifier of a file that is on another device.
const ELSEWHERE: &str = "elsewhere:";
const LOCAL: &str = "local:";

/// Whether `id` is of a file on another device.
pub fn is_elsewhere(id: &str) -> bool {
    id.starts_with(ELSEWHERE)
}

fn owner(device_id: &str) -> &str {
    device_id.get(..16).unwrap_or(device_id)
}

/// Files are numbered on each device: number 5 here is another song there. So one
/// of the sender gets a mark, and one marked as of this device loses it.
fn arrived_id(id: &mut String, from: &str, here: &str) {
    if id.starts_with(LOCAL) {
        *id = format!("{ELSEWHERE}{}:{id}", owner(from));
    } else if let Some((device, local)) = id
        .strip_prefix(ELSEWHERE)
        .and_then(|rest| rest.split_once(':'))
    {
        if device == owner(here) && local.starts_with(LOCAL) {
            *id = local.to_string();
        }
    }
}

/// Makes what arrived safe to use: numbers in their range, lists of a reasonable
/// length, pictures only from the web, no identifiers of files taken for ours.
pub(crate) struct Cleaner<'a> {
    pub from: &'a str,
    pub here: &'a str,
}

impl Cleaner<'_> {
    fn track(&self, track: &mut Track) {
        arrived_id(&mut track.id.0, self.from, self.here);
        for id in [&mut track.album_id, &mut track.artist_id] {
            if id.as_ref().is_some_and(|id| id.0.starts_with(LOCAL)) {
                *id = None;
            }
        }
        // A cover on the disk of the other device, or anything else.
        if track
            .artwork
            .as_ref()
            .is_some_and(|art| !art.url_template.starts_with("https://"))
        {
            track.artwork = None;
        }
    }

    fn tracks(&self, tracks: &mut Vec<Track>) {
        tracks.truncate(MOST_TRACKS);
        tracks.iter_mut().for_each(|track| self.track(track));
    }

    fn progress(&self, progress: &mut PlaybackProgress) {
        progress.volume = unit(progress.volume);
        let speed = progress.speed;
        progress.speed = if speed.is_finite() && speed > 0.0 {
            speed.clamp(0.25, 4.0)
        } else {
            1.0
        };
    }

    fn snapshot(&self, snapshot: &mut PlaybackSnapshot) {
        self.progress(&mut snapshot.progress);
        self.tracks(&mut snapshot.queue);
    }

    pub fn clean(&self, message: &mut Wire) {
        match message {
            Wire::State(snapshot) | Wire::Transfer(snapshot) | Wire::Handoff(snapshot) => {
                self.snapshot(snapshot);
            }
            Wire::Progress(progress) => self.progress(progress),
            Wire::Status(status) => status.output = clean_name(&status.output),
            Wire::Command(command) => match command {
                RemoteCommand::SetVolume { volume } => *volume = unit(*volume),
                RemoteCommand::PlayTracks { tracks, .. } | RemoteCommand::Enqueue { tracks } => {
                    self.tracks(tracks);
                }
                RemoteCommand::PlayNext { track } => self.track(track),
                RemoteCommand::JumpTo { id, .. }
                | RemoteCommand::Remove { id }
                | RemoteCommand::Move { id, .. } => arrived_id(id, self.from, self.here),
                _ => {}
            },
            _ => {}
        }
    }
}

fn unit(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use am_core::{Artwork, Id};

    pub fn track(id: &str) -> Track {
        Track {
            id: Id(id.into()),
            title: "Song".into(),
            artist: "Artist".into(),
            album: "Album".into(),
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

    pub fn progress() -> PlaybackProgress {
        PlaybackProgress {
            transport: TransportState::Playing,
            queue_index: 0,
            position_ms: 42_000,
            speed: 1.0,
            volume: 0.5,
            shuffle: false,
            repeat: RepeatMode::Off,
            quality: None,
            bit_perfect: false,
            output: "Speakers".into(),
        }
    }

    const HERE: &str = "00000000000000000000000000000000";
    const THERE: &str = "11111111111111111111111111111111";

    fn arrive(from: &str, here: &str, mut message: Wire) -> Wire {
        Cleaner { from, here }.clean(&mut message);
        message
    }

    #[test]
    fn a_file_of_another_device_is_never_taken_for_one_of_ours() {
        let sent = Wire::Command(RemoteCommand::Enqueue {
            tracks: vec![track("local:5"), track("123")],
        });
        let Wire::Command(RemoteCommand::Enqueue { tracks }) = arrive(THERE, HERE, sent) else {
            panic!();
        };
        assert!(is_elsewhere(&tracks[0].id.0));
        assert_eq!(tracks[1].id.0, "123");
        let id = tracks[0].id.0.clone();
        // The device it comes from finds its own file again; a third one doesn't
        // mistake it for its own.
        for (device, expected) in [(THERE, "local:5"), ("2222222222222222222", &*id)] {
            let back = Wire::Command(RemoteCommand::Remove { id: id.clone() });
            let Wire::Command(RemoteCommand::Remove { id }) = arrive(HERE, device, back) else {
                panic!();
            };
            assert_eq!(id, expected);
        }
    }

    #[test]
    fn numbers_and_pictures_out_of_bounds_are_dropped() {
        let mut odd = progress();
        odd.volume = f32::NAN;
        odd.speed = -3.0;
        let mut song = track("1");
        song.artwork = Some(Artwork {
            url_template: "file:///etc/passwd".into(),
            width: None,
            height: None,
        });
        let sent = Wire::State(Box::new(PlaybackSnapshot {
            progress: odd,
            queue: vec![song; MOST_TRACKS + 3],
            queue_offset: 0,
            queue_source: None,
        }));
        let Wire::State(snapshot) = arrive(THERE, HERE, sent) else {
            panic!();
        };
        assert_eq!(snapshot.progress.volume, 0.0);
        assert_eq!(snapshot.progress.speed, 1.0);
        assert_eq!(snapshot.queue.len(), MOST_TRACKS);
        assert!(snapshot.queue[0].artwork.is_none());
        let loud = Wire::Command(RemoteCommand::SetVolume { volume: 90.0 });
        let Wire::Command(RemoteCommand::SetVolume { volume }) = arrive(THERE, HERE, loud) else {
            panic!();
        };
        assert_eq!(volume, 1.0);
    }

    #[test]
    fn the_part_of_a_queue_that_is_sent_contains_the_current_song() {
        assert_eq!(window(0, 0, 500), 0..0);
        assert_eq!(window(10, 9, 500), 0..10);
        assert_eq!(window(2_000, 0, 500), 0..500);
        assert_eq!(window(2_000, 1_000, 500), 950..1_450);
        assert_eq!(window(2_000, 1_999, 500), 1_500..2_000);
    }
}
