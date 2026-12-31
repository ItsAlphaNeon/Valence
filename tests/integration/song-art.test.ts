// An album whose songs have different pictures: the import asks whether they keep their own art or all
// get the album cover, instead of quietly giving every song the same one.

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

import sharp from 'sharp'
import { copyFileSync, existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { sandbox } from '../helpers/sandbox'
import { genAudio } from '../helpers/audio'
import type { AppContext, SettingsStore, ValenceEnv } from '@main/context'
import { LibraryService } from '@main/library/service'
import { ensureValenceDir } from '@main/sync/device-log'
import { Archive } from '@main/import/archive'
import { Reports } from '@main/import/report'
import { runPipeline } from '@main/import/pipeline'
import type { ReviewChoice } from '@shared/ipc/import'
import { ImportQueueImpl } from '@main/import/queue'
import { enqueueLoose, looseAcquirer, planLooseImport } from '@main/import/loose'
import { probeFile } from '@main/tags/read'
import { writeTags } from '@main/tags/write'
import { queryAlbums, queryTracks } from '@main/library/queries'

describe('songs with their own art (integration)', () => {
  const sb = sandbox('song-art')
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

  /** Test art: a coloured square with a shape on it. */
  const picture = (bg: string, shape: string, size = 500, quality = 90) =>
    sharp(Buffer.from(`<svg xmlns="http://www.w3.org/2000/svg" width="${size}" height="${size}" viewBox="0 0 100 100"><rect width="100" height="100" fill="${bg}"/>${shape}</svg>`)).jpeg({ quality }).toBuffer()
  const SHAPE = '<circle cx="50" cy="50" r="28" fill="#ffd166"/>'
  const art = {} as Record<'cover' | 'coverSmall' | 'coverEdited' | 'custom', Buffer>

  async function song(dir: string, album: string, n: number, title: string, pic: Buffer | null, fmt: 'mp3_320' | 'flac16' = 'mp3_320') {
    const file = await genAudio(join(src, dir, `${n}.${fmt === 'flac16' ? 'flac' : 'mp3'}`), fmt, { seconds: 2, freq: 300 + n * 70, metadata: { title, artist: 'Painter', album_artist: 'Painter', album, date: '2024', track: `${n}` } })
    if (pic) await writeTags(file, (await probeFile(file)).tags, { artwork: { data: pic, mime: 'image/jpeg' } })
    return file
  }
  async function loose(dir: string) {
    const [id] = enqueueLoose(queue, await planLooseImport([join(src, dir)]))
    await queue.idle(50)
    return queue.get(id)!
  }
  async function answer(id: string, choice: ReviewChoice) {
    queue.resolveReview(id, choice)
    await queue.idle(50)
    expect(queue.get(id)!.status).toBe('done')
  }
  const rows = (album: string) => queryTracks(library.db, { collection: 'all' } as never).rows.filter((r) => r.album === album).sort((a, b) => (a.trackNo ?? 0) - (b.trackNo ?? 0))
  const pics = (album: string) => Promise.all(rows(album).map(async (r) => (await probeFile(join(root, r.relPath), { covers: true })).picture?.data))
  const albumRow = (title: string) => queryAlbums(library.db, { collection: 'all' }).find((a) => a.title === title)!
  let downloads = 0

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
    queue.registerAcquirer('hqrip', async (p: { album: string; dir: string }, { stagingDir }) => {
      downloads++
      mkdirSync(stagingDir, { recursive: true })
      const tracks = [1, 2].map((n) => {
        const file = join(stagingDir, `00${n}.flac`)
        copyFileSync(join(src, p.dir, `${n}.flac`), file)
        return { file, tags: { gdrive_file_id: `${p.dir}${n}` } }
      })
      const cover = join(stagingDir, 'cover.jpg')
      writeFileSync(cover, art.cover)
      return { source: 'hqrip' as const, releaseKeys: [`hqr:${p.dir}`], albumTags: { hq_rip: 'SiIvaGunner' as const, hqr_release: `hqr:${p.dir}` }, tracks, artwork: { file: cover }, title: p.album, skipLookups: true }
    })
    art.cover = await picture('#264653', SHAPE)
    art.coverSmall = await picture('#264653', SHAPE, 220, 70)
    // The same cover with a different middle, like a rip's joke version of the art.
    art.coverEdited = await picture('#264653', SHAPE + '<rect x="40" y="40" width="20" height="20" fill="#e63946"/>')
    art.custom = await picture('#8d0801', '<rect x="20" y="30" width="60" height="40" fill="#f4d58d"/>')
  })

  afterAll(() => {
    queue?.stop()
    library?.stop()
    sb.cleanup()
  })

  it('dropped songs with different art ask, and keep it byte for byte', async () => {
    await song('mixed', 'Mixed', 1, 'Odd One', art.custom)
    await song('mixed', 'Mixed', 2, 'Second', art.cover)
    await song('mixed', 'Mixed', 3, 'Third', art.cover)
    await song('mixed', 'Mixed', 4, 'Bare', null)
    const job = await loose('mixed')
    expect(job).toMatchObject({ status: 'review', message: 'Songs have different art' })
    expect(job.review?.duplicates).toBeUndefined()
    expect(job.review?.art?.cover).toMatch(/^data:image\/jpeg;base64,/)
    expect(job.review?.art?.pictures).toMatchObject([{ songs: [{ title: 'Odd One' }] }])
    expect(rows('Mixed')).toHaveLength(0)

    await answer(job.id, { art: 'keep' })
    const got = await pics('Mixed')
    expect(got[0]?.equals(art.custom)).toBe(true)
    for (const p of got.slice(1)) expect(p?.equals(art.cover)).toBe(true)
    // The album shows the cover its songs share, though the first song has another picture.
    expect(albumRow('Mixed').artHash).toBe(rows('Mixed')[1].artHash)
    expect(rows('Mixed')[0].artHash).not.toBe(rows('Mixed')[1].artHash)
  })

  it('"Use the Album Cover" gives every song the same one', async () => {
    await song('one', 'One Cover', 1, 'Uno', art.cover)
    await song('one', 'One Cover', 2, 'Dos', art.cover)
    await song('one', 'One Cover', 3, 'Tres', art.coverEdited)
    const job = await loose('one')
    expect(job.review?.art?.pictures).toMatchObject([{ songs: [{ title: 'Tres' }] }])
    await answer(job.id, { art: 'cover' })
    expect(new Set(rows('One Cover').map((r) => r.artHash)).size).toBe(1)
  })

  it('does not ask when the art only differs in size or compression', async () => {
    await song('same', 'Same Art', 1, 'Big', art.cover)
    await song('same', 'Same Art', 2, 'Small', art.coverSmall)
    await song('same', 'Same Art', 3, 'None', null)
    expect((await loose('same')).status).toBe('done')
    expect(new Set(rows('Same Art').map((r) => r.artHash)).size).toBe(1)
  })

  it('asks when a cover file would replace the art of every song, and keeps no unused cover', async () => {
    await song('folder', 'Folder Cover', 1, 'Solo', art.custom)
    writeFileSync(join(src, 'folder', 'cover.jpg'), art.cover)
    const job = await loose('folder')
    expect(job.review?.art?.pictures).toHaveLength(1)
    await answer(job.id, { art: 'keep' })
    expect((await pics('Folder Cover'))[0]?.equals(art.custom)).toBe(true)
    expect(library.art.archivedCover(albumRow('Folder Cover').id)).toBeNull()
  })

  it('a downloaded rip album keeps a song\'s own art in the library, the master and the viewer', async () => {
    await song('rips', 'Holiday Rips', 1, 'Plain Rip', art.cover, 'flac16')
    await song('rips', 'Holiday Rips', 2, 'Special Rip', art.custom, 'flac16')
    const id = queue.enqueue({ source: 'hqrip', title: 'Holiday Rips', releaseKeys: ['hqr:rips'], payload: { album: 'Holiday Rips', dir: 'rips' } })
    await queue.idle(50)
    expect(queue.get(id)!.review?.art?.pictures).toMatchObject([{ songs: [{ title: 'Special Rip' }] }])
    await answer(id, { art: 'keep' })
    expect(downloads).toBe(1)
    const [plain, special] = rows('Holiday Rips')
    expect((await pics('Holiday Rips')).map((p) => p?.equals(art.custom))).toEqual([false, true])
    const master = [env.archiveDir!, env.archivePendingDir].map((d) => join(d, special.relPath.replace(/\.mp3$/, '.flac'))).find((f) => existsSync(f))!
    expect((await probeFile(master, { covers: true })).picture?.data.equals(art.custom)).toBe(true)

    const album = albumRow('Holiday Rips').id
    expect(readFileSync(library.art.archivedCover(album)!.path).equals(art.cover)).toBe(true)
    expect((await library.art.originalFor(album, plain.artHash))?.source).toBe('archive')
    expect(await library.art.originalFor(album, special.artHash)).toEqual({ url: `valence-art://img/${special.artHash}?s=0`, source: 'embedded' })
  })

  it('asks about art together with songs already in the library, and remembers the answer', async () => {
    const job = await loose('mixed')
    const { duplicates, art: asked } = job.review!
    expect(duplicates!.tracks).toHaveLength(4)
    expect(asked!.pictures).toMatchObject([{ songs: [{ title: 'Odd One' }] }])
    const odd = asked!.pictures[0].songs[0].key
    const picks = Object.fromEntries(duplicates!.tracks.map((t) => [t.key, t.key === odd ? ('replace' as const) : ('skip' as const)]))
    // Without an answer about the art it asks again, only about that.
    queue.resolveReview(job.id, { duplicates: { picks } })
    await queue.idle(50)
    expect(queue.get(job.id)!.review).toMatchObject({ art: { pictures: [{}] }, choice: { duplicates: { picks } } })
    expect(queue.get(job.id)!.review!.duplicates).toBeUndefined()
    await answer(job.id, { art: 'keep' })
    expect(queue.get(job.id)!.message).toBe('1 upgraded, 3 skipped')
    expect((await pics('Mixed'))[0]?.equals(art.custom)).toBe(true)
  })
})
