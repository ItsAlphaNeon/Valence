// Clean and explicit editions of an album can both be in the library: the second one asks what to do
// with the songs already there, and kept copies become an album of their own.

import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest'

vi.mock('electron', () => ({
  shell: { trashItem: async () => {} },
  dialog: {},
  ipcMain: { handle() {}, removeHandler() {}, on() {} },
  BrowserWindow: { getAllWindows: () => [], getFocusedWindow: () => null },
  MessageChannelMain: class {},
  app: {},
  safeStorage: {},
}))

import { copyFileSync, existsSync, mkdirSync, renameSync } from 'node:fs'
import { join } from 'node:path'
import { sandbox } from '../helpers/sandbox'
import { answerDuplicates } from '../helpers/duplicates'
import { genAudio } from '../helpers/audio'
import type { AppContext, SettingsStore, ValenceEnv } from '@main/context'
import { LibraryService } from '@main/library/service'
import { ensureValenceDir } from '@main/sync/device-log'
import { Archive } from '@main/import/archive'
import { Reports } from '@main/import/report'
import { runPipeline } from '@main/import/pipeline'
import { ImportQueueImpl } from '@main/import/queue'
import { enqueueLoose, looseAcquirer, planLooseImport } from '@main/import/loose'
import { createLibraryLookup } from '@main/library/lookup'
import { probeFile } from '@main/tags/read'
import { queryTracks } from '@main/library/queries'

