import { describe, expect, it } from 'vitest'
import { parseLyrics } from '../../src/renderer/lib/lrc'
import * as L from '../../src/renderer/lib/lyrics-edit'

const times = (d: L.LyricsDoc) => d.lines.map((l) => [l.t, l.text])

describe('lyrics editor text', () => {
  it('comes back the same when nothing is edited', () => {
    for (const s of ['[ar:Someone]\n[00:01.00]one\n[00:02.50]two', 'plain\n\nwords', '[00:01.00]<00:01.00>a <00:01.50>b\n[00:03.00]', ''])
      expect(L.formatDoc(L.parseDoc(s))).toBe(s)
  })

  it('writes one time format, in time order, with repeated lines and the offset worked in', () => {
    expect(L.formatDoc(L.parseDoc('[offset:+500]\r\n[0:10][1:02.5]again\r\n[00:05:250]first'))).toBe('[00:04.75]first\n[00:09.50]again\n[01:02.00]again')
    expect(L.lrcTime(6_000_000 + 5)).toBe('100:00.01')
    expect(L.lrcTime(59_999)).toBe('01:00.00')
  })

  it('times plain lyrics line by line, keeping the gaps', () => {
    let d = L.parseDoc('one\ntwo\n\nthree')
    let i = 0
    for (const t of [1000, 2000, 3000]) {
      d = L.setTime(d, d.lines[i].id, t)
      i = L.nextLine(d.lines, i)
    }
    expect(L.formatDoc(d)).toBe('[00:01.00]one\n[00:02.00]two\n\n[00:03.00]three')
    expect(L.untimed(d)).toBe(0)
    expect(parseLyrics(L.formatDoc(d))).toMatchObject({ synced: true, lines: [{ t: 1000 }, { t: 2000 }, { t: 3000 }] })
  })

  it('keeps lines that have no time under the line they follow', () => {
    const d = L.parseDoc('intro\n[00:05.00]b\nstill b\n[00:01.00]a')
    expect(times(d)).toEqual([[null, 'intro'], [1000, 'a'], [5000, 'b'], [null, 'still b']])
    expect(L.untimed(d)).toBe(2)
    expect(L.untimed(L.parseDoc('all\nplain'))).toBe(0)
  })

  it('moves word times with the line, and drops them when the words change', () => {
    const d = L.parseDoc('[00:01.00]<00:01.00>a <00:01.50>b')
    expect(L.formatDoc(L.shift(d, 250))).toBe('[00:01.25]<00:01.25>a <00:01.75>b')
    expect(L.formatDoc(L.setText(d, d.lines[0].id, 'a c'))).toBe('[00:01.00]a c')
    expect(L.formatDoc(L.shift(d, -5000))).toBe('[00:00.00]<00:00.00>a <00:00.50>b')
  })

  it('splits pasted lines, inserts and removes', () => {
    let d = L.parseDoc('[00:01.00]a\n[00:09.00]z')
    d = L.setText(d, d.lines[0].id, 'a\r\nb\nc')
    expect(times(d)).toEqual([[1000, 'a'], [null, 'b'], [null, 'c'], [9000, 'z']])
    const [e, line] = L.insertAfter(d, d.lines[3].id)
    expect(e.lines[4]).toBe(line)
    expect(times(L.removeLine(e, line.id))).toEqual(times(d))
  })

  it('finds the line being sung and the ones out of order', () => {
    const d = { head: [], lines: [L.newLine('a', 5000), L.newLine('b', 2000), L.newLine('c'), L.newLine('d', 6000)] }
    expect([1000, 2000, 5500, 9000].map((t) => L.lineAt(d.lines, t))).toEqual([-1, 1, 0, 3])
    expect([...L.outOfOrder(d.lines)]).toEqual([d.lines[1].id])
  })
})

describe('lyrics shown in the player', () => {
  it('takes a song with a single timed line', () => {
    expect(parseLyrics('[00:01.00]only')).toEqual({ synced: true, lines: [{ t: 1000, text: 'only' }] })
  })
  it('never shows a stray time as text', () => {
    expect(parseLyrics('[00:01.00]one\ntwo\nthree')).toEqual({ synced: false, lines: [{ t: null, text: 'one' }, { t: null, text: 'two' }, { t: null, text: 'three' }] })
  })
})
