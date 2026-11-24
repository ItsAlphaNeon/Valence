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
| `crates/valence-import` | the import queue (persistent jobs, per-source concurrency, pauses, retries, claims), pipeline (probe, identify, merge, dedupe/upgrade, lyrics, artwork, ReplayGain, transcode, archive masters, place, index, ledger), archive, reports + Undo, loose files and zips, the Inbox, and the `source` contract sources implement |
| `crates/valence-sources` | the download sources: TIDAL (device login, favorites, search, albums/artists/playlists, link resolving, lossless downloads), Bandcamp (login window, collection incl. hidden purchases, FLAC downloads), Get Rips (highquality.rip and SGFR Google Drive mirrors), and the SiIvaGunner YouTube playlist (yt-dlp sync into season albums, duplicates, season table) |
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
- **import → app.** `ImportService` (owned by the backend) mirrors the `import:*` IPC: jobs,
  cancel/retry/remove, Needs Review, reports, Undo, archive and Inbox. Its events
  (`subscribe()`, `subscribe_notices()`) feed `imports.rs`, which the Import view observes.
- **sources → import.** A source implements `valence_import::source::Acquirer` (download a release
  into staging, return a `SourceRelease`) and registers it on the `ImportQueue`.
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
| `VALENCE_INBOX` | Inbox folder (debug builds default to `<VALENCE_DATA_DIR>/Inbox`, never the real one) |
| `VALENCE_MUTE=1` | Engine renders silence |
| `VALENCE_FAKE=1` | Generated library and simulated player (`VALENCE_FAKE_TRACKS=N` for size) |
| `VALENCE_SKIP_ONBOARDING=1` | Skip the first-run screens |
| `VALENCE_MICA=1` / `VALENCE_NO_MICA=1` | Mica backdrop on / off (default off: the UI is opaque) |

Debug flags for checking the UI without a person looking: `--route <name>`, `--size WxH`,
`--screenshot <png>` (+ `--screenshot-delay <ms>`; renders the window itself, so it works while
other windows cover it and never brings it to the front), `--play` / `--play-album <id>`, `--drawer`,
`--scroll`, `--mini`, `--get-info <ids>` (+ `--get-info-tab musicbrainz`), `--bench-scroll`. See
the top of `crates/valence-app/src/main.rs`.

Tests build throwaway libraries in temp dirs (fixtures live in `../tests/fixtures`; `ffmpeg` is at
`../node_modules/ffmpeg-static/ffmpeg.exe`, `fpcalc` under `../resources/bin/`).

## Phases

1. **Done (unreleased):** core data layer, playback, metadata, and the UI for library, rips
   browsing, now playing, queue, lyrics, Get Info (incl. MusicBrainz lookup), settings, mini
   player, tray.
2. **Done (unreleased):** import pipeline (queue, dedupe/upgrade, archive, Inbox, zips,
   reports/undo) and the Import view with drag-and-drop; TIDAL, Bandcamp, Get Rips (Drive
   mirrors) and YouTube seasons with their views, plus the Accounts and SiIvaGunner settings.
   Not yet checked against live accounts: the TIDAL and Bandcamp sign-in windows and real
   downloads.
3. **Then:** packaging (MSI/NSIS, .app, AppImage), CI, and retiring the Electron build.
