<div align="center">

<img src="icon.svg" width="96" alt="Relentless">

# Relentless

**YouTube Music for Windows, drawn and played in pure Rust.**

Opens in about 80 ms. Sits at 19 MB of memory.

[![Release](https://img.shields.io/github/v/release/amine-fatnassi/Relentless-Desktop?color=3ddc84&labelColor=14191c&style=flat-square)](https://github.com/amine-fatnassi/Relentless-Desktop/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/amine-fatnassi/Relentless-Desktop/total?color=3ddc84&labelColor=14191c&style=flat-square)](https://github.com/amine-fatnassi/Relentless-Desktop/releases)
[![Platform](https://img.shields.io/badge/Windows-10%20%7C%2011-3ddc84?labelColor=14191c&style=flat-square)](#install)
[![License](https://img.shields.io/badge/license-GPL--3.0-3ddc84?labelColor=14191c&style=flat-square)](native/LICENSE)

[**Download for Windows**](https://github.com/amine-fatnassi/Relentless-Desktop/releases/latest) · [Features](#features) · [Performance](#performance) · [Shortcuts](#keyboard) · [Build](#build)

<br>

<img src="docs/screenshots/playing.png" alt="Relentless playing VILLAIN by K/DA in the full player, with the queue on the right">

</div>

<br>

## Features

**Listen**
- Home feed, search with suggestions and filters, album, playlist and artist pages
- Radio that keeps going, play next, queue, shuffle and repeat
- Songs as a list, a compact list or a grid; playlists, albums and artists as a grid or a list
- Pick several songs or playlists at once and act on them together
- Time-synced lyrics that follow the song, click a line to jump to it
- Related songs for whatever is playing
- Starts fast: the next song is fetched while the current one plays, and a song is warmed up when your mouse rests on it

**Keep**
- Download songs, albums and playlists for offline play
- Play music files from your PC next to your YouTube Music library
- Create and edit your own playlists, drag songs to reorder and see where they will land
- Listening stats built from what you actually played

**Feels like Windows**
- Dark and light theme, following the system by default
- A slim title bar of its own with navigation beside the search box, opens in the middle of the screen, tray icon, one running copy
- Media keys and the Windows media panel
- Keeps playing from the tray when the window is closed
- Sign in with your Google account in a small separate window. The app never sees your password, and the session is stored encrypted for your Windows user (DPAPI)

<br>

## Screenshots

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/search.png" alt="Search results for VILLAIN"></td>
    <td width="50%"><img src="docs/screenshots/lyrics.png" alt="Synced lyrics"></td>
  </tr>
  <tr>
    <td align="center"><sub>Search</sub></td>
    <td align="center"><sub>Synced lyrics</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/screenshots/home.png" alt="Home, dark theme"></td>
    <td width="50%"><img src="docs/screenshots/light.png" alt="Home, light theme"></td>
  </tr>
  <tr>
    <td align="center"><sub>Home, dark</sub></td>
    <td align="center"><sub>Home, light</sub></td>
  </tr>
  <tr>
    <td colspan="2"><img src="docs/screenshots/select.png" alt="Songs in a grid with two of them selected"></td>
  </tr>
  <tr>
    <td colspan="2" align="center"><sub>Grid view and selection</sub></td>
  </tr>
</table>

<br>

## Performance

Relentless is a single native executable. The interface is drawn by [Slint](https://slint.dev) with its software
renderer and audio is decoded by [Rust](https://www.rust-lang.org) (symphonia and rodio), so it needs no GPU and
almost no memory.

| | |
|---|---|
| **Time to window** | **about 80 ms** (75 to 150 ms over 5 launches) |
| **Memory, idle on Home** | **19 MB** |
| **Memory, playing** | **24 MB** |
| **CPU, idle** | 0% of one core |
| **CPU, playing** | about 4% of one core |
| **Installer** | 32 MB, per user, no admin rights |

<sub>Measured on Windows 10, release build, 1440 x 860 window, 100% scaling. Time to window is from launching the
process until its window is visible. Memory is the private working set (the *Memory* column in Task Manager).
Task Manager's Details tab shows a higher total because it also counts the Windows libraries the app shares with
every other program.</sub>

<br>

## Install

1. Download `relentless_<version>_x64-setup.exe` from the [latest release](https://github.com/amine-fatnassi/Relentless-Desktop/releases/latest).
2. Run it. It installs for your user and needs no administrator rights.

Windows 10 or 11, 64-bit. Signing in uses the WebView2 runtime that ships with Windows 11 and most Windows 10
installs. The installer isn't code-signed yet, so SmartScreen may ask you to choose *More info*, then *Run anyway*.

Your data lives in `%LOCALAPPDATA%\com.relentless.desktop`. Set `RELENTLESS_DATA` to use another folder.

<br>

## Keyboard

| Key | Action |
|---|---|
| `Space` | Play / pause |
| `←` `→` | Seek 5 seconds |
| `Ctrl` + `←` `→` | Previous / next song |
| `Ctrl` + `K` | Search everything |
| `Ctrl` + `F` | Search the page you are on (Library, Downloads) |
| `Ctrl` + click, `Shift` + click | Select several songs |
| `Ctrl` + `A` | Select everything on the page |
| `Esc` | Close menu, end selection, close player or go back |
| Right click | Song and card menu |

<br>

## Build

You need Rust (MSVC toolchain), the Visual Studio Build Tools with the C++ workload, and the Windows SDK.

```powershell
cd native
cargo run --release          # run it
cargo test                   # unit tests
cargo test -- --ignored      # also the live checks against YouTube (network)

cargo install cargo-packager --locked
cargo packager --release     # native/target/installer/relentless_<version>_x64-setup.exe
```


`native/bin` holds `yt-dlp.exe` and `qjs.exe`. They are bundled into the installer as the backup route when YouTube
refuses a direct link, and yt-dlp updates itself weekly.

<br>

## Credits

Relentless for Windows is the desktop sibling of the Android app [Relentless](https://github.com/amine-fatnassi/Relentless).
The YouTube Music code is ported from it and builds on Prism. Made with [Slint](https://slint.dev),
[rodio](https://github.com/RustAudio/rodio), [symphonia](https://github.com/pdeljanov/Symphonia),
[yt-dlp](https://github.com/yt-dlp/yt-dlp) and [QuickJS-ng](https://github.com/quickjs-ng/quickjs). Lyrics from
[LRCLIB](https://lrclib.net).

Released under the [GPL-3.0-or-later](native/LICENSE) licence.
