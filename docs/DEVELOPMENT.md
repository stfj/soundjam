# Development guide

How apple-music-rust is built, configured and organised. For what the app does, see the
[README](../README.md).

> **Status: alpha.** The automatic tests don't replace a check with a real account and a real
> audio device. The network and playback parts depend on Apple services that have no stable
> documentation and can change without notice.

- [Build and run](#build-and-run)
- [Mac releases](#mac-releases)
- [Apple TV (beta)](#apple-tv-beta)
- [Artist release alerts](#artist-release-alerts)
- [Command line](#command-line)
- [Configuration](#configuration)
- [Architecture](#architecture)
- [Playback](#playback)
- [Apple Music services](#apple-music-services)
- [Local library and sync](#local-library-and-sync)
- [Tests](#tests)
- [Keeping secrets out](#keeping-secrets-out)
- [Licences](#licences)

## Build and run

You need Rust 1.90 or newer, plus the MSVC toolchain on Windows or these packages on
Debian and Ubuntu (other distributions have equivalents):

```bash
sudo apt-get install -y build-essential libasound2-dev pkg-config libxkbcommon-dev \
  libwayland-dev libxrandr-dev libx11-dev libxi-dev libxcursor-dev \
  libvulkan-dev mesa-vulkan-drivers
```

```bash
cargo build --profile fast -p am-app   # target/fast/apple-music-rust, quicker to build, to try a change
cargo build --release -p am-app        # target/release/apple-music-rust
bash scripts/package-linux.sh deb target/release/apple-music-rust linux-x64   # or tar, rpm: in dist/
./scripts/install-linux.sh             # builds and installs for this Linux user
```

SQLite is bundled. `rust-glass` is a local copy in `vendor/`, chosen by `[patch.crates-io]` in
`Cargo.toml`. Fonts placed in `assets/fonts/` are compiled into the program. Without San
Francisco there or on the system, `crates/am-ui/src/apple_fonts.rs` takes it from Apple.

`am_config::Paths::resolve()` decides where everything lives:

| File or folder | Content |
|---|---|
| `config.toml` | settings |
| `session.json`, `auth_device.json`, `store_device.json`, `identity.json` | encrypted account session and device profiles |
| `connect-key.dat` | encrypted private key for paired devices |
| `ui-state.json` | window, page, queue, position, shuffle and repeat |
| `lastfm.dat` | encrypted Last.fm registration, session, preferences and pending scrobbles |
| `tokens/`, `artwork/`, `logs/` | caches and logs |
| SQLite database | library, history, favourites and song analysis |

## Apple TV (beta)

The app is installed from a Mac with Xcode; there is no file to download and open on the TV.
It has only been run on the simulator: signing in and playing on a real Apple TV are untried.

You need Xcode with its tvOS components and Rust from [rustup](https://rustup.rs).

- **Simulator:** `bash scripts/tvos/simulator.sh` builds, opens the app and saves a picture in
  `target/tvos/`. `CONFIGURATION=Debug` builds faster.
- **Apple TV:** open `scripts/tvos/AMRust.xcodeproj`, choose your team under *Signing &
  Capabilities* (change the bundle identifier if Apple says it is taken), pair the TV in
  *Window > Devices and Simulators*, choose it and press Run. With a free Apple ID the app stops
  opening after 7 days and has to be installed again.

tvOS has no secure credential storage backend in this build, so account sign-in cannot
complete. tvOS may empty the app's caches while the app is closed. Music videos, moving covers,
the clipboard and in-app updates are unavailable. `vendor/` holds local copies of libraries
that leave tvOS out.

## Mac releases

Sign in to Xcode with access to the team's cloud-managed Developer ID signing
certificate. Run `security find-identity -v -p codesigning` and copy the 40-character
fingerprint for your Apple Development certificate. Save it and the corresponding
10-character team ID in the local checkout. Keep private keys and credentials in
Keychain.

```bash
git config --local soundjam.teamID '<team ID>'
git config --local soundjam.signingIdentity '<certificate fingerprint>'
```

To build the Apple Silicon release, run these commands from the repository root.

```bash
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
MACOSX_DEPLOYMENT_TARGET=11.0 cargo build --release --locked -p am-app --target aarch64-apple-darwin &&
  bash scripts/package-macos.sh target/aarch64-apple-darwin/release/apple-music-rust "$version-macos-arm64" &&
  (cd dist && shasum -a 256 "Soundjam-$version-macos-arm64.zip" > SHA256SUMS.txt)
```

The packager submits the app and its Friends helper to Apple through Xcode.
It waits for notarization and exports the app with a stapled ticket. It extracts
the ZIP and checks both Developer ID signatures, team, hardened runtime, secure
timestamps, ticket and Gatekeeper before writing the ZIP to `dist/`. If any step
fails, stop and resolve it before publishing. Only upload the new ZIP and its
matching checksum file.

`SOUNDJAM_TEAM_ID` and `SOUNDJAM_SIGNING_IDENTITY` override the local settings.
GitHub-hosted Mac runners run a build and version check. Packaging also requires
a Mac with the signing identity and Xcode account configured. For a Mac-only
release, use a numeric version tag without the `v` prefix to keep the separate
multi-platform workflow from running.

## Updates

Soundjam checks stable releases from `stfj/soundjam` on launch, every five minutes and
on demand in General settings. The update source is pinned by `RELEASE_REPOSITORY` in
`crates/am-ui/src/update.rs`. Changing Cargo metadata or Git remotes leaves it unchanged.

Checks use the public GitHub API without a token or GitHub CLI. On macOS, Update
downloads the matching `Soundjam-<version>-macos-arm64.zip` (or `macos-x64`) and checks
GitHub’s asset size and SHA-256 digest. Keep using the versioned ZIP from the Mac
release process above. Soundjam checks the app’s version, architecture, Developer ID,
signing team and notarization before swapping the whole bundle in its current folder.
The running copy stays available until quit. Restart shuts down playback and reopens
the new app. Keep Listening leaves Restart available under General → Updates.

Use a writable Applications folder. If the update fails, the prompt offers another
attempt or a manual download. Versions up to 0.2.15 need one last manual replacement
to get the built-in updater. Linux uses the release page. Windows installs matching
executables on request after checking the digest.

Run `cargo test -p am-ui --lib update::` for local fixtures. Run
`cargo test -p am-ui --lib check_public_github_releases -- --ignored` for the live
read-only public check. On a Mac, test the whole update and rollback against the
latest public build using a disposable copy of a signed older release.

```sh
SOUNDJAM_TEST_OLD_APP="$PWD/dist/0.2.14/Soundjam.app" \
  cargo test -p am-ui --lib signed_mac_upgrade -- --ignored --nocapture
```

## Friends hearts

A heart belongs to a share in a private Space. It has no effect on library
favorites. Clients can read and write it in the usual `io.github.stfj.soundjam.post`
collection, using the reacting member’s own repository. The record’s `payload`
is a JSON string. For example, a decoded heart looks like this.

```json
{"time":1770000200000,"thread":"did:web:music.example/00000000000000000000000000000001","heart":true,"note":"","music":null,"parent":null}
```

Use the root post’s full `DID/rkey` for `thread` and Unix milliseconds for
`time`. The record key is the first 32 lowercase hexadecimal characters of
SHA-256 over the UTF-8 string `soundjam:heart:<thread>`, replacing `<thread>`
with the full thread value. To remove a heart, write `false` with a new
timestamp to that same key. Count only active hearts by current group members.
Clients without heart support can ignore these records. An ordinary comment
has no `heart` field, even if the message is a heart emoji.

## Artist release alerts

Use the bell on a catalog artist’s page or search under **Social → Following**.
Soundjam stores catalog artist IDs, release metadata and unread status in
`soundjam-following.json` in the local data directory. Following is independent
of Apple Music favorites and the private Bluesky group.

Soundjam checks the Apple Music catalog on launch and hourly while running.
The refresh button at the top of the page starts a manual check. The first
check treats music already out when you follow an artist as read. Alerts cover
dated albums, EPs and singles from the artist’s own release lists.
Collaborations with the same catalog album ID appear once. Opening a release
marks it read.

Run `cargo test -p am-ui --lib following::` for local fixtures. On a machine
with a GPU, `cargo test -p am-ui --lib following_preview -- --ignored` checks
the desktop and compact views with synthetic data.

## Command line

| Option | What it does |
|---|---|
| `--open <link>` | opens an Apple Music link, in the window already open if there is one |
| `--login` | prompts for the Apple Music cookie without echo and saves a web-only session |
| `--cookie-file <file>` | explicitly reads a cookie file for `--login`. The app leaves this file untouched |
| `--login-password` | prompts for password and two-factor codes without echo |
| `--email <email>` | the email for `--login-password` |
| `--whoami`, `--logout` | checks or deletes the saved session |
| `--devices` | lists the audio outputs and the formats they declare |
| `--scan <text>` | shows the real quality of the first results |
| `--search <text>` | searches the catalogue |
| `--lyrics <id>` | checks that Apple has the lyrics of a song |
| `--probe <id>` | tries the lossless path on a song |
| `--play <id>`, `--play-file <path>` | plays a song or a local file for a few seconds |
| `--exclusive` | with `--play`, forces exclusive access |
| `--seconds <n>` | how long the last three last: 2 for `--probe`, 8 for `--play` |
| `--storefront <XX>` | forces the storefront, such as `it` |
| `--version`, `--help` | version and help |

## Configuration

The file is optional: without it, or if it isn't valid, the defaults are used and a warning is
logged. Unknown keys are rejected, so a typo doesn't go unnoticed. The schema is in
`crates/am-config/src/lib.rs`, and [config.example.toml](config.example.toml) has every key.

**`[audio]`**

| Key | Default | Meaning |
|---|---|---|
| `output_mode` | `shared` | `shared` for the system mixer, `exclusive` for bit-perfect output |
| `mode` | `pure-lossless` | `pure-lossless` or `automix` |
| `volume` | `1.0` | digital gain, not the position of the slider, which is logarithmic; 1.0 leaves the samples alone |
| `volume_step` | `0.05` | part of the volume slider moved by the mouse wheel and shortcuts, from 0.01 to 0.5 |
| `device` | none | stable name of the output device |
| `buffer_frames` | `2048` | frames decoded ahead, from 64 to 65536 |
| `allow_conversion` | `true` | converts when song and device differ |
| `exclusive_fallback` | `true` | falls back to shared if exclusive access fails |
| `minimum_tier` | none | lowest quality to accept |
| `resume_last_queue` | `true` | brings the queue back at start-up |
| `restart_on_previous` | `false` | after 3 seconds, Previous restarts the song. Press again to go back one song |
| `transition` | `none` | between songs: `none`, `fade` or `auto-mix` |
| `fade_secs` | `6.0` | length of the fade, from 1 to 12 |
| `mix_length` | `medium` | length of AutoMix: `short` (about 10 s), `medium` (20) or `long` (30) |

**`[apple_music]`**

| Key | Default | Meaning |
|---|---|---|
| `storefront` | none | detected from the account, or set here |
| `language` | `en-US` | language of titles and descriptions |
| `format` | `hi-res` | `normal`, `lossless`, `hi-res` or `dolby` |
| `download_concurrency` | `4` | downloads at the same time |
| `token_refresh_skew` | `600` | seconds before expiry at which the token is renewed |
| `prefer_high_res` | `true` | prefers the Hi-Res version |
| `cache_track_in_ram` | `false` | keeps the current song in RAM, for slow connections |

**`[automix]`**

| Key | Default | Meaning |
|---|---|---|
| `enabled` | `true` | allows transitions |
| `profile` | `intelligent` | how they are chosen |
| `crossfade_secs` | `6.0` | overlap, from 0 to 30 |
| `beat_match` | `true` | follows the tempo of the next song |
| `max_tempo_delta` | `0.06` | largest tempo change, as a fraction |
| `harmonic_only` | `false` | only mixes compatible keys |
| `prefetch_analysis` | `true` | analyses songs as they enter the queue |

**`[library]`**

| Key | Default | Meaning |
|---|---|---|
| `disable_snapshots` | `false` | skip the local library snapshot |
| `sync_minutes` | `15` | minutes between two reads of the account library while its pages are closed; 0 reads it at the start and after a change only |
| `folders` | `[]` | folders to scan |
| `watch` | `false` | watches them for changes |
| `extensions` | the common audio ones | files to import |
| `min_file_bytes` | `4096` | ignores smaller files |
| `import_sample_kind` | `s16` | PCM format declared for imports |

<a id="discord"></a>

**`[discord]`**

Rich Presence is off by default. Open Discord in Settings to preview the current
eligible song or a labeled example on this computer. You can change the format,
buttons and exclusions before you connect.

The player comes with its own public Application ID, so there is nothing to
register. Run the [Discord desktop client](https://docs.discord.com/developers/topics/rpc),
allow activity sharing in Discord, then turn on **Rich Presence** in the player.
No bot, token or client secret is used.

To use your own application, register it in the
[Developer Portal](https://discord.com/developers/applications), choose **Change**
next to Application ID and save its public ID. Saving a new ID leaves sharing off.
A build may replace the default through `AM_DISCORD_APPLICATION_ID` at compile time.

Discord does not show you the buttons of your own activity: only other people see
them. Check them from a second account or ask a friend.

| Key | Default | Purpose |
|---|---|---|
| `enabled` | `false` | Open local IPC only when enabled |
| `application_id` | empty | Replace the player's public application ID |
| `display` | `song` | Show the app, first line (`song`) or second line (`artist`) on the status line |
| `format` | `song` | Show song and artist, add album (`album`) or use your own text (`custom`) |
| `first_line`, `second_line` | `{song}`, `{artist}` | Custom text accepts `{song}`, `{artist}`, `{album}` and `{quality}`. Leave a line blank to omit it |
| `quality` | `false` | Append the measured playback format in the song and album presets |
| `paused` | `hide` | Hide immediately, after 30 seconds (`brief`) or after 5 minutes (`extended`) |
| `artwork` | `true` | Send the public cover URL and album title when available |
| `progress` | `true` | Show the listening bar during playback and a fixed time in the pause tooltip |
| `link`, `album_link` | `true`, `false` | Add song and album buttons for public Apple Music IDs |
| `public_only` | `false` | Exclude songs without a public catalog ID |
| `hide_explicit` | `false` | Exclude songs marked explicit |
| `excluded_songs` | empty | Semicolon-separated exact titles, ignoring case |
| `excluded_artists` | empty | Semicolon-separated names matched anywhere in artist credits, ignoring case |

Local files, live radio, video and unplayed restored sessions are excluded.
Only unsigned public Apple album artwork URLs are eligible. Text, cover and link
options are independent. A public link or cover can still identify a song when
a line is blank. Use the exclusions to hide a song entirely.

The preview shows the player's fields. Discord decides how to display them.
Discord supports [live start and end timestamps](https://docs.discord.com/developers/events/gateway-events#activity-object-activity-timestamps).
There is no position field to freeze a listening bar. Shared pauses omit both
timestamps and use a pause badge. Hover over the cover for the same information
if the badge is unavailable. The badge and fallback app icon use fixed URLs
under this repository's `main` branch. A new image becomes available to Discord
once published there. The local preview uses embedded copies.
For missing or private covers the player checks the same album ID among
recent albums for a public cover. It never uploads artwork.
The registered application's name is set in the portal and
[buttons appear only to other people](https://docs.discord.com/developers/discord-social-sdk/development-guides/setting-rich-presence#setting-buttons).
Run `cargo test -p am-ui --lib discord` for in-memory IPC and privacy tests.

**`[ui]`**

| Key | Default | Meaning |
|---|---|---|
| `dark` | `false` | dark theme |
| `scale` | `1.0` | interface scale |
| `show_diagnostics`, `debug` | `false` | extra audio information |
| `row_height` | `36.0` | height of the rows |
| `playlist_sort` | `{}` | order of each playlist, as `id = "title:desc"` |
| `mouse_buttons` | `page` | back and forward buttons of the mouse: `page`, `song` or `off` |
| `close_to_tray`, `minimise_to_tray` | `false` | the window hides behind an icon next to the clock |
| `immersive.fullscreen` | `false` | the immersive player fills the monitor when it opens |

Some keys are read but not used everywhere yet: `audio.mode`, `audio.allow_conversion`,
`audio.minimum_tier`, `download_concurrency`, `token_refresh_skew`, `prefer_high_res`, most of
`automix`, `library.folders`, `library.watch`, `library.import_sample_kind`, `ui.scale`,
`ui.row_height` and `ui.show_diagnostics`. Check before relying on them.

`AM_LOG` sets the log filter. The other `AM_…` variables are overrides for diagnostics,
described where the code reads them; dumps and session files made with them are private.
Those of `am-cloudsync` work only in a debug build.

### Last.fm

With a configured application, choose **Connect** in Settings → Integrations → Last.fm
and approve the request on Last.fm. The player uses [Web Auth](https://www.last.fm/api/webauth).
The listener does not need a developer account or a password field in the player.

The temporary callback listens only on 127.0.0.1 during sign-in. The registration must
accept a callback with a dynamically assigned port and path. The listener closes when
approval arrives, after five minutes, or on cancellation. The return page confirms
receipt. The player shows the account only once Last.fm accepts the exchange.

A distributor who has explicit approval to include a registration in a desktop application
can supply both `AM_LASTFM_APP_KEY` and `AM_LASTFM_APP_SECRET` at compile time. These values
can be recovered from the executable and build artifacts. Never supply personal credentials
to a release build. The repository and default build include no shared registration.

For a personal setup use **Set Up** with [your own registration](https://www.last.fm/api/accounts).
Alternatively, supply `AM_LASTFM_API_KEY` and `AM_LASTFM_SHARED_SECRET` at launch. This pair
takes precedence. Personal values stay out of source and build logs.
[Last.fm’s updated rules](https://support.last.fm/t/api-update-pro-will-not-be-required-to-use-scrobbling-methods/121188)
allow existing registrations to sign in and scrobble without Pro. Creating a registration
or using Love and Unlove requires Pro on the application owner’s account.

**Manual Finish** retains the [older desktop flow](https://www.last.fm/api/desktopauth)
for existing registrations. Last.fm has deprecated that flow. To revoke access on the
server, use [Last.fm application settings](https://www.last.fm/settings/applications).

#### Favourites and loved tracks

[Last.fm allows existing registrations to scrobble without Pro](https://support.last.fm/t/api-update-pro-will-not-be-required-to-use-scrobbling-methods/121188).
Love and Unlove still need Pro on the app owner's account. When Last.fm declines a rating
for that reason, the player pauses ratings and keeps the session, scrobbles and Now Playing.
**Try Again** allows future ratings without replaying old ones.

**Love Favourites** is on for new connections. You can turn it off before connecting or at
any time afterwards. Connections saved before this option existed leave it off until enabled.
Reconnecting the same Last.fm account keeps its preferences.

- Adding a favourite here sends [Love](https://www.last.fm/api/show/track.love) after the
  change succeeds. Removing a favourite leaves its Last.fm love intact.
- Playing a favourite sends Love once per play after two seconds of real listening. The
  player checks the combined device and Apple Music favourite IDs. If the account list
  is missing or incomplete, it can ask Apple for the rating of the current song alone.
  A list that loads later can still identify that song while it’s playing. Rapid skips,
  seeks and restoring a saved position don’t qualify. There’s no bulk import or history scan.
- For an individual song, choose **Love** or [Unlove](https://www.last.fm/api/show/track.unlove)
  in Settings or right-click the current title and open **Last.fm**. These actions work
  independently of automatic sharing and leave Apple Music favourites unchanged. With
  **Love Favourites** enabled, playing the same favourite again can love it again.
- Only the song title and artist are sent as rating metadata. Ratings are best effort.
  Up to 32 can wait in memory for a request slot. Automatic loves can wait out a temporary
  service delay. Waiting ratings don’t survive pausing Last.fm, disconnecting or restarting.
  A failed rating request isn’t replayed.

#### Listening and privacy

- **Now Playing** shares artist, title and available album, track number and duration.
  Failed live updates aren’t replayed. Live radio streams are excluded.
- **Scrobble Songs** adds the start time in UTC and marks station selections. Under
  [Last.fm’s rules](https://www.last.fm/api/scrobbling), songs must be longer than 30 seconds.
  **Scrobble Timing → Auto** waits for half the duration or four minutes, whichever comes
  first. **75%** and **90%** wait for that share of the full song, including long tracks.
  The player measures audio-engine progress and excludes pauses, seeks and buffering.
  **Skip This Scrobble** skips just the current play. It doesn’t retract Now Playing or a love.
- **Include Local Files** is off by default. All three kinds of sharing require embedded
  artist and title tags for local files. Filename and folder fallbacks stay on this computer.
- **Clean Up Titles** optionally removes recognised remaster, edition and featured-artist
  labels from outgoing copies. It leaves Apple Music metadata, file tags and the originals
  in the pending queue unchanged.
- **Exclude Song** blocks an artist and title together. **Exclude Artist** blocks the artist
  across songs. Matching ignores case and common cleanup labels even when cleanup is off.
  Exclusions cover Now Playing, scrobbles and loves. Matching pending plays are discarded
  after confirmation. Remove an exclusion in Settings or use **Allow Song** or **Allow Artist**
  in the song’s Last.fm menu. Previously excluded listening is never backfilled.
- **Pause Last.fm** in Settings or the player menu stops sharing, cancels outstanding work,
  and preserves the scrobble queue and settings across restarts. Listening during the pause
  never counts. A pause or exclusion can’t retract a request the service already received.

#### Pending plays and storage

The count in Settings includes only scrobbles Last.fm has accepted from this connection
on this device. A current play shows as scrobbled only when its matching batch was fully
accepted. **Clear** discards pending scrobbles without disconnecting or erasing history.

The private `lastfm.dat` file holds up to 500 pending plays for one Last.fm account.
Temporary failures back off and retry oldest first in batches of up to 50. A revoked session
requires new approval. Only the same listener can resume a queue. Turning off scrobbling
or local sharing removes the corresponding pending plays after confirmation. **Disconnect**
or signing out of Apple Music clears the local connection, preferences, exclusions, counts and
queue. Last.fm history is unchanged.

Saving requires the same OS-backed encryption as Apple Music sign-in.
The registration saved after approval includes the shared secret, even when
supplied in the environment. Never share this file. An empty `lastfm.off` marker requests
fresh authorization if a failed save or sign-out leaves an older connection on disk.

The client spaces requests at least one second apart and limits the saved connection to
50,000 calls per UTC calendar month. [Last.fm’s limits](https://www.last.fm/api/tos) apply
across all apps, keys and accounts you control. A single installation can’t track use elsewhere.

The tests use a loopback server and invented plays. Run `cargo test -p am-ui --lib lastfm`.
With a GPU, `cargo test -p am-ui --lib render_lastfm_previews -- --ignored` also renders
the Settings form and player menu under `target/ui-previews`.

## Architecture

Dependencies only point down: no crate knows about the ones above it.

```text
am-app
 └── am-ui
      └── am-catalog ──> am-applemusic ──> am-auth ──> am-fps
           ├── am-cloudsync
           ├── am-local ──> am-meta
           └── am-db
      └── am-audio ──> am-output
           └── am-automix ──> am-analysis
am-core and am-config are used everywhere
```

| Crate | What it does |
|---|---|
| `am-core` | domain model: identifiers, codecs, sample rates, quality |
| `am-config` | typed settings and paths |
| `am-db` | SQLite: library, history, favourites, caches |
| `am-auth`, `am-fps` | sign-in, device identity, session and playback keys |
| `am-applemusic` | catalogue client, HLS manifests, streaming, lyrics, artwork |
| `am-cloudsync` | library sync and uploads |
| `am-output` | devices: WASAPI, ALSA and CPAL |
| `am-audio` | decoders, ring buffer, transport, equalizer, effects |
| `am-analysis` | tempo, beats, key, energy, loudness, structure |
| `am-automix` | chooses how two songs join, and renders it |
| `am-catalog` | one face for Apple's catalogue and the local library |
| `am-local`, `am-meta` | local files, tags and covers |
| `am-connect` | pairing, remote control and handoff between devices of the same network |
| `am-platform` | what differs between systems |
| `am-ui` | the interface, on `rust-glass` |
| `am-app` | the program: arguments, runtime, wiring |
| `am-tests` | tests across crates |

- `am-audio` doesn't know `am-applemusic`: every song is a `TrackSource`.
- `am-automix` prepares audio, and never touches the device.
- Libraries use `thiserror`; only the program uses `anyhow`.
- The engine has a control loop, a decoder thread per deck and the output callback. No network
  and no blocking work in the callback.
- The account snapshot runs at most every five seconds, one at a time. Generation counters drop
  late answers, and a failed read never clears what is already on screen.
- Session and state files are written to a temporary file, then renamed.
- The interface is written in English and translated by `crates/am-ui/src/translations.txt`.
  A test checks that every text is there.

## Playback

```text
play(track)
  ├─ local  → Engine::load_file
  └─ Apple  → AppleTrackSource::open → manifest → rendition → segments, one at a time
Engine::load(source)
  ├─ diagnostics::plan
  ├─ output: WASAPI, ALSA or CPAL
  ├─ decoder thread → lock-free ring buffer
  └─ equalizer, effects, volume, transitions, conversion
```

| System | Shared | Exclusive |
|---|---|---|
| Windows | CPAL → WASAPI | WASAPI, event-driven |
| Linux | CPAL → PipeWire or PulseAudio | ALSA `hw:`, asking the sound server for the card |
| macOS | CPAL → Core Audio | Core Audio in hog mode, physical format at the rate of the song |

In exclusive mode, the *Bit-perfect* switch of the settings, `DirectPacker` hands the decoded
samples to the device without passing from the mixer: equalizer, effects, even volume and
transitions don't apply. The device is given back when the music pauses.

- Shared output is never bit-perfect: the system mixer is in the path.
- `PathReport::is_bit_perfect` needs the rate of the song, a layout with room for all its bits,
  the volume at its maximum and exclusive access. A song of 16 bits in a container of 24 or 32
  is intact: the added bits are zeros. It comes from what the device accepted; the proof from
  end to end is `crates/am-output/tests/loopback.rs`, which records a virtual cable in the CI (on Linux: `scripts/loopback-vm.sh`).
- On macOS samples travel as floats, exact up to 24 bits: a song of 32 is reported as changed.
- Codec, rate, depth and channels come from the manifest or the file. An unknown rendition is
  treated as AAC.
- Dolby Atmos plays as the two-channel mix made for headphones. Surround files are folded down
  on stereo outputs.
- With AutoMix, `Engine::queue_blend` puts the prepared passage in place of the end of the song.
  If it isn't ready in time, a short fade takes over.
- `cache_track_in_ram` has no size limit and can take a lot of memory with Hi-Res songs.

## Apple Music services

None of this is a public, stable interface. The modules named here are the reference.

**Catalogue** (`am-applemusic`). REST on `amp-api.music.apple.com`: search, songs, albums,
artists, playlists, stations, charts, editorial pages, lyrics, and the user's library, pins,
ratings and history under `/v1/me`. Lists are paged through `next`. `songs` and
`library-songs` are different types: a song uploaded by the user only has a library ID.
A `401` renews the token once, `429` and `5xx` back off, `404` isn't retried.

**Sign-in** (`am-auth`). Apple sign-in uses SRP and two-factor codes. The app asks for
consent before following a cloud library authorization prompt. An approval applies once to
the requesting account and device. Signing in with a cookie discards previous native Store
credentials. The CLI rejects `--cookie` and never searches the working directory for cookies.
Prefer the hidden prompts over setting `AM_PASSWORD` or `AM_COOKIE` in your environment.

**Credential storage.** Debug and release builds require macOS Keychain, Linux Secret Service,
Windows DPAPI or Android Keystore. On startup the app encrypts legacy session and device files.
Last.fm and Connect migrate old files when opened. A failed migration preserves the original
file and blocks use of its contents. Unlock the keyring and restart to retry. The desktop
`--logout` command can remove the session even when decryption is unavailable. Older builds
may be unable to read migrated files. Tests use an explicitly selected in-memory keyring
on macOS and Linux.

**Streaming** (`am-applemusic`, `am-fps`). HLS with fragmented MP4, read by byte range. Library
songs that aren't in the catalogue go through `webPlayback`.

**Playlists** (`playlist_edit.rs`). Create, add, remove, reorder and delete under
`/v1/me/library/playlists`. Reordering writes the whole order again.

**Songs and albums of the account.** Read page by page from `/v1/me/library/songs` and
`/v1/me/library/albums`, only while a page that lists them is open, and joined with the files of
this computer. The artists are those of the songs. A list that doesn't come is asked for again.

**Library sync** (`am-cloudsync/src/daap.rs`). The app needs it: without a first successful
connection it shows the sign-in page, or one to try again. After that, a network failure
doesn't close anything. Things worth knowing:

- `ulid` is the REST ID, `miid` the numeric cloud ID used by edits, `mper` the 64-bit persistent
  ID, `minm` the name.
- Every added or moved pin needs a **new** location UUID: with an old one the server answers
  "done" and does nothing.
- The snapshot is read again after every edit.
- The server ignores offset and limit on stations, so their songs are paged locally.

**Uploads** (`sgcourier.rs`). The user's own files go to their iCloud library in steps that the
server drives: request, hash, fingerprint, upload, report. An upload is finished only after
`all-work-completed`, not when an HTTP call succeeds. The fingerprint is synthetic, and this
path is still experimental.

**Stations** (`stations.rs`). *Create Station* uses the station of the song, `ra.<song id>`, like
Apple's web player. Genius stations made in the past are still read and played.

**Artwork and lyrics.** Artwork addresses have `{w}`, `{h}`, `{c}` and `{f}` to fill in. Lyrics are
TTML, word by word when Apple has the timing.

## Local library and sync

### Restoring the last view

**Remember Library** saves metadata under `library-v1/` in the system cache directory.
The current sign-in selects a private cache namespace. The sidebar is read first, then
Home and the library lists that Apple has already returned. A successful live response
takes precedence, including an empty list. The cache cannot start playback by itself.

Each playlist has a separate compressed file. Opening one reads only its own file and
keeps the saved rows available until the replacement finishes. Only playlists that were
opened are saved: nothing is asked of Apple just to fill the cache.

### Reading the lists of the account

Songs, albums and favourites are read each on its own (`library_lists.rs`), beside the
playlists, folders and pins, and only for the open page. The pages of a list are read four
at a time. A list that was read a moment ago isn't read again when its page is reopened,
unless the change listener said that the library changed. A list that fails, or comes with
a page missing, leaves the previous one in place.

The playlist files have a combined 128 MiB budget. A single file is limited to 16 MiB
compressed and 64 MiB decoded. Incomplete or unreadable files fall back to the normal
loader. Individual caches can be evicted and rebuilt. No SQLite migration is needed.

The snapshots contain personal library metadata. They are compressed, not encrypted.
They contain no account credentials, audio, or animated-cover streams. Signed artwork
is represented by its local cache identity. Turning the option off or signing out
removes the current snapshot and leaves offline downloads and history alone.

Run `cargo test -p am-ui --lib library_cache` for temporary-directory and loopback
tests, including progressive replacement of a 1,852-song playlist.

- Scanning reads tags with `am-meta`, updates the database and doesn't follow symlink loops.
- A local song and its uploaded copy are matched by title, artist and length, within about
  three seconds.
- A partial answer from the cloud never deletes local rows.
- Anything that deletes asks for confirmation.

## Tests

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

CI runs them on Windows and Linux, and `main` also makes a release build. Development builds keep
only line numbers for the debugger: set `CARGO_PROFILE_DEV_DEBUG=full` to see variables too.

- `am-audio/tests/transport.rs`: transport, seeking, gapless playback, exact samples.
- `am-audio/tests/realtime_alloc.rs`: no allocations on the real-time path.
- `am-tests/tests/`: scanning, catalogue, engine and interface state together.

**README clips.** `cargo test -p am-ui --lib record_readme -- --ignored` records `docs/media`; it
needs a GPU and ffmpeg. With `AM_SESSION` set to the path of a `session.json` the pages are the ones
of that account, read only; without it, songs are invented. `AM_CLIPS=02,14` records only some.

## Keeping secrets out

Never commit or paste into an issue: passwords, cookies, tokens, `session.json`, `lastfm.dat`, device files,
account identifiers, network dumps or personal paths. Test vectors in `testdata/` hold no
account data. Before every commit, check that none of these slipped in.

## Licences

The project's own code is **MIT OR Apache-2.0**. `am-fps` adapts parts of kotone (MIT) and `am-auth`
derives from hiro (AGPL-3.0-only), whose terms apply to a build that includes it.
[LICENSE-THIRD-PARTY.md](../LICENSE-THIRD-PARTY.md) has the details: read it before distributing
anything. This project is not affiliated with Apple.
