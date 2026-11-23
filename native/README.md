# Valence native (Rust)

A from-scratch Rust rewrite of the Electron desktop app: same features, same UI, no Chromium.
The Electron app in `../src` stays the reference implementation until this one reaches parity;
the Android app (`../android`) is untouched.

## Stack

| Concern | Choice |
|---|---|
| UI | [GPUI](https://crates.io/crates/gpui) (Zed's GPU toolkit), plus `gpui-component` where it helps |
| Index database | `rusqlite` (bundled SQLite, FTS5) — opens the **existing** Electron database unchanged |
| Tags | `lofty` |
| Decode / output | `symphonia` + `cpal` (WASAPI on Windows) |
| Transcode, ReplayGain scan | the same `ffmpeg` / `fpcalc` binaries as today, run as child processes |
| File watching | `notify` |
| HTTP | `reqwest` (blocking or tokio, crate's choice) |
| OS media controls | `souvlaki` (SMTC / MPRIS / MPNowPlayingInfo) |
| Discord presence | `discord-rich-presence` |
| Tray | `tray-icon` |

## Crates

| Crate | Contents |
|---|---|
| `crates/valence-core` | `model` (shared types), paths/env, binaries lookup, settings (HLC merge), index DB + migrations, tags read/write, library (scanner, watcher, indexer, organizer, queries, insights, playlists, favorites, art cache, themes), sync (device logs, plays, claims, ledger, m3u8, .stignore), media (ffmpeg wrapper, ReplayGain, artwork) |
| `crates/valence-audio` | playback engine (gapless, seek, resampling, EQ, ReplayGain, crossfade, limiter), queue (shuffle/repeat/Up Next/autoplay/resume), OS media controls, Discord presence, global media keys |
| `crates/valence-metadata` | MusicBrainz, AcoustID, Cover Art Archive, LRCLIB lyrics, filename heuristics, genre, merge, scoring, identify, Get Info lookup |
| `crates/valence-app` | the `valence` binary: windows, shell, every view, theming, mini player, tray, command palette, one-time import of the Electron build's player state |

`model.rs` in valence-core holds the types every crate shares (port of `src/shared/types.ts`).

### How the crates talk

- **core → app.** `Core::open(EnvOptions)` gives `Arc<Library>`, `Arc<Settings>` and the `Env`.
  `Library` is `Send + Sync`; its synchronous methods mirror `src/shared/ipc/library.ts`, and the
  UI calls them from background tasks. Changes arrive on `Library::subscribe()`, settings changes
  on `Settings::subscribe()`. Art is served as cached files: `art_path(hash, size)`.
- **audio → app.** `Player` is a cloneable handle with non-blocking commands, a `PlayerState`
  snapshot, `position_ms()` for animation and `subscribe()` for events. The app implements
  `LibraryBridge` (resume and autoplay) and calls `Library::record_play` on `Played`/`Skipped`.
- **metadata → app.** `MetadataService` (blocking network I/O, shared rate limits, on-disk cache in
  `<data>/cache/http` like the Electron build).
- The app reaches all of this through `backend::LibraryApi` / `PlayerApi`; `backend/fake.rs`
  serves generated data for UI work (`VALENCE_FAKE=1`).

## Building

```powershell
cd native
cargo run -p valence-app --release
cargo test --workspace
cargo clippy --workspace --all-targets
```

The app needs `ffmpeg` (Opus, AAC and WMA playback, transcodes) and optionally `fpcalc`
(AcoustID). In a source checkout they're found in `../node_modules/ffmpeg-static` and
`../resources/bin/<platform>`; `VALENCE_FFMPEG` overrides.

## Safety while developing

A debug build refuses the real library: without both `VALENCE_LIBRARY_ROOT` and
`VALENCE_DATA_DIR` it runs on generated data. A release build opens the real library and shows an
error dialog (never made-up data) if that fails. The environment overrides:

| Variable | Effect |
|---|---|
| `VALENCE_LIBRARY_ROOT` | Library folder instead of `~/Music` |
| `VALENCE_DATA_DIR` | App data (database, caches, tokens) instead of `%LOCALAPPDATA%\Valence` |
| `VALENCE_ARCHIVE_DIR` | Lossless archive |
| `VALENCE_INBOX` | Inbox folder |
| `VALENCE_MUTE=1` | Engine renders silence |
| `VALENCE_FAKE=1` | Generated library and simulated player (`VALENCE_FAKE_TRACKS=N` for size) |
| `VALENCE_SKIP_ONBOARDING=1` | Skip the first-run screens |
| `VALENCE_MICA=1` / `VALENCE_NO_MICA=1` | Mica backdrop on / off (default off: the UI is opaque) |

Debug flags for checking the UI without a person looking: `--route <name>`, `--size WxH`,
`--screenshot <png>` (+ `--screenshot-delay <ms>`), `--play` / `--play-album <id>`, `--drawer`,
`--scroll`, `--mini`, `--get-info <ids>` (+ `--get-info-tab musicbrainz`), `--bench-scroll`. See
the top of `crates/valence-app/src/main.rs`.

Tests build throwaway libraries in temp dirs (fixtures live in `../tests/fixtures`; `ffmpeg` is at
`../node_modules/ffmpeg-static/ffmpeg.exe`, `fpcalc` under `../resources/bin/`).

## Phases

1. **Done (unreleased):** core data layer, playback, metadata, and the UI for library, rips
   browsing, now playing, queue, lyrics, Get Info (incl. MusicBrainz lookup), settings, mini
   player, tray.
2. **Next:** import pipeline (queue, dedupe/upgrade, archive, Inbox, reports/undo), TIDAL,
   Bandcamp, Get Rips (Drive mirrors), YouTube seasons, and their views.
3. **Then:** packaging (MSI/NSIS, .app, AppImage), CI, and retiring the Electron build.
