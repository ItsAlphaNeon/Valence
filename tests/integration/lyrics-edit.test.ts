// Saving edited lyrics: the text comes back exactly, in every format, and the file stays where it is.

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

import { existsSync, mkdirSync } from 'node:fs'
import { join } from 'node:path'
import { sandbox } from '../helpers/sandbox'
import { genAudio, type GenFormat } from '../helpers/audio'
import type { AppContext, ValenceEnv } from '@main/context'
import { LibraryService } from '@main/library/service'
import { queryTracks } from '@main/library/queries'
import { ensureValenceDir } from '@main/sync/device-log'

const FORMATS: Array<[GenFormat, string]> = [
  ['mp3_320', 'mp3'],
  ['flac16', 'flac'],
  ['alac', 'm4a'],
  ['opus', 'opus'],
  ['vorbis', 'ogg'],
]

describe('saving edited lyrics', () => {
  const sb = sandbox('lyrics-edit')
  const root = join(sb.dir, 'Music')
  const env: ValenceEnv = {
    libraryRoot: root,
    dataDir: join(sb.dir, 'data'),
    archiveDir: join(sb.dir, 'Archive'),
    archivePendingDir: join(sb.dir, 'data', 'archive-pending'),
    stagingDir: join(sb.dir, 'data', 'staging'),
    artCacheDir: join(sb.dir, 'data', 'cache', 'art'),
    inboxDir: join(sb.dir, 'Inbox'),
    deviceId: '0123456789abcdef',
    appVersion: '0.0.0-test',
  }
  let library: LibraryService
  const row = (ext: string) => queryTracks(library.db, { collection: 'all' } as never).rows.find((r) => r.relPath.endsWith(`.${ext}`))!

  beforeAll(async () => {
    for (const d of [root, env.dataDir, env.stagingDir, env.artCacheDir]) mkdirSync(d, { recursive: true })
    library = new LibraryService({
      env,
      settings: { get: (_k: string, f: unknown) => f, set() {}, onChange: () => () => {} },
      secrets: { get: () => null, set() {} },
      playlists: { mirror() {} },
      broadcast() {},
      log: { info() {}, warn() {}, error: (m: string, e?: unknown) => console.error(m, e) },
    } as unknown as AppContext)
    ensureValenceDir(root, env.deviceId, { appVersion: env.appVersion })
    // Names of the user's own, not the ones Valence would give them.
    await Promise.all(
      FORMATS.map(([fmt, ext], i) => genAudio(join(root, 'Mine', `my name for it.${ext}`), fmt, { freq: 300 + i * 80, metadata: { title: `Song ${ext}`, artist: 'Singer', album: 'Record', track: i + 1 } })),
    )
    await library.indexPaths(FORMATS.map(([, ext]) => `Mine/my name for it.${ext}`))
  })
  afterAll(() => {
    library?.stop()
    library?.db.close()
    sb.cleanup?.()
  })

  it.each(FORMATS)('%s', async (_fmt, ext) => {
    const before = row(ext)
    const text = '[ar:Singer]\n[00:01.25]Première ligne\n[00:02.50]日本語 🎵\n\n[01:03.00]last'
    const save = (lyrics: string | null) => library.editTags({ ids: [before.id], patch: { lyrics } })
    expect((await save(text)).errors).toEqual([])
    expect((await library.getTags(before.id))!.tags).toMatchObject({ lyrics: text, title: `Song ${ext}` })
    expect(row(ext)).toMatchObject({ id: before.id, relPath: before.relPath, lyricsKind: 'synced' })
    expect(existsSync(join(root, before.relPath))).toBe(true)
    expect((await save('just words\nno times')).errors).toEqual([])
    expect(row(ext).lyricsKind).toBe('plain')
    expect((await save(null)).errors).toEqual([])
    expect((await library.getTags(before.id))!.tags.lyrics ?? null).toBeNull()
    expect(row(ext).lyricsKind ?? null).not.toBe('plain')
  })
})
