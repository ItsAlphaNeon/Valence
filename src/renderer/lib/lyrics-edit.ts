// What the lyrics editor works on: LRC text as lines that may or may not have a time yet, and back.
// The Android app has the same model (core/LyricsDoc.kt); keep the two in step.

export interface EditLine {
  /** Stable while the editor is open. */
  id: number
  /** Start time in ms; null until it's timed. Moving every line can take it below 0, which is written as 0. */
  t: number | null
  text: string
  /** The text with its word times (<mm:ss.xx>), kept while the words themselves aren't edited. */
  words?: string
  /** The line's time when `words` was written: how far the word times have to move. */
  wordsAt?: number
}

export interface LyricsDoc {
  /** Tags such as [ar:…], written back as they were. */
  head: string[]
  lines: EditLine[]
}

const STAMP = /^\s*\[(\d{1,3}):(\d{1,2})(?:[.:](\d{1,3}))?\]/
const META = /^\[(ar|ti|al|au|by|length|re|ve|offset|#):([^\]]*)\]\s*$/i
const WORD = /<(\d{1,3}):(\d{1,2})(?:[.:](\d{1,3}))?>/g

let ids = 0
export const newLine = (text = '', t: number | null = null): EditLine => ({ id: ++ids, t, text })

const toMs = (m: string, s: string, f = '') => Number(m) * 60_000 + Number(s) * 1000 + (f ? Number(f.padEnd(3, '0').slice(0, 3)) : 0)

/** 83450 -> "01:23.45", as LRC files write it. */
export function lrcTime(ms: number): string {
  const cs = Math.max(0, Math.round(ms / 10))
  const p = (n: number) => String(n).padStart(2, '0')
  return `${p(Math.floor(cs / 6000))}:${p(Math.floor(cs / 100) % 60)}.${p(cs % 100)}`
}

const shiftWords = (words: string, by: number) => words.replace(WORD, (_, m: string, s: string, f?: string) => `<${lrcTime(toMs(m, s, f) + by)}>`)

export function parseDoc(text: string | null | undefined): LyricsDoc {
  const doc: LyricsDoc = { head: [], lines: [] }
  let offset = 0
  for (const raw of (text ?? '').replace(/\r\n?/g, '\n').split('\n')) {
    const meta = META.exec(raw.trim())
    if (meta) {
      // An offset moves every time; it's worked into the times instead, so what you see is what plays.
      if (meta[1].toLowerCase() === 'offset') offset = Number(meta[2]) || 0
      else doc.head.push(raw.trim())
      continue
    }
    const stamps: number[] = []
    let rest = raw
    for (let m = STAMP.exec(rest); m; m = STAMP.exec(rest)) {
      stamps.push(toMs(m[1], m[2], m[3]))
      rest = rest.slice(m[0].length)
    }
    const words = rest.trim()
    const plain = words.replace(WORD, '').trim()
    // A line sung several times ([00:10][00:50]Chorus) becomes one line per time.
    for (const t of stamps.length ? stamps : [null]) doc.lines.push({ ...newLine(plain, t), ...(t != null && words !== plain ? { words, wordsAt: t } : {}) })
  }
  if (offset) doc.lines = doc.lines.map((l) => (l.t == null ? l : { ...l, t: Math.max(0, l.t - offset) }))
  while (doc.lines.length && doc.lines[doc.lines.length - 1].t == null && !doc.lines[doc.lines.length - 1].text) doc.lines.pop()
  while (doc.lines.length && doc.lines[0].t == null && !doc.lines[0].text) doc.lines.shift()
  return { ...doc, lines: byTime(doc.lines) }
}

/** Lines in time order; one without a time stays under the line it follows. */
function byTime(lines: EditLine[]): EditLine[] {
  const groups: EditLine[][] = [[]]
  for (const l of lines) {
    if (l.t == null) groups[groups.length - 1].push(l)
    else groups.push([l])
  }
  const [first, ...timed] = groups
  return [...first, ...timed.sort((a, b) => a[0].t! - b[0].t!).flat()]
}

export function formatDoc(doc: LyricsDoc): string {
  const lines = byTime(doc.lines).map((l) => {
    if (l.t == null) return l.text
    const t = Math.max(0, l.t)
    return `[${lrcTime(t)}]${l.words ? shiftWords(l.words, t - (l.wordsAt ?? t)) : l.text}`
  })
  return [...doc.head, ...lines].join('\n').replace(/\s+$/, '')
}

export const isTimed = (doc: LyricsDoc) => doc.lines.some((l) => l.t != null)

/** Lines with words but no time, in lyrics that are otherwise timed: players leave these out. */
export const untimed = (doc: LyricsDoc) => (isTimed(doc) ? doc.lines.filter((l) => l.t == null && l.text).length : 0)

/** Lines that come before a line above them. */
export function outOfOrder(lines: EditLine[]): Set<number> {
  const bad = new Set<number>()
  let last = -Infinity
  for (const l of lines) {
    if (l.t == null) continue
    if (l.t < last) bad.add(l.id)
    else last = l.t
  }
  return bad
}

const patch = (doc: LyricsDoc, id: number, f: (l: EditLine) => EditLine): LyricsDoc => ({ ...doc, lines: doc.lines.map((l) => (l.id === id ? f(l) : l)) })

export function setTime(doc: LyricsDoc, id: number, t: number | null): LyricsDoc {
  return patch(doc, id, (l) => {
    if (t != null) return { ...l, t: Math.max(0, Math.round(t)) }
    const { words, wordsAt, ...rest } = l
    return { ...rest, t: null }
  })
}

/** Changes a line's words. Pasted line breaks make new lines under it. */
export function setText(doc: LyricsDoc, id: number, text: string): LyricsDoc {
  const [first, ...more] = text.replace(/\r\n?/g, '\n').split('\n').map((s) => s.trim())
  return {
    ...doc,
    lines: doc.lines.flatMap((l) => {
      if (l.id !== id) return [l]
      return [l.text === first ? l : { id: l.id, t: l.t, text: first }, ...more.map((s) => newLine(s))]
    }),
  }
}

/**
 * Moves the times of one line (or every line) earlier or later. Moving them all keeps the times that
 * would fall before the start, so moving back again puts every line where it was.
 */
export function shift(doc: LyricsDoc, by: number, id?: number): LyricsDoc {
  if (id == null) return isTimed(doc) ? { ...doc, lines: doc.lines.map((l) => (l.t == null ? l : { ...l, t: l.t + by })) } : doc
  const t = doc.lines.find((l) => l.id === id)?.t
  return t == null ? doc : setTime(doc, id, t + by)
}

export function insertAfter(doc: LyricsDoc, id: number | null): [LyricsDoc, EditLine] {
  const line = newLine()
  const i = id == null ? doc.lines.length - 1 : doc.lines.findIndex((l) => l.id === id)
  return [{ ...doc, lines: [...doc.lines.slice(0, i + 1), line, ...doc.lines.slice(i + 1)] }, line]
}

export const removeLine = (doc: LyricsDoc, id: number): LyricsDoc => ({ ...doc, lines: doc.lines.filter((l) => l.id !== id) })

/** A blank line without a time: space between verses. It can be given a time, but doesn't need one. */
export const isGap = (l: EditLine) => l.t == null && !l.text

/** The next line to time after `i`, skipping the gaps; stays on the last one. */
export function nextLine(lines: EditLine[], i: number, dir: 1 | -1 = 1): number {
  for (let k = i + dir; k >= 0 && k < lines.length; k += dir) if (!isGap(lines[k])) return k
  return i
}

/** The line being sung at `ms`, whatever order the lines are in; -1 before the first. */
export function lineAt(lines: EditLine[], ms: number): number {
  let best = -1
  lines.forEach((l, i) => {
    if (l.t != null && l.t <= ms && (best < 0 || l.t >= lines[best].t!)) best = i
  })
  return best
}