describe('clean and explicit editions (integration)', () => {
  const sb = sandbox('editions')
  const root = join(sb.dir, 'Music')
  const src = join(sb.dir, 'src')
  const trashDir = join(sb.dir, 'trash')
  const env: ValenceEnv = {
    libraryRoot: root,
    dataDir: join(sb.dir, 'data'),
    archiveDir: join(sb.dir, 'drive', 'Archive'),
    archivePendingDir: join(sb.dir, 'data', 'archive-pending'),
    stagingDir: join(sb.dir, 'data', 'staging'),
    artCacheDir: join(sb.dir, 'data', 'cache', 'art'),
    inboxDir: join(sb.dir, 'Inbox'),
    deviceId: '0123456789abcdef',
    appVersion: '0.0.0-test',
  }
  const values = new Map<string, unknown>([
    ['metadata.musicbrainz', false],
    ['lyrics.fetch', false],
  ])
  const settings: SettingsStore = { get: (k, f) => (values.has(k) ? (values.get(k) as never) : f), set: (k, v) => void values.set(k, v), onChange: () => () => {} }
  const log = { info() {}, warn() {}, error: (m: string, e?: unknown) => console.error(m, e) }
  let library: LibraryService
  let reports: Reports
  let queue: ImportQueueImpl
  let trashed = 0
  const trash = async (abs: string) => {
    mkdirSync(trashDir, { recursive: true })
    renameSync(abs, join(trashDir, `${trashed++}-${abs.split(/[\\/]/).pop()}`))
  }
  const meta = (artist: string, album: string, title: string) => ({ title, artist, album_artist: artist, album, date: '2024', track: '1/1' })

  /** The song only one edition has to change, and one both share. */
  const SONGS = ['Swearing Song', 'Shared Song']
  let downloads = 0
  /** A TIDAL album as the acquirer hands it over. The ISRCs match across editions, as they can on TIDAL. */
  const album = (id: string, explicit: boolean, title = 'Two Editions') => ({ id, explicit, title })
  type Album = ReturnType<typeof album>

  async function tidal(a: Album) {
    const id = queue.enqueue({ source: 'tidal', title: `TIDAL · ${a.title}`, releaseKeys: [`tidal:album:${a.id}`], payload: a })
    await queue.idle(50)
    return queue.get(id)!
  }
  const report = (id: string) => reports.get(queue.get(id)!.reportId!)!
  const rows = () => queryTracks(library.db, { collection: 'all' } as never).rows
  const row = (rel: string) => rows().find((r) => r.relPath === rel)!
  async function undo(reportId: string) {
    const r = await reports.undo(reportId, { libraryRoot: root, archiveRoot: env.archiveDir, pendingRoot: env.archivePendingDir, trash })
    expect(r.errors).toEqual([])
    await library.indexPaths(r.changed)
  }
  const paths = () => rows().map((r) => r.relPath).filter((p) => p.startsWith('Rapper/')).sort()

  beforeAll(async () => {
    for (const d of [root, env.dataDir, env.stagingDir, env.archivePendingDir, env.artCacheDir]) mkdirSync(d, { recursive: true })
    const ctx: AppContext = {
      env,
      settings,
      secrets: { get: () => null, set() {} },
      library: { matchTracks: (t) => t.map(() => false), albumBadge: () => ({ status: 'missing', have: 0, total: 0 }), albumBadges: (a) => a.map(() => ({ status: 'missing', have: 0, total: 0 })) },
      imports: null as never,
      playlists: { mirror() {} },
      broadcast() {},
      log,
    }
    library = new LibraryService(ctx)
    ensureValenceDir(root, env.deviceId, { appVersion: env.appVersion })
    const archive = new Archive(env, log)
    reports = new Reports(library.db, join(env.dataDir, 'undo-vault'))
    queue = new ImportQueueImpl({
      db: library.db,
      env,
      log,
      claims: library.claims,
      broadcast() {},
      process: (release, opts) =>
        runPipeline(release, { env, settings, log, library, archive, reports, transport: () => Promise.reject(new Error('offline')), trash, metadata: null }, opts),
    })
    queue.registerAcquirer('import', looseAcquirer, { concurrency: 1 })
    queue.registerAcquirer('tidal', async (p: Album, { stagingDir }) => {
      downloads++
      mkdirSync(stagingDir, { recursive: true })
      const tracks = SONGS.map((title, i) => {
        const file = join(stagingDir, `t${i}-${p.id}${i}.flac`)
        copyFileSync(join(src, `${i}.flac`), file)
        const tags = { title, artist: 'Rapper', tracknumber: i + 1, isrc: `USABC240000${i}`, tidal_track_id: `${p.id}${i}`, explicit: p.explicit && i === 0, source_quality: 'lossless:16:44100' }
        return { file, tags }
      })
      return { source: 'tidal' as const, releaseKeys: [], albumTags: { album: p.title, albumartist: 'Rapper', date: '2024' }, tracks, title: `TIDAL · ${p.title}` }
    })
    for (const i of [0, 1]) await genAudio(join(src, `${i}.flac`), 'flac16', { seconds: 3, freq: 330 + i * 110 })
  })

  afterAll(() => {
    queue?.stop()
    library?.stop()
    sb.cleanup()
  })

  const EXPLICIT = ['Rapper/Two Editions (2024)/Shared Song.mp3', 'Rapper/Two Editions (2024)/Swearing Song.mp3']
  const CLEAN = EXPLICIT.map((p) => p.replace('Two Editions', 'Two Editions (Clean)'))

  it('asks before importing the clean edition of an explicit album, without downloading it twice', async () => {
    expect((await tidal(album('1', true))).status).toBe('done')
    expect(paths()).toEqual(EXPLICIT)

    const job = await tidal(album('2', false))
    expect(job).toMatchObject({ status: 'review', message: 'Already in your library' })
    const d = job.review!.duplicates!
    expect(d).toMatchObject({ files: 2, version: 'Clean' })
    expect(d.tracks).toMatchObject([
      { title: 'Swearing Song', explicit: false, suggested: 'keepBoth', existing: { explicit: true, relPath: EXPLICIT[1] } },
      { title: 'Shared Song', suggested: 'keepBoth' },
    ])
    expect(paths()).toEqual(EXPLICIT)

    downloads = 0
    await answerDuplicates(queue, undefined, d.version)
    expect(downloads).toBe(0)
    expect(report(job.id).summary).toMatchObject({ added: 2, upgraded: 0, skipped: 0, errors: 0 })
    expect(paths()).toEqual([...EXPLICIT, ...CLEAN])
    expect(new Set(rows().map((r) => r.valenceId)).size).toBe(4)
    expect(existsSync(join(env.stagingDir, `job-${job.id}`))).toBe(false)
  })

  it('downloading or retrying either edition again just skips it', async () => {
    for (const a of [album('1', true), album('2', false)]) {
      const job = await tidal(a)
      expect(job.status).toBe('done')
      expect(report(job.id).summary).toMatchObject({ added: 0, upgraded: 0, skipped: 2 })
    }
    const kept = queue.list().find((j) => j.review?.duplicates)!
    expect(queue.retry(kept.id)).toBe(true)
    await queue.idle(50)
    expect(report(kept.id).summary).toMatchObject({ added: 0, skipped: 2 })
    expect(paths()).toHaveLength(4)
  })

  it('badges tell the editions apart', () => {
    const lookup = createLibraryLookup(library.db)
    const q = (id: string, explicit: boolean) => ({
      tidalAlbumId: id, albumArtist: 'Rapper', title: 'Two Editions', trackCount: 2, explicit,
      tracks: SONGS.map((title, i) => ({ tidalTrackId: `${id}${i}`, isrc: `USABC240000${i}`, artist: 'Rapper', title, durationMs: 3000, explicit: explicit && i === 0 })),
    })
    expect(lookup.albumBadge(q('1', true)).status).toBe('in-library')
    expect(lookup.albumBadge(q('2', false)).status).toBe('in-library')
    // With only the explicit edition left, none of the clean one counts as owned, shared songs included.
    library.db.prepare("DELETE FROM tracks WHERE album LIKE '%(Clean)'").run()
    expect(lookup.matchAlbum!(q('2', false).tracks)).toEqual([false, false])
    expect(lookup.albumBadge(q('2', false)).status).toBe('missing')
    expect(lookup.albumBadge({ ...q('9', false), tracks: undefined }).status).toBe('missing')
    expect(lookup.albumBadge({ ...q('9', true), tracks: undefined }).status).toBe('in-library')
    // Sources that don't say which edition they have match either one.
    expect(lookup.matchTracks([{ title: 'Swearing Song', artist: 'Rapper' }])).toEqual([true])
  })

  it('Replace swaps the library copy and keeps its Valence ID; undo brings it back', async () => {
    const before = row(EXPLICIT[1])
    const job = await tidal(album('3', false))
    expect(job.status).toBe('review')
    await answerDuplicates(queue, 'replace')
    const r = report(job.id)
    expect(r.summary).toMatchObject({ added: 0, upgraded: 2, errors: 0 })
    expect(paths()).toEqual(EXPLICIT)
    expect(row(EXPLICIT[1]).valenceId).toBe(before.valenceId)
    expect((await probeFile(join(root, EXPLICIT[1]))).tags.explicit).toBeFalsy()
    await undo(r.id)
    expect((await probeFile(join(root, EXPLICIT[1]))).tags.explicit).toBe(true)
  })

  it('loose files ask about every match and suggest skipping an equal copy', async () => {
    const file = await genAudio(join(src, 'loose', 'Plain.mp3'), 'mp3_320', { seconds: 3, freq: 500, metadata: { title: 'Plain', artist: 'Someone', album_artist: 'Someone', album: 'Plain Album', date: '2024', track: '1/1' } })
    const run = async () => {
      const [id] = enqueueLoose(queue, await planLooseImport([file]))
      await queue.idle(50)
      return queue.get(id)!
    }
    expect((await run()).status).toBe('done')
    const again = await run()
    expect(again.review?.duplicates).toMatchObject({ files: 1, tracks: [{ suggested: 'skip' }] })
    expect(again.review?.duplicates?.version).toBeUndefined()
    await answerDuplicates(queue, 'keepBoth')
    expect(report(again.id).summary).toMatchObject({ added: 1 })
    expect(rows().filter((r) => r.title === 'Plain')).toHaveLength(2)
    // Retrying doesn't add a third.
    expect(queue.retry(again.id)).toBe(true)
    await queue.idle(50)
    expect(rows().filter((r) => r.title === 'Plain')).toHaveLength(2)
  })
})
