<div align="center">
  <img src="docs/readme/icon.png" alt="twitch-rs app icon" width="96">
  <h1>twitch-rs</h1>
  <p><strong>Twitch, as a native Windows app, written in Rust.</strong></p>
  <p>No Electron, no WebView, no browser engine: one small <code>twitch-rs.exe</code> with the features of uBlock Origin, BetterTTV and FrankerFaceZ built in.</p>

  <p>
    <a href="https://github.com/Daniel-Geron/twitch-rs/releases/latest"><img src="https://img.shields.io/github/v/release/Daniel-Geron/twitch-rs?style=flat-square&color=8b4dff" alt="Latest release"></a>
    <a href="https://github.com/Daniel-Geron/twitch-rs/releases"><img src="https://img.shields.io/github/downloads/Daniel-Geron/twitch-rs/total?style=flat-square&color=8b4dff" alt="Downloads"></a>
    <img src="https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-333?style=flat-square" alt="Windows 10 and 11">
    <img src="https://img.shields.io/badge/made%20with-Rust-333?style=flat-square&logo=rust" alt="Made with Rust">
  </p>

  <p>
    <a href="https://github.com/Daniel-Geron/twitch-rs/releases/latest">Download</a> ·
    <a href="#features">Features</a> ·
    <a href="#keyboard">Keyboard</a>
  </p>
</div>

<p align="center">
  <img src="docs/readme/showcase.jpg" alt="twitch-rs playing a Hollow Knight: Silksong stream in the dark theme, a chess stream in the light theme, and Bob Ross in the pop-out player" width="100%">
</p>
<p align="center">
  <img src="docs/readme/feature-cards.jpg" alt="Ad blocking, chat with emotes, the BetterTTV settings, the pop-out player, rewinding a live stream, and live channels" width="100%">
</p>
<p align="center">
  <img src="docs/readme/memory.jpg" alt="Memory use on the Browse page: twitch-rs 20 MB, Microsoft Edge with one tab 472 MB. Watching a stream, twitch-rs and its video player use 206 MB together, Edge 538 MB." width="100%">
</p>
<p align="center">
  <img src="docs/readme/themes.jpg" alt="The home page in the light and dark themes" width="100%">
</p>

<sub>Streams shown belong to their creators: Aurateur, GothamChess, Bob Ross, summit1g and the channels on the home page.</sub>

> **Unofficial client.** Not affiliated with Twitch, BetterTTV, FrankerFaceZ or uBlock Origin.

## Install

1. Install the free programs it uses (once). [mpv](https://mpv.io) plays the video; yt-dlp is only needed to sign in, and the ffmpeg that comes with it saves downloads as MP4.

   ```powershell
   winget install shinchiro.mpv yt-dlp.yt-dlp
   ```

2. Download `twitch-rs.exe` from the [latest release](https://github.com/Daniel-Geron/twitch-rs/releases/latest) and run it.

## Features

### Extensions, built in

| Extension | What you get |
|---|---|
| **uBlock Origin** | Ad breaks are cut out of the stream, and the same moments come from another copy of it. The shield on the player counts them. No banners or trackers. Hide reruns, channels and categories. |
| **BetterTTV** | Global, channel and shared emotes with modifiers, Tab and `:` completion, deleted messages kept, split chat, highlighted and blocked words, hidden bots, anonymous chat. |
| **FrankerFaceZ** | Emotes with effects, badges, readable name colors, audio compressor, stream uptime and delay, first messages marked, chat text and emote sizes. |

7TV emotes are there too: **Settings → Emotes**.

### Player

- Rewind while live, with chat following along, and **Go live** to return
- Pop-out player that stays on top, with its own seek bar and volume, and a mini player while you browse
- Full screen with see-through controls, and chat beside the video
- Videos and clips, with chat replay and resume where you left off
- Download videos and clips (the quality you pick, audio only, or just a part) and play them in the app, offline too
- Low latency, usually 2–5 s behind the broadcast
- Ambient light around the video
- Chapters in recordings, marked on the seek bar

### Browsing

- Channel pages with schedule, broadcasts, highlights, uploads (newest or most viewed), clips and panels
- Categories sorted by most or fewest viewers, in the language you pick, with their popular videos and clips
- Follow categories as well as channels; they show on Home
- Click a stream's tag to see who else is live with it

## Your account

Watching and reading chat need no account, and the heart on a channel follows it in this app.

**Settings → Account → Sign in with Firefox** adds the channels you follow on Twitch, your emotes, and chatting. It copies your Twitch sign-in from Firefox to `%APPDATA%\twitch-rs\account.json`, which is only ever sent to Twitch. Signing out deletes it.

## Keyboard

| Keys | Action |
|---|---|
| Space / K | play / pause |
| ← / → | back / forward 10 s |
| J / L | back / forward 30 s |
| 0 to 9 | jump to that tenth of a video |
| < / > | slower / faster |
| ↑ / ↓ | volume |
| M | mute |
| F | full screen |
| T | theater mode |
| C | show / hide chat |
| I | mini player |
| P | pop-out player |
| / or Ctrl+L | search (↑ / ↓ pick a suggestion) |
| Home | top of the page, or the start of a video |
| Alt+←, Backspace, mouse back button | back |
| F5 | refresh |
| Ctrl+, | settings |
| ? or F1 | all shortcuts |

## Limits

- Lists show about the first 100 entries: Twitch gives no more to other apps.
- Following on Twitch itself, channel points and drops only work on twitch.tv.

## Build

Needs Rust and the MSVC C++ build tools.

```powershell
.\build.ps1                                          # builds target\release\twitch-rs.exe
.\target\release\twitch-rs.exe twitch.tv/summit1g    # open a channel
```

The interface is [egui](https://github.com/emilk/egui), drawn on the CPU into a plain Win32 window, as in [youtube-rs](https://github.com/Daniel-Geron/youtube-rs).
