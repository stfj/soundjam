<div align="center">

<img src="crates/am-ui/assets/soundjam.png" width="128" alt="Soundjam"/>

# Soundjam

A fork of [apple-music-rust](https://github.com/cheditx/apple-music-rust).

better security, share with friends via bluesky, support for airplay, playlists grouped by year, smart playlists with claude

## Spotify preview

Choose **Spotify** during setup to use Soundjam without an Apple account. If you're already signed in to Apple Music, open **Account → Music Service → Switch**. You can cancel until you confirm the switch. Confirming signs you out of Apple Music and disconnects Last.fm, clearing pending scrobbles. Files on your Mac stay in place.

### Connect an account

1. Get the public Client ID from someone who has added you to their Spotify app, or create a Web API app in the [Spotify Developer Dashboard](https://developer.spotify.com/dashboard). [Development mode](https://developer.spotify.com/blog/2026-02-06-update-on-developer-access-and-platform-security) requires a Premium app owner and allows up to five authorized users per Client ID.
2. The app owner registers `http://127.0.0.1:43821/callback` as a [redirect URI](https://developer.spotify.com/documentation/web-api/concepts/redirect_uri) and adds any other listeners under **Users and Access**. Soundjam has a **Copy URI** button.
3. Paste the public Client ID into Soundjam and click **Continue in Browser**. Sign in on Spotify's website. Keep the client secret private. Soundjam uses [PKCE](https://developer.spotify.com/documentation/web-api/tutorials/code-pkce-flow) and stores the refresh token and Client ID in an OS-protected file. **Sign Out** removes that file and returns to the service picker.

### Listen

Browse Liked Songs, saved albums and playlists, or search for songs, albums and playlists. Select an album or playlist to see its tracks. [Spotify limits playlist details](https://developer.spotify.com/documentation/web-api/tutorials/february-2026-migration-guide) in development mode to playlists you own or collaborate on. The link icon opens an item in Spotify.

[Spotify Connect playback controls](https://developer.spotify.com/documentation/web-api/reference/start-a-users-playback) require Premium. Start Spotify on your Mac or another device, then choose it from the device menu in Soundjam. If the device is missing, start a song in Spotify and reopen the menu. Spotify handles the audio and queue. Use Spotify's output controls to choose a speaker.

This experimental mode keeps Spotify content separate from Apple Music, local playback, Social, Last.fm and Claude. Before a wider release, review [Spotify's Developer Policy](https://developer.spotify.com/policy), particularly its restrictions on products that integrate content from multiple services.
