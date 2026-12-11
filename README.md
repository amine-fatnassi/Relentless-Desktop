# Relentless for Windows

A native YouTube Music player for Windows, the desktop sibling of the Android app
[Relentless](https://github.com/amine-fatnassi/Relentless). No browser engine in the player: the interface is drawn

<p align="center">
  <img src="docs/screenshots/home.png" width="49%" alt="Home">
  <img src="docs/screenshots/search.png" width="49%" alt="Search">
  <img src="docs/screenshots/playing.png" width="49%" alt="Playing">
  <img src="docs/screenshots/now-playing.png" width="49%" alt="Now playing with synced lyrics">
</p>
by [Slint](https://slint.dev) and sound is decoded and played by Rust.

### Resource use

Measured on Windows 10 (release build, 1180x780 window, 100% scaling) with the counter behind Task Manager's
*Memory* column (private working set), averaged over 10 s:

| State | Memory | CPU |
|---|---|---|
| Open on Home, nothing playing | 15 MB | 0 ms in 10 s |
| Playing a song | 19 MB | about 2% of one core |
| Playing, hidden in the tray | 19 MB | about 2% of one core |
| Paused (the sound device is released after 20 s) | 18 MB | 0 ms in 10 s |

The Total working set Task Manager shows in its Details tab is higher (42 to 50 MB) because it counts the
shared Windows libraries the app maps. Sign-in runs in a separate short-lived process.

## What's in it

- Home feed, search (suggestions, filters, past searches), your library, album, playlist and artist pages
- Radio that keeps going, play next, queue, shuffle, repeat, synced lyrics, related songs
- Downloads for offline play (songs, playlists, albums), music files from your PC
- Edit your own playlists: add, remove, drag to reorder, create, delete
- Stats from what you've played, light and dark theme, data saver
- Its own title bar and window controls, tray icon, media keys and the Windows media panel, one running copy
- Sign in with your Google account in a small separate window that closes when done. The app never sees your
  password; the session cookie is stored encrypted for your Windows user (DPAPI)

## Build

You need Rust (MSVC toolchain), the Visual Studio Build Tools (C++ workload) and the Windows SDK.

```powershell
cd native
cargo run --release          # run it
cargo test                   # unit tests
cargo test -- --ignored      # also the live checks against YouTube (network)
cargo install cargo-packager --locked
cargo packager --release     # installer: native/target/installer/relentless_<version>_x64-setup.exe
```

`bin/yt-dlp.exe` and `bin/qjs.exe` are bundled in the installer: yt-dlp is the backup route when YouTube refuses a
direct link, and it updates itself weekly. Signing in needs Microsoft's WebView2 runtime (part of Windows 11 and
most Windows 10 installs); the player itself doesn't use it.

`RELENTLESS_DATA` points the app at another data folder (used for testing). By default data lives in
`%LOCALAPPDATA%\com.relentless.desktop`.

## Credits and licence

GPL-3.0-or-later (see `native/LICENSE`). The YouTube Music code is ported from the Android app, which builds on
Prism. Uses [Slint](https://slint.dev) (GPL-3.0 option), rodio and symphonia,
yt-dlp and QuickJS-ng, and lyrics from [LRCLIB](https://lrclib.net).
