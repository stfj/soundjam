<div align="center">

<img src="crates/am-ui/assets/soundjam.png" width="128" alt="Soundjam"/>

# Soundjam

A fork of [apple-music-rust](https://github.com/cheditx/apple-music-rust).

### *Apple Music on your PC, the way it feels on an iPhone.*

A native desktop player for **your own Apple Music subscription**, written in **Rust**:<br/>
**lossless up to 24-bit / 192 kHz on Windows and Linux**, animated lyrics, liquid glass that takes the colours<br/>
of the song, a studio equalizer, DJ-style transitions and sped up / slowed + reverb, live.

[![CI](https://github.com/stfj/soundjam/actions/workflows/ci.yml/badge.svg)](https://github.com/stfj/soundjam/actions/workflows/ci.yml)
![Windows 10 and 11](https://img.shields.io/badge/Windows-10%20%7C%2011-0078D4)
![Linux](https://img.shields.io/badge/Linux-Wayland%20%7C%20X11-FCC624)
![Lossless up to 24-bit 192 kHz](https://img.shields.io/badge/Lossless-24--bit%20%2F%20192%20kHz-1DB9A0)
![Rust 1.90+](https://img.shields.io/badge/Rust-1.90%2B-B7410E?logo=rust)
![11 languages](https://img.shields.io/badge/Languages-11-8A2BE2)
![Status: alpha](https://img.shields.io/badge/Status-alpha-orange)

[Lossless](#lossless-on-windows-and-linux) · [Bit-perfect](#bit-perfect-output) · [See it](#see-it) · [Always in sync](#always-in-sync-with-apples-apps) · [Why](#why-this-exists) · [Is it safe?](#is-it-safe) · [Install it](#install-it)

<img src="docs/media/19-colors.webp" alt="The whole window changes colour with each song" width="100%"/>

<sub>Real recordings of the app with a real Apple Music account. The profile, the sample playlist and the lyrics shown are made up.</sub>

</div>

> [!IMPORTANT]
> This is an **unofficial** project, not made, endorsed or supported by Apple. You need your own active
> Apple Music subscription.

## Lossless, on Windows and Linux

<img src="docs/media/24-lossless.webp" alt="Choosing Lossless and Hi-Res in the settings, then the badge that shows ALAC, 24 bit, 96 kHz" width="100%"/>

**Every detail of the recording, on Linux too.** Apple has no Apple Music app for Linux, and
[its page about lossless](https://support.apple.com/en-us/118295) doesn't list it. Here lossless has the same place
on both systems: pick it once and every song that has it plays that way.

| Format | What you hear |
|---|---|
| **Normal** | AAC at 256 kbps, light on your connection |
| **Lossless** | ALAC up to 24-bit / 48 kHz, like a CD or better |
| **Hi-Res Lossless** | ALAC up to 24-bit / 192 kHz, the best Apple Music has |

- **No guessing.** Click the badge in the player bar and read the codec, bits and frequency really playing, not the ones promised.
- **Never a silent song.** If a song doesn't exist in the format you chose, the best one available plays, and the badge says so.
- **Your DAC gets its due.** Above 48 kHz you need headphones or a DAC that support it.

### AirPlay on macOS

Click **AirPlay** in the player bar or go to **Settings → Audio Quality → AirPlay**.
Choose a speaker or TV in the dialog and click **Use Picker** for app-only playback.
If a receiver stays silent, select it in **Control Center → Sound**, then click **Use Mac Route**.
This uses the Mac’s connected AirPlay output directly and routes other Mac audio there too.
Reopen **AirPlay** and click **Restore Previous Output** to leave AirPlay in Soundjam.
If you changed the Mac’s default output, change it back in Control Center as well.
The app keeps your local device and bit-perfect preferences for when you switch back or relaunch.

### Friends on macOS

Open **Library → Friends** in the packaged app on macOS 14 or later. This first version supports one group at a time and Bluesky-hosted accounts with Spaces access. Each person signs in through their browser. Soundjam uses a temporary local callback and stores the session in macOS Keychain. There’s no Soundjam account or separate server to run.

1. The host selects **Create or Open My Group**. In **Group settings**, add each friend by their full Bluesky handle.
2. Each friend signs in, enters the host’s handle and chooses **Join Group**.
3. Open the **•••** menu for a song, album or playlist, choose **Share with Friends…**, add an optional note and click **Share with Group**.
4. Open a conversation to listen, comment or reply to someone. The **New** filter includes new replies on older shares. The queue checks for updates once a minute while Soundjam is open. Use **Sync Now** for an immediate check. Read markers stay on each Mac.

Shares use Apple Music references or an ordered snapshot of track titles, artists, albums and available catalog IDs. A snapshot can have up to 300 tracks, with a 90,000-byte limit for the whole post. Notes and replies can have up to 2,000 characters. Soundjam excludes audio and file paths. When you play or match a snapshot, Soundjam checks your library first and searches Apple Music for missing songs by title and artist if connected. You can review the matches and save them as a playlist.

Everyone in the group can see the membership, shares, notes and replies. Names come from each writer’s Bluesky handle, falling back to their account identifier if the handle can't be verified. [Bluesky Spaces](https://atproto.com/guides/spaces) restrict access to members without end-to-end encryption. The host can remove members in settings. Signing out disconnects this Mac and leaves membership and posts in place.

### Playlist order

Unfiled playlists in the sidebar start with the newest creation year. For Apple Music playlists that lack a creation date, Soundjam uses the year added to your library when available. Undated playlists come last. Pins and folders keep their order.

### Create a playlist with Claude

Open **Create Playlist → Create with Claude…** and describe what you want. For example, “Keep these two songs, add six tracks for a late drive and end with the quieter one.” You can start from a song, album or playlist menu, or pick songs under **Add Some Songs** in the editor.

- **Keep selected** mixes your picks with recommendations. **Inspiration only** replaces your picks with new suggestions when you accept the draft. **Reorder only** uses exactly your selection and needs at least two songs.
- Click **Generate Draft** to send the request. Soundjam matches the returned titles and artists against your library, then searches Apple Music for missing suggestions if connected. Check the order and the list of unmatched songs. Only matched songs go into the playlist.
- **Use Draft** fills the editor and keeps any name and description you already entered. Make any changes and click **Create** to save. Choose **Only on This PC** to keep the playlist local.

**Choosing a connection**

- On macOS and Linux, the default runs your own [Claude Code CLI](https://code.claude.com/docs/en/headless). Install a current version and sign in with `claude auth login` in Terminal. Soundjam looks for `claude` in `~/.local/bin`, `/opt/homebrew/bin`, `/usr/local/bin` and `/usr/bin`. The CLI manages its own login and uses your account’s plan limits and billing settings. Soundjam disables tools and session saving for these requests and excludes API keys from the CLI environment. There is no automatic switch to the paid API.
- **Claude API** uses Anthropic’s [Messages API with structured JSON](https://platform.claude.com/docs/en/build-with-claude/structured-outputs) and is billed separately. Enter a key for one request or launch Soundjam with `ANTHROPIC_API_KEY` set. Soundjam does not save the key to disk.

Claude receives your description, the chosen mode and the selected songs’ titles, artists, albums, genres and durations. The request excludes audio, file paths, artwork and the rest of the library. The limits are 2,000 characters, 60 selected songs and 30 new recommendations per request.

### Manual Play

Open **Library → Manual Play** and subscribe to a suggested publication or enter a public HTTPS website, RSS, Atom or newsletter address. A website needs to advertise a feed. Substack homepages also work. Soundjam does not sign in to publications or read email.

- Search by artist, title, genre or source. Switch between the list and **Record crate**, filter by publication, or browse **New**, **Upcoming**, **Historic**, **Starred** and **History**. Set the age for Historic in **Manual Play → Settings**.
- Open a release to read coverage, play individual tracks, queue the album or explore the other work of credited artists. Soundjam uses your existing Apple Music connection for playback. You can browse without signing in and choose another service in Settings. External services open a direct link when available and a search otherwise.
- Soundjam reads the most recent 50 entries per feed. It looks for Apple Music links and recognizable artist and release names in headlines and newsletter headings. Some posts may be missed or misidentified. Check the linked article or use **More → Search Soundjam** when a match is wrong.
- **Sources** lets you rename, refresh or remove subscriptions. Removing a source keeps played and starred releases. The feed refreshes about hourly while the app runs unless you disable automatic refresh.

**Data and network activity**

There are no default subscriptions. After you subscribe, Soundjam contacts your chosen feeds and sends release identifiers or artist and title searches to Apple for public catalog metadata. Opening a release looks up additional credits on MusicBrainz. If that service is unavailable, the track list can still provide recording artists. Read article opens the source in your browser. Soundjam saves the index as <code>soundjam-discovery.json</code> in its data directory.

Optional **Folder sync** uses a private folder you select on each Mac, for example in iCloud Drive. While Soundjam is open it exchanges subscription addresses and names, stars, played releases and removal timestamps using one readable JSON file per installation. Use a folder only you can write to. Do not add private feed URLs with secrets. Stopping sync leaves the existing files in that folder. This does not connect to the separate [Manual Play app](https://manualplay.com/) or its iCloud container.

### Bit-perfect output

With **Bit-perfect** on, the app takes the sound card for itself, sets it to the rate of each song and hands it the
decoded samples unchanged, with no system mixer in between. It works on Windows (WASAPI exclusive mode), Linux
(the ALSA `hw:` device) and macOS (hog mode).

**How to turn it on**

1. Open **Settings** and go to **Audio Output**.
2. Choose your DAC or sound card, or leave **System Default**.
3. Switch **Bit-perfect** on.
4. Keep the volume of the app at **100%** and set the loudness on your DAC or amplifier. Start with it low.
5. For the original samples, choose **Lossless** or **Hi-Res Lossless** as the song format.

While a song plays, the line under the switch says **Intact** or **Not intact**, and why.

**While it is on**

- The equalizer, effects, even volume and transitions are skipped.
- Other apps are silent while music plays. The device is given back when you pause.
- On macOS, Bluetooth headphones and speakers are not taken: Bluetooth compresses the sound anyway, so the song plays
  through the system mixer.
- If the device can't be taken, the song plays through the system mixer and the app tells you why. On Windows, check
  that the device's properties, under *Advanced*, allow applications to take exclusive control.

It has been checked sample by sample on virtual devices on all three systems, at 44.1, 96 and 192 kHz in 16 and
24 bit, but not yet on a physical sound card. On macOS, songs with 32-bit samples are not exact.

### Dolby Atmos, on headphones

Pick **Dolby** as the song format and songs with a Dolby Atmos mix play in the version Apple prepares for headphones:
the sound opens up around you, on any pair, with no extra app to install. Songs without that mix play in the best quality available.

It is a two-channel mix made for headphones, so it doesn't send separate sound to the speakers of a home theatre.
Your own surround files, up to 7.1, are folded down properly on stereo speakers and headphones, voices included.

## Why this exists

Apple Music is beautiful on an iPhone. On Windows, frankly, it isn't, and on Linux there is no app at all.
This is what living with Apple's Windows app has been like for us:

- **It's ugly.** It looks like an afterthought next to the iPhone app.
- **It's buggy.** More than once it signed us out and wouldn't let us back in until we uninstalled and reinstalled it.
- **It's heavy.** It takes more memory than a music player should, even when nothing is playing.

So we made our own: **the care of the iPhone app on the computer**, plus the things listeners do today that
Apple's app doesn't offer.

**Memory and processor, side by side**

| Memory in use | apple-music-rust | Apple Music for Windows |
|---|:---:|:---:|
| Open on Home, nothing playing | **136 MB** | 214 MB |
| Playing, normal quality | **136 MB** | 257 MB |
| Playing, lossless | **213 MB** | 382 MB |
| Playing, lossless, minimized | **179 MB** | 418 MB |

- **It streams, it doesn't stockpile.** Our player fetches a song piece by piece as it plays and keeps only a few
  pieces in memory. In normal quality, Apple's app downloaded the whole song at once and left two copies of it on the disk.
- **It's light in the background.** Minimized, it stops drawing and used 0.26% of the processor, against 0.35% for
  Apple's app. With the window open it's the other way round, 1.3% against 0.2%: that's the price of everything that moves.

<sub>Measured on 29 December 2026 on one PC (Windows 11, Ryzen 7 9850X3D, RTX 4070), with the same song playing in both apps. Memory is what Task Manager shows, adding up all the processes of each app; the processor figure is a share of the whole CPU. These are single, short runs (the minimized one lasted about 15 seconds) with Apple Music 1.1795.15106, so your numbers will vary.</sub>

### How it was made

By **reverse engineering Apple's native Windows app**: we studied how it signs in, syncs the library and talks to
Apple's services, then wrote our own client in Rust. A few parts build on the work of other open-source projects,
credited in [LICENSE-THIRD-PARTY.md](LICENSE-THIRD-PARTY.md).

| It looks alive | It sounds the way you want | It stays yours |
|---|---|---|
| Covers move, lyrics are sung word by word, and the glass takes the colours of what is playing. | Free-form equalizer, transitions like a DJ's, speed and reverb while the song plays. | Native Rust, no browser running the interface, no tracking of ours, and every line can be read. |

<sub>AI provided a tremendous amount of help in the creation of this splendid program.</sub>

## See it

From the first start to the last page, in order.

### First start

<table>
<tr>
<td width="55%"><img src="docs/media/01-welcome.webp" alt="Hello screen, language, light or dark, sign in"/></td>
<td><b>Hello.</b><br/>Swipe up, pick one of 11 languages, light or dark, and sign in with your Apple Account. Two-factor codes are supported.</td>
</tr>
</table>

### Find music

<img src="docs/media/02-home.webp" alt="Home of a real account, with moving covers" width="100%"/>

**Home.** The same as in Apple's apps: your picks, your mixes and what you played last, with covers that move.

<table>
<tr>
<td width="50%"><img src="docs/media/03-browse-radio.webp" alt="New and Radio pages"/><br/><b>New and Radio.</b> New releases, charts, music videos, live channels and stations.</td>
<td width="50%"><img src="docs/media/04-search.webp" alt="Search"/><br/><b>Search.</b> Songs, artists, albums and playlists, with filters and recent searches. Play a result and music with the same feel follows it.</td>
</tr>
<tr>
<td><img src="docs/media/08-artist.webp" alt="Artist page"/><br/><b>Artists.</b> Moving portrait, latest release, top songs and albums.</td>
<td><img src="docs/media/05-album.webp" alt="Album page and its menu"/><br/><b>Albums.</b> The page melts into the cover. Every option is behind the three dots.</td>
</tr>
<tr>
<td colspan="2" align="center"><img src="docs/media/06-playlist.webp" alt="A song dragged inside a playlist" width="70%"/><br/><b>Playlists.</b> Search, sort, and drag songs into place.</td>
</tr>
</table>

### Your library

<table>
<tr>
<td width="50%"><img src="docs/media/09-library.webp" alt="Library pages"/><br/><b>Library.</b> Albums, songs, recently added, favourites and history.</td>
<td width="50%"><img src="docs/media/07-new-playlist.webp" alt="Creating a playlist"/><br/><b>New playlist.</b> Name, songs and a cover, even one pasted from the clipboard. On all your devices or only on this PC.</td>
</tr>
<tr>
<td><img src="docs/media/10-song-options.webp" alt="Song menu and properties"/><br/><b>Every song, your way.</b> Fix its title, cover and lyrics; give it a volume, an equalizer, a start and an end of its own.</td>
<td><img src="docs/media/20-your-files.webp" alt="Adding a file from the computer"/><br/><b>Your files.</b> Drop in an MP3, M4A, FLAC, WAV, AIFF, OGG or Opus. Keep it on this PC or send it to your Apple Music library.</td>
</tr>
</table>

### The player

<img src="docs/media/14-lyrics.webp" alt="Animated lyrics page with three songs" width="100%"/>

**Lyrics.** They light up word by word, over the moving cover, when Apple Music has the timing for the song.<br/>
<sub>The songs are real; the words in the clip are ours, because the lyrics belong to their authors.</sub>

<table>
<tr>
<td width="50%"><img src="docs/media/11-mini-player.webp" alt="Player bar"/><br/><b>Player bar.</b> Songs slide in and out. Click the badge to see the format you are really hearing.</td>
<td width="50%"><img src="docs/media/13-immersive.webp" alt="Immersive player"/><br/><b>Immersive player.</b> The cover fills the window, the words arrive as they are sung and the edges glow. It opens from the cover in the player bar.</td>
</tr>
<tr>
<td colspan="2" align="center"><img src="docs/media/15-queue.webp" alt="Queue and sleep timer" width="70%"/><br/><b>Queue.</b> Drag to reorder, let similar songs go on when it ends, or set a sleep timer. Use the list with a plus to make a playlist from the current song and the songs you queued.</td>
</tr>
</table>

### The sound

<table>
<tr>
<td width="50%"><img src="docs/media/16-effects.webp" alt="Speed and reverb"/><br/><b>Sped up, slowed, reverb.</b> Change them while the song plays, save your own mixes, or keep one for a single song.</td>
<td width="50%"><img src="docs/media/17-equalizer.webp" alt="Equalizer"/><br/><b>Equalizer.</b> Ten bands with 22 presets, or a professional one with up to 24 free filters. It opens Equalizer APO, AutoEq and Peace profiles.</td>
</tr>
<tr>
<td colspan="2" align="center"><img src="docs/media/18-automix.webp" alt="AutoMix" width="70%"/><br/><b>AutoMix.</b> Finds the right spot in both songs and blends them: bass swaps, filters, loops, tempo and key. About 10, 20 or 30 seconds; or a plain fade.<br/><br/><sub><b>Honestly?</b> It isn't great yet, and it doesn't compare to Apple's own AutoMix. But we gave it a try! If you know how to make it better, your help is very welcome: <a href="https://github.com/cheditx/apple-music-rust/pulls">open a pull request</a>.</sub></td>
</tr>
</table>

### Light, too

<img src="docs/media/02-home-light.webp" alt="Home in the light appearance" width="100%"/>

**Light or dark, your choice.** The light appearance takes the colours of the song as well.

<table>
<tr>
<td width="50%"><img src="docs/media/05-album-light.webp" alt="Album page, light"/><br/><b>Albums.</b></td>
<td width="50%"><img src="docs/media/08-artist-light.webp" alt="Artist page, light"/><br/><b>Artists.</b></td>
</tr>
<tr>
<td><img src="docs/media/03-browse-radio-light.webp" alt="New and Radio pages, light"/><br/><b>New and Radio.</b></td>
<td><img src="docs/media/04-search-light.webp" alt="Search, light"/><br/><b>Search.</b></td>
</tr>
<tr>
<td><img src="docs/media/09-library-light.webp" alt="Library pages, light"/><br/><b>Library.</b></td>
<td><img src="docs/media/21-settings-light.webp" alt="Settings, light"/><br/><b>Settings.</b></td>
</tr>
</table>

### Make it yours

**Discord Rich Presence** is optional. Preview the text, artwork, progress and links
in Settings before sharing. Choose what to hide and how long to show a paused song.
[Setup](docs/DEVELOPMENT.md#discord) needs only the Discord desktop app.

<table>
<tr>
<td width="50%"><img src="docs/media/21-settings.webp" alt="Settings and languages"/><br/><b>Settings.</b> Theme, size of the app from 80% to 225%, font and emoji, song format, transitions, sound, output and language, all in one page.</td>
<td width="50%"><img src="docs/media/22-account.webp" alt="Account page"/><br/><b>Account.</b> See your play count, how many different songs you heard and your top five on this PC for this month, this year or all time.</td>
</tr>
<tr>
<td align="center"><img src="docs/media/23-compact.webp" alt="Narrow window" width="60%"/></td>
<td><b>Any size.</b> In a narrow window the app rearranges itself like a phone.<br/><br/><b>Also inside:</b> media keys, the Windows media panel and MPRIS on Linux (`playerctl`, desktop bars, lock screen), buttons on the taskbar preview, Apple Music links that open here, music videos in the app with a choice of quality.</td>
</tr>
</table>

### Last.fm

Last.fm is off by default. To connect it, open **Settings → Last.fm → Set Up**. Choose
**Get API Key** to [register a desktop app](https://www.last.fm/api/account/create).
Last.fm [requires Pro for API access](https://www.last.fm/api/authentication). Enter your API key
and shared secret, choose **Connect**, approve access on Last.fm in your browser, then choose **Finish**.

**Love Favourites** is on for new connections. Adding a favourite or listening to one
for two seconds marks it as loved on Last.fm. You can turn this off before connecting.
Removing a favourite keeps the Last.fm love. You can choose **Unlove** in the player.

**Now Playing** and **Scrobble Songs** work independently. To leave one play out of your history,
right-click the song title in the player and choose **Skip This Scrobble** before it counts.
For a longer break, choose **Pause Last.fm** in the same menu or in Settings. This pauses
all Last.fm sharing and keeps pending scrobbles until you resume, even after a restart.
Settings shows how much more listening time a song needs and when Last.fm has accepted it.
Local files stay private unless you enable **Include Local Files**. **Disconnect** removes the
connection and pending scrobbles from this computer. [Setup and privacy details](docs/DEVELOPMENT.md#lastfm)

## Always in sync with Apple's apps

**Remember Library** shows your last saved playlists and songs while Apple Music checks
for changes. It saves song details on this computer. Music for offline listening still
needs to be downloaded separately. Turn it off in Settings to clear the saved details.

<img src="docs/media/25-in-sync.webp" alt="A song is liked and a playlist is pinned from the sidebar" width="100%"/>

**It is the same library, not a copy.** Pin a playlist here and it is pinned on your iPhone. These changes are saved
on your Apple Music account, so Apple's apps show them too:

| Goes to your account | Stays on this PC |
|---|---|
| Pinned playlists and songs, and their order | Speed, reverb and equalizer |
| Favourites | Effects you save, and settings |
| Playlists you create, reorder or give a cover | Anything you mark *Only on This PC* |
| Songs and albums you add, songs you remove | Animated lyrics you write yourself |
| Your own files, if you send them to *All Devices* | |
| Title, cover, stars, volume, start and end of the songs in your library | |

What you play here also shows up in Recently Played. Changes can take a moment to reach the other devices.

## Is it safe?

A fair question for anything that asks for your Apple password. Here is what the app does, and what it can't promise.

**What protects you**

- **Your password goes to nobody but Apple, and never as plain text.** Sign-in uses SRP, a method that proves you know the password without sending it. The app doesn't save it.
- **Device authorization requires your approval.** If Apple requests authorization for the cloud library, the app shows the request. You can authorize that device or decline and sign out.
- **Soundjam checks [stfj/soundjam](https://github.com/stfj/soundjam/releases) for updates.** It checks at launch and every five minutes while open. Use **Settings → General → Updates → Check** to check immediately.
- **Two-factor authentication stays on.** Apple still asks for your code.
- **No accounts, servers, ads or analytics of ours.** The app reports plays to Apple Music for Recently Played. Sharing with [Last.fm](#lastfm) starts only if you connect it.
- **You can check.** The source is all here, and automatic tests run on every change for Windows and Linux.

**What you should know**

- **It isn't an official app.** It relies on Apple services that aren't documented for others. They can change and break it, and using it may go against [Apple's terms](https://www.apple.com/legal/internet-services/itunes/). We can't rule out consequences for your account.
- **Saved credentials require encryption.** The app uses macOS Keychain, Linux Secret Service, Windows DPAPI or Android Keystore. If secure storage is unavailable, saving fails. When upgrading, keep your keyring unlocked so the app can encrypt older files. A failed migration leaves the original file in place. Never share the app's data folder. Signing out removes the session and keeps the device profiles.
- **Logs can contain your email address.** Look before attaching one to an issue.
- **Private updates use your existing [GitHub CLI](https://cli.github.com/) login.** Each person needs read access to the repository. Run `gh auth login` once if needed. Soundjam asks the CLI for release details and never reads or saves a GitHub token. If the CLI is unavailable or the request fails, it tries the same repository anonymously.

### Publishing and receiving updates

Soundjam offers the latest stable GitHub Release when its version is higher than the installed build. Pushing commits to `main` alone won't trigger a prompt. To ship an update, bump the workspace version in `Cargo.toml`, update `Cargo.lock` and push a matching version tag such as `v0.2.11`. The [release workflow](.github/workflows/release.yml) builds the packages and publishes the release. Drafts and prereleases are skipped.

On macOS, **Download** opens the release in your browser. Sign in with a GitHub account that can access the repository, download the matching Soundjam ZIP, quit the old app and replace it. **Remind Me Later** defers the prompt for that version for a day.

## Install it

### Download

Use [Soundjam releases](https://github.com/stfj/soundjam/releases) or [build Soundjam locally](#build-soundjam-on-an-apple-silicon-mac). The available files depend on which platforms built successfully.

| System | File | How to start it |
|---|---|---|
| **Windows 10 and 11** | `windows-x64.exe` | Double-click it: there is nothing to install. If it doesn't open from Downloads, copy it to another folder and open the copy |
| **Windows 11 on ARM**, such as Snapdragon laptops | `windows-arm64.exe` | The same |
| **Ubuntu, Debian, Linux Mint, Pop!_OS** | `linux-x64.deb` | `sudo apt install ./apple-music-rust-linux-x64.deb`, then open it from your apps |
| **Fedora** | `linux-x64.rpm` | `sudo dnf install ./apple-music-rust-linux-x64.rpm`, then open it from your apps |
| **Arch Linux**, Manjaro, EndeavourOS | `linux-x64.pkg.tar.zst` | `sudo pacman -U ./apple-music-rust-linux-x64.pkg.tar.zst`, then open it from your apps. From version 0.2.4; [more here](packaging/aur/README.md) |
| **Any Linux (AppImage)** | `linux-x64.AppImage` | `chmod +x apple-music-rust-linux-x64.AppImage && ./apple-music-rust-linux-x64.AppImage` |
| **Any other Linux** | `linux-x64.tar.gz` | `tar -xzf apple-music-rust-linux-x64.tar.gz && ./apple-music-rust` |
| **Linux on ARM** | the same, with `linux-arm64` | The same |
| **Mac** with an Apple processor | `Soundjam-macos-arm64.zip` | Open the zip and move the app to Applications |
| **Mac** with an Intel processor | `Soundjam-macos-x64.zip` | The same |

- **The ARM and Mac files are new and have not been tried on a real computer yet.** If one doesn't work, open an issue. A release may leave out a system that could not be built.
- **The programs aren't signed.** Windows may show a warning the first time. On a Mac, after the first attempt, allow the app in System Settings, Privacy & Security.
- **The font.** If San Francisco isn't on your computer, the app takes it from Apple's site the first time it starts, about 14 MB, and shows the system font until then. It isn't included in the downloads because Apple doesn't let others hand it out, and [its licence](https://developer.apple.com/fonts/) is Apple's own. Settings also has other fonts, or one from a file of yours.
- **Emoji** are those of your system. If you have Apple's, as an installed font or as `AppleColorEmoji.ttf` among your downloads, the app finds and uses them by itself; Settings can take them from any other file.
- **Linux** needs glibc 2.35 or newer, as in Ubuntu 22.04, Debian 12 and any recent Fedora or Arch, with a Vulkan driver, which desktop systems normally have.
- **AppImage** still uses your system's glibc 2.35+, Vulkan, and xkbcommon; on NixOS, run it with `appimage-run`.

### Build Soundjam on an Apple Silicon Mac

With Rust and Xcode command line tools including Swift 6 installed, run these commands from the project directory. The packaging script builds and signs the native Friends helper.

```sh
cargo build --release --locked -p am-app --target aarch64-apple-darwin
bash scripts/package-macos.sh target/aarch64-apple-darwin/release/apple-music-rust macos-arm64
```

The locally signed app is in `dist/Soundjam-macos-arm64.zip`.

### Build it on Linux

The same commands work on **Fedora**, **Ubuntu**, **Debian**, **Linux Mint**, **Pop!_OS**, **Arch**, **Manjaro** and **openSUSE**. You only need `git`.

```bash
git clone https://github.com/stfj/soundjam.git
cd soundjam
bash scripts/install-linux.sh
```

The script finds out which distribution you have, installs what is missing (Rust too), builds the app and adds it to your apps menu. It asks for your password only to install the packages.

| | |
|---|---|
| **Update** | `git pull && bash scripts/install-linux.sh` |
| **Remove** | `bash scripts/install-linux.sh --uninstall` |

<details>
<summary><b>Prefer to do it by hand?</b></summary>

<br/>

Install [Rust](https://rustup.rs) 1.90 or newer and the packages of your distribution, then run `cargo build --release -p am-app`.

**Fedora**

```bash
sudo dnf install gcc git pkgconf-pkg-config alsa-lib-devel libxkbcommon-devel libxkbcommon-x11 \
  wayland-devel libX11-devel libXi-devel libXcursor-devel libXrandr-devel \
  vulkan-loader mesa-vulkan-drivers
```

**Ubuntu, Debian, Linux Mint, Pop!_OS**

```bash
sudo apt install build-essential git pkg-config libasound2-dev libxkbcommon-dev libxkbcommon-x11-0 \
  libwayland-dev libx11-dev libxi-dev libxcursor-dev libxrandr-dev \
  libvulkan1 mesa-vulkan-drivers
```

**Arch, Manjaro**

```bash
sudo pacman -S --needed base-devel git alsa-lib libxkbcommon libxkbcommon-x11 wayland \
  libx11 libxi libxcursor libxrandr vulkan-icd-loader
```

**openSUSE**

```bash
sudo zypper install gcc git pkgconf-pkg-config alsa-devel libxkbcommon-devel libxkbcommon-x11-0 \
  wayland-devel libX11-devel libXi-devel libXcursor-devel libXrandr-devel libvulkan1
```

</details>

### Build it on Windows

You need [Rust](https://rustup.rs) 1.90 or newer and the *Desktop development with C++* tools of Visual Studio.

```powershell
git clone https://github.com/stfj/soundjam.git
cd soundjam
cargo build --release -p am-app
```

The app is `target\release\apple-music-rust.exe`.

Found a problem? [Open an issue](https://github.com/stfj/soundjam/issues).

## Keyboard

| Key | Does | Key | Does |
|---|---|---|---|
| `Space` | Play or pause | `S` | Shuffle |
| `N` / `P` | Next / previous | `R` | Repeat |
| `←` / `→` | Back / forward 5 seconds | `M` | Mute |
| `+` / `-` | Volume | `Ctrl` + `F` | Search |

You can also use **Ctrl + Space** to play or pause, **Ctrl + ←/→** to change songs,
**Ctrl + ↑/↓** to adjust the volume and **Ctrl + Alt + ←/→** to seek by five seconds.
On macOS use Command and Option in place of Ctrl and Alt. **Control + Command + F** or the green button
fills the screen, and the green button with Option only makes the window larger. **Shift + Command + M**
opens and closes the mini player, which stays above the other apps; a double click on it changes its size.

## License

[MIT or Apache-2.0](LICENSE), at your choice, for this project's own code. Some parts come from other projects with their own terms, including AGPL-3.0, which then apply to the app as a whole: see [LICENSE-THIRD-PARTY.md](LICENSE-THIRD-PARTY.md).

<sub>Apple, Apple Music, iPhone and Dolby Atmos are trademarks of their owners, named here only to say what the app works with.</sub>
