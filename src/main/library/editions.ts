// Clean and explicit editions: which one a track is, and whether two copies of a song are different ones.

import { namedEdition } from '@shared/sanitize'

export interface EditionInfo {
  title?: string | null
  album?: string | null
  explicit?: boolean | null
}

/** A library row. `explicit = 0` only means "clean" when a store said so; other files just don't say. */
export interface EditionRow {
  title: string
  album: string
  explicit: number
  tidal_track_id: string | null
}

/** true = explicit, false = clean, undefined = nobody knows. */
export function editionOf(t: EditionInfo): boolean | undefined {
  return namedEdition(t.title, t.album) ?? t.explicit ?? undefined
}

export function rowEdition(r: EditionRow): boolean | undefined {
  return namedEdition(r.title, r.album) ?? (r.explicit ? true : r.tidal_track_id ? false : undefined)
}

/** True when the library copy is the other edition. Copies that don't say count as other only next to a named one. */
export function otherEdition(t: EditionInfo, r: EditionRow): boolean {
  const mine = editionOf(t)
  if (mine === undefined) return false
  const theirs = rowEdition(r)
  return theirs === undefined ? namedEdition(t.title, t.album) !== undefined : theirs !== mine
}
