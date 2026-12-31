// An instrumental is its own song: near-identical title, length and sometimes ids, but never a copy
// of the vocal version. Data from "What's in My Big Sack?", two TIDAL singles. MusicBrainz has the
// vocal one under another spelling, so it used to take the instrumental's ids.

import { afterAll, describe, expect, it } from 'vitest'
import { openDb } from '@main/db/db'
import { Indexer } from '@main/library/indexer'
import { createLibraryLookup, looseTitleKey } from '@main/library/lookup'
import { decide, findExisting } from '@main/import/dedupe'
import { identifyRelease, type IdentifyDeps, type IdentifyInput } from '@main/metadata/identify'
import type { MbArtistCredit, MbClient, MbRecording, MbRelease } from '@main/metadata/musicbrainz'
import type { ProbeResult } from '@main/tags/read'
import type { TrackTags } from '@shared/types'

const MS = 162_770
const MB: TrackTags = {
  musicbrainz_recordingid: '05def23a-6730-4cdf-b319-18e50aa58c59',
  musicbrainz_trackid: '370f4aee-ddf8-43ed-8cba-d84392b51f42',
  musicbrainz_releasegroupid: '4c8ab03d-d57a-4700-ad3f-f35b070931ba',
}
const base: TrackTags = { artist: 'Element Animation', albumartist: 'Element Animation', date: '2022-12-14', tracknumber: 1 }
const VOCAL: TrackTags = { ...base, title: "What's in My Big Sack?", album: "What's in My Big Sack?", isrc: 'USL4R2230789', barcode: '198015229964', tidal_track_id: '267571965' }
const INST: TrackTags = { ...base, title: "What's in My Big Sack? (Instrumental)", album: "What's in My Big Sack? (Instrumental)", isrc: 'USL4R2226793', barcode: '198015230786', tidal_track_id: '267151527' }

const CD = { lossless: true, codec: 'flac', bitrate: 0, sampleRate: 44100, bitDepth: 16 }
const probe = (tags: TrackTags): ProbeResult => ({
  tags,
  format: { container: 'MPEG', codec: 'mp3', lossless: false, bitrate: 320000, sampleRate: 44100, bitDepth: 0, channels: 2, durationMs: MS },
  picture: null,
  tagTypes: [],
})

function libraryOf(...tracks: TrackTags[]) {
  const db = openDb(':memory:')
  const ix = new Indexer(db)
  tracks.forEach((t, i) => ix.upsert(`Element Animation/${i}/${i}.mp3`, { size: 1, mtimeMs: 1 }, probe({ source_quality: 'lossless:16:44100', ...t })))
  ix.flushAlbums()
  return db
}

describe('importing an instrumental next to the original', () => {
  const dbs: Array<ReturnType<typeof openDb>> = []
  const lib = (...t: TrackTags[]) => { const db = libraryOf(...t); dbs.push(db); return db }
  afterAll(() => dbs.forEach((d) => d.close()))

  it('adds it even when both carry the same MusicBrainz ids', () => {
    expect(decide(lib({ ...VOCAL, ...MB }), { ...INST, ...MB }, MS, CD).kind).toBe('add')
    expect(decide(lib({ ...INST, ...MB }), { ...VOCAL, ...MB }, MS, CD).kind).toBe('add')
  })

  it('adds it when the label reused the ISRC', () => {
    const album = "What's in My Big Sack?"
    expect(findExisting(lib({ ...VOCAL }), { ...INST, album, isrc: VOCAL.isrc }, MS)).toBeNull()
  })

  it('still skips a second copy of either one', () => {
    const db = lib({ ...VOCAL, ...MB }, { ...INST, ...MB })
    expect(decide(db, { ...INST, ...MB, tidal_track_id: undefined }, MS, CD)).toMatchObject({ kind: 'skip', existing: { title: INST.title } })
    expect(decide(db, { ...VOCAL, ...MB, tidal_track_id: undefined }, MS, CD)).toMatchObject({ kind: 'skip', existing: { title: VOCAL.title } })
    expect(decide(db, INST, MS, CD).kind).toBe('skip')
  })
})

