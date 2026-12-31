// Services shared by feature modules (sources, audio, integrations). Implemented in main/app.ts;
// feature modules depend only on these interfaces so they can be unit-tested with fakes.

import type { InLibraryBadge, SourceKind } from '@shared/types'
import type { ProgressFn, SourceRelease } from './import/source-types'

export interface ValenceEnv {
  /** Synced library root (default ~/Music). */
  libraryRoot: string
  /** Local app data (DB, caches). Never synced. */
  dataDir: string
  /** Unsynced lossless archive chosen by the user; null until chosen (files queue in archivePendingDir). */
  archiveDir: string | null
  archivePendingDir: string
  stagingDir: string
  artCacheDir: string
  inboxDir: string
  /** Random per-device id (internal only, never shown as a name). */
  deviceId: string
  appVersion: string
}

export interface SettingsStore {
  get<T>(key: string, fallback: T): T
  set(key: string, value: unknown): void
  onChange(cb: (key: string, value: unknown) => void): () => void
}

export interface SecretStore {
  get(key: string): string | null
  set(key: string, value: string | null): void
}

/** One track as seen by a source, for in-library matching. */
export interface BadgeQueryTrack {
  tidalTrackId?: string
  bandcampTrackId?: string
  isrc?: string
  artist?: string
  albumArtist?: string
  title?: string
  album?: string
  durationMs?: number
  /** When known, a copy of the other edition (clean vs explicit) doesn't count as owned. */
  explicit?: boolean
}

export interface BadgeQueryAlbum {
  tidalAlbumId?: string
  bandcampAlbumId?: string
  upc?: string
  albumArtist?: string
  title?: string
  trackCount?: number
  explicit?: boolean
  /** When known, per-track matching gives exact partial counts. */
  tracks?: BadgeQueryTrack[]
}

export interface LibraryLookup {
  /** For each query track, whether a matching track exists in the library. */
  matchTracks(tracks: BadgeQueryTrack[]): boolean[]
  /** matchTracks for one album's tracks; see lookup.ts. Optional for test fakes. */
  matchAlbum?(tracks: BadgeQueryTrack[]): boolean[]
  albumBadge(album: BadgeQueryAlbum): InLibraryBadge
  albumBadges(albums: BadgeQueryAlbum[]): InLibraryBadge[]
  /** Library tracks credited to each artist (as album artist or track artist). Optional for test fakes. */
  artistTracks?(names: string[]): number[]
  /** Rip tracks in the library per catalog release (HQR_RELEASE tag), for rip album badges. */
  ripReleaseCounts?(): Map<string, number>
  /** YouTube video ids of rips already in the library. */
  youtubeVideoIds?(): Set<string>
}

export interface AcquireContext {
  stagingDir: string
  progress: ProgressFn
  signal: AbortSignal
}

export type Acquirer = (payload: any, ctx: AcquireContext) => Promise<SourceRelease>

export interface EnqueueRequest {
  source: SourceKind
  title: string
  /** Keys used for "already queued/in library" checks, e.g. ["tidal:album:123"]. */
  releaseKeys: string[]
  /** JSON-serializable; handed back to the registered acquirer (jobs survive restarts). */
  payload: unknown
}

export interface ImportQueue {
  /**
   * `afterDone` runs once a job of this source imported successfully (e.g. to renumber a season album).
   * `skipReason` is asked just before a job starts, however long it waited: a reason ends the job as
   * done, with that message and without downloading anything.
   */
  registerAcquirer(source: string, fn: Acquirer, opts?: { concurrency?: number; afterDone?: (payload: any, release: SourceRelease) => Promise<void>; skipReason?: (payload: any) => string | null }): void
  enqueue(req: EnqueueRequest): string
  /** Release keys currently queued or running (for "Queued/Downloading" badges). */
  activeKeys(): Map<string, 'queued' | 'running'>
  pauseSource(source: string, reason: string): void
  resumeSource(source: string): void
  /** Resumes a source paused only because its login lapsed (not, e.g., an abuse stop). */
  resumeAfterLogin(source: string): void
}

/** Pause reason the queue uses for auth failures; a fresh login clears it. */
export const LOGIN_REQUIRED = 'Login required'

export interface Logger {
  info(msg: string, extra?: unknown): void
  warn(msg: string, extra?: unknown): void
  error(msg: string, extra?: unknown): void
}

/** Mirrors a source playlist as a relative .m3u8 in ~/Music/Playlists (resolved against the library). */
export interface PlaylistMirror {
  mirror(req: { name: string; sourceKey: string; tracks: BadgeQueryTrack[] }): void
}

export interface AppContext {
  env: ValenceEnv
  settings: SettingsStore
  secrets: SecretStore
  library: LibraryLookup
  imports: ImportQueue
  playlists: PlaylistMirror
  broadcast(channel: string, ...args: unknown[]): void
  log: Logger
}
