import { describe, expect, it } from 'vitest'
import { editionOf, otherEdition, rowEdition } from '@main/library/editions'
import { namedEdition, withVersion } from '@shared/sanitize'

const row = (o: Partial<{ title: string; album: string; explicit: number; tidal_track_id: string | null }> = {}) => ({ title: 'Song', album: 'Album', explicit: 0, tidal_track_id: null, ...o })

describe('clean and explicit editions', () => {
  it('reads the edition a title names, and nothing that only mentions the word', () => {
    expect(namedEdition('Album (Clean)')).toBe(false)
    expect(namedEdition('Song', 'Album [Explicit Version]')).toBe(true)
    for (const t of ['Clean Slate', 'Song (Clean Bandit Remix)', 'Mr. Clean', undefined]) expect(namedEdition(t)).toBeUndefined()
  })

  it('a file that does not say is not called clean', () => {
    expect(rowEdition(row())).toBeUndefined()
    expect(rowEdition(row({ tidal_track_id: '1' }))).toBe(false)
    expect(rowEdition(row({ explicit: 1 }))).toBe(true)
    expect(editionOf({ title: 'Song' })).toBeUndefined()
  })

  it('compares editions only when both are known, or the incoming one is named', () => {
    expect(otherEdition({ explicit: false }, row({ explicit: 1 }))).toBe(true)
    expect(otherEdition({ explicit: true }, row({ tidal_track_id: '1' }))).toBe(true)
    expect(otherEdition({ explicit: true }, row({ explicit: 1 }))).toBe(false)
    // An explicit download still replaces an old untagged file by itself.
    expect(otherEdition({ explicit: true }, row())).toBe(false)
    expect(otherEdition({ title: 'Song' }, row({ explicit: 1 }))).toBe(false)
    expect(otherEdition({ title: 'Song', album: 'Album (Clean)' }, row())).toBe(true)
  })

  it('adds a version name once', () => {
    expect(withVersion('Album', 'Clean')).toBe('Album (Clean)')
    expect(withVersion('Album (Clean Version)', 'Clean')).toBe('Album (Clean Version)')
    expect(withVersion('Clean Slate', 'Clean')).toBe('Clean Slate (Clean)')
  })
})