describe('in-library badges', () => {
  it('owning the original does not count as owning the instrumental', () => {
    const db = libraryOf(VOCAL)
    const lookup = createLibraryLookup(db)
    const q = (title: string, isrc?: string) => lookup.resolve({ title, album: title, artist: 'Element Animation', isrc, durationMs: MS })
    expect(q("What's in My Big Sack?")).not.toBeNull()
    expect(q("What's in My Big Sack? (Album Version)")).not.toBeNull()
    for (const v of ['(Instrumental)', '(Instrumental Version)', '[Instrumental Mix]', '- Instrumental Version', '(Off Vocal Version)']) {
      expect(q(`What's in My Big Sack? ${v}`), v).toBeNull()
      expect(q(`What's in My Big Sack? ${v}`, VOCAL.isrc), v).toBeNull()
    }
    expect(lookup.albumBadge({ title: "What's in My Big Sack? (Instrumental Version)", albumArtist: 'Element Animation', trackCount: 1 }).status).toBe('missing')
    db.close()
  })

  it('other editions still share a loose title', () => {
    expect(looseTitleKey('Song (Remastered 2011)')).toBe('song')
    expect(looseTitleKey('Song - Radio Edit')).toBe('song')
    expect(looseTitleKey('Song (Instrumental Version)')).toBe('song instrumental version')
  })
})

describe('MusicBrainz matching', () => {
  const ac: MbArtistCredit[] = [{ name: 'Element Animation', artist: { id: 'ea', name: 'Element Animation', 'sort-name': 'Element Animation' } }]
  const single = (id: string, title: string, recording: { id: string; disambiguation?: string }): MbRelease => ({
    id, title, status: 'Official', date: '2022-12-14', country: 'XW', 'artist-credit': ac,
    'release-group': { id: `rg-${id}`, 'primary-type': 'Single', 'secondary-types': [] },
    media: [{ position: 1, format: 'Digital Media', 'track-count': 1, tracks: [{ id: `t-${id}`, position: 1, number: '1', title, length: MS, 'artist-credit': ac, recording: { ...recording, title, length: MS, isrcs: [] } }] }],
  })
  const run = (tags: TrackTags, releases: MbRelease[]) => {
    const recs: MbRecording[] = releases.map((r) => {
      const rec = r.media![0].tracks![0].recording!
      return { id: rec.id, title: rec.title!, disambiguation: rec.disambiguation, length: MS, score: 100, 'artist-credit': ac, releases: [r] }
    })
    const mb = {
      release: async (id: string) => releases.find((r) => r.id === id) ?? null,
      recording: async (id: string) => recs.find((r) => r.id === id) ?? null,
      recordingsByIsrc: async () => [],
      releasesByBarcode: async () => [],
      searchReleases: async () => releases,
      searchRecordings: async () => recs,
    } as unknown as MbClient
    const deps: IdentifyDeps = { mb, acoustid: null, fingerprint: async () => null }
    const input: IdentifyInput = { source: 'tidal', albumTags: { album: tags.album, albumartist: tags.albumartist }, tracks: [{ index: 0, tags, durationMs: MS }] }
    return identifyRelease(deps, input)
  }
  const vocal = single('vocal', "What's in My Big Sack?", { id: 'rec-vocal' })

  it('the original does not take the ids of its instrumental', async () => {
    const own = single('inst', "What's in My Big Sack? (Instrumental)", { id: 'rec-inst' })
    expect((await run(VOCAL, [own])).trackTags).toEqual([null])
    expect((await run(INST, [own])).trackTags[0]?.musicbrainz_recordingid).toBe('rec-inst')
  })

  it('the original matches; its instrumental does not take the same ids', async () => {
    expect((await run(VOCAL, [vocal])).trackTags[0]?.musicbrainz_recordingid).toBe('rec-vocal')
    const inst = await run(INST, [vocal])
    expect(inst.status).toBe('unmatched')
    expect(inst.trackTags).toEqual([null])
    // Nor does a file that got the wrong ids from an earlier version keep them.
    expect((await run({ ...INST, musicbrainz_recordingid: 'rec-vocal' }, [vocal])).trackTags).toEqual([null])
  })

  it('the instrumental matches its own recording, by title or by MusicBrainz comment', async () => {
    const own = single('inst', "What's in My Big Sack? (instrumental)", { id: 'rec-inst' })
    const commented = single('inst2', "What's in My Big Sack?", { id: 'rec-inst2', disambiguation: 'instrumental' })
    expect((await run(INST, [vocal, own])).trackTags[0]?.musicbrainz_recordingid).toBe('rec-inst')
    expect((await run(INST, [vocal, commented])).trackTags[0]?.musicbrainz_recordingid).toBe('rec-inst2')
    expect((await run(VOCAL, [own, vocal])).trackTags[0]?.musicbrainz_recordingid).toBe('rec-vocal')
  })
})
