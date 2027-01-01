// The lyrics editor: change the words, and time each line to the song. Built for the keyboard: play,
// then press Enter as each line starts. It has its own small player (audio/preview.ts), so the queue
// stays where it was. Saved as LRC text in the song's tags, like every other lyrics in the library.

import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { LIB, type EditTagsResult, type LibraryPlayItem } from '@shared/ipc/library'
import type { TrackRow, TrackTags } from '@shared/types'
import { Preview, type PlayItem } from '../../audio'
import { errorMessage, invoke } from '../../lib/ipc'
import { cx, duration, plural } from '../../lib/format'
import * as L from '../../lib/lyrics-edit'
import { cmd, getPlayer, usePlayer } from '../../state/player'
import { toast, useUi } from '../../state/ui'
import { Button, IconButton, Modal, Segmented, Slider, Spinner } from '../../components/ui'

const NUDGE = 100
const SEEK = 3000

export function LyricsEditor() {
  const id = useUi((s) => s.lyricsEditor)
  return id == null ? null : <Editor key={id} id={id} />
}

interface Snap {
  doc: L.LyricsDoc
  sel: number | null
}

function Editor({ id }: { id: number }) {
  const [track, setTrack] = useState<TrackRow | null>(null)
  const [snap, setSnap] = useState<Snap | null>(null)
  const [mode, setMode] = useState<'synced' | 'text'>('synced')
  /** What the Plain text box holds while it's open. */
  const [text, setText] = useState('')
  const [original, setOriginal] = useState('')
  const [editing, setEditingId] = useState<number | null>(null)
  /** What the line being edited says so far: part of the lyrics already, so closing or saving never drops it. */
  const [draft, setDraft] = useState<string | null>(null)
  const setEditing = (line: number | null) => {
    setDraft(null)
    setEditingId(line)
  }
  const [asking, setAsking] = useState(false)
  const [saving, setSaving] = useState(false)
  const [preview, setPreview] = useState<Preview | null>(null)
  const [audioError, setAudioError] = useState<string | null>(null)
  const [, redraw] = useState(0)
  const undo = useRef<Array<Snap & { why: string }>>([])
  const redo = useRef<Array<Snap & { why: string }>>([])
  const pausedMain = useRef(false)
  const close = useCallback(() => useUi.getState().editLyrics(null), [])

  // The song, its lyrics and the editor's player.
  useEffect(() => {
    let live = true
    let p: Preview | null = null
    void (async () => {
      const [row, tags, items] = await Promise.all([
        invoke<TrackRow | null>(LIB.track, id),
        invoke<{ tags: TrackTags } | null>(LIB.getTags, id),
        invoke<LibraryPlayItem[]>(LIB.playItems, [id]),
      ])
      if (!live) return
      if (!row || !tags || !items[0]) throw new Error('That song isn’t in the library any more')
      const doc = L.parseDoc(tags.tags.lyrics)
      const now = usePlayer.getState()
      // Opened from the song that's playing, it starts where you're listening.
      const start = now.currentTrackId === id && L.isTimed(doc) ? now.positionMs : 0
      const at = L.lineAt(doc.lines, start)
      setTrack(row)
      setOriginal(L.formatDoc(doc))
      setText(L.formatDoc(doc))
      setMode(doc.lines.length ? 'synced' : 'text')
      setSnap({ doc, sel: (doc.lines[at] ?? doc.lines.find((l) => l.t == null && l.text) ?? doc.lines[0])?.id ?? null })
      try {
        p = await Preview.create(items[0] as unknown as PlayItem, start, now.state)
        if (!live) return p.dispose()
        p.onChange = () => {
          setAudioError(p?.error ?? null)
          redraw((n) => n + 1)
        }
        setPreview(p)
      } catch (e) {
        if (live) setAudioError(errorMessage(e))
      }
    })().catch((e) => {
      toast(errorMessage(e), 'error')
      if (live) close()
    })
    return () => {
      live = false
      p?.dispose()
      if (pausedMain.current) cmd({ type: 'play' })
    }
  }, [id, close])

  // Only one of the two players makes sound: whichever was started last.
  const mainPlaying = usePlayer((s) => !!s.state?.playing)
  useEffect(() => {
    if (!mainPlaying) return
    pausedMain.current = false
    preview?.pause()
  }, [mainPlaying, preview])
  const play = useCallback(() => {
    // Nothing to hear yet (or at all): leave the queue playing.
    if (!preview || preview.error) return
    if (getPlayer()?.getState().playing) {
      cmd({ type: 'pause' })
      pausedMain.current = true
    }
    preview.play()
  }, [preview])
  const toggle = () => (preview?.playing ? preview.pause() : play())
  const playFrom = (ms: number) => {
    preview?.seek(ms)
    play()
  }

  const doc = snap?.doc
  const lines = useMemo(() => doc?.lines ?? [], [doc])
  const sel = snap?.sel ?? null
  const index = lines.findIndex((l) => l.id === sel)
  const line = lines[index] as L.EditLine | undefined
  const late = useMemo(() => L.outOfOrder(lines), [lines])

  const typed = useMemo(() => (doc && editing != null && draft != null ? L.setText(doc, editing, draft) : doc), [doc, editing, draft])
  const result = !typed ? original : mode === 'text' ? L.formatDoc(L.parseDoc(text)) : L.formatDoc(typed)
  const dirty = result !== original
  const missing = typed ? L.untimed(mode === 'text' ? L.parseDoc(text) : typed) : 0

  /** `why` groups edits: the same kind twice in a row on a line is one step to undo. */
  const change = (next: L.LyricsDoc, nextSel: number | null = sel, why = '') => {
    if (!snap) return
    if (next !== snap.doc) {
      if (!why || undo.current.at(-1)?.why !== why) undo.current.push({ ...snap, why })
      if (undo.current.length > 500) undo.current.shift()
      redo.current = []
    }
    setSnap({ doc: next, sel: nextSel })
  }
  const step = (from: typeof undo, to: typeof undo) => {
    const s = from.current.pop()
    if (!s || !snap) return
    to.current.push({ ...snap, why: '' })
    setEditing(null)
    setSnap({ doc: s.doc, sel: s.sel })
  }
  const select = (i: number) => lines[i] && setSnap((s) => s && { ...s, sel: lines[i].id })

  const stamp = (i = index) => {
    const l = lines[i]
    if (!doc || !l || !preview) return
    change(L.setTime(doc, l.id, preview.position()), lines[L.nextLine(lines, i)].id)
  }
  const nudge = (by: number, all: boolean) => {
    if (!doc) return
    change(L.shift(doc, by, all ? undefined : (sel ?? undefined)), sel, all ? 'shift' : `nudge${sel}`)
    // Hear the line at its new time.
    if (!all && line?.t != null && preview?.playing) preview.seek(line.t + by)
  }
  const clear = (l = line) => doc && l?.t != null && change(L.setTime(doc, l.id, null), l.id)
  const remove = (i = index) => {
    if (!doc || !lines[i]) return
    const next = L.nextLine(lines, i)
    change(L.removeLine(doc, lines[i].id), lines[next !== i ? next : L.nextLine(lines, i, -1)]?.id ?? null)
  }
  const insert = (i = index) => {
    if (!doc) return
    const [d, l] = L.insertAfter(doc, lines[i]?.id ?? null)
    change(d, l.id)
    setEditing(l.id)
  }
  const commit = (l: L.EditLine, value: string) => {
    setEditing(null)
    if (doc && value !== l.text) change(L.setText(doc, l.id, value))
  }

  const setTab = (m: 'synced' | 'text') => {
    if (!doc || m === mode) return
    setEditing(null)
    if (m === 'text') setText(L.formatDoc(doc))
    else if (L.formatDoc(L.parseDoc(text)) !== L.formatDoc(doc)) {
      const d = L.parseDoc(text)
      change(d, (d.lines.find((l) => l.t == null && l.text) ?? d.lines[0])?.id ?? null)
    }
    setMode(m)
  }

  const requestClose = () => (saving ? undefined : dirty ? setAsking(true) : close())
  const save = async () => {
    if (saving) return
    if (!dirty) return close()
    setSaving(true)
    preview?.pause()
    try {
      const res = await invoke<EditTagsResult>(LIB.editTags, { ids: [id], patch: { lyrics: result || null } })
      if (res.errors.length) throw new Error(res.errors[0].error)
      // The file changed under the player: have it read the song again from where it is.
      const main = usePlayer.getState()
      if (main.currentTrackId === id) cmd({ type: 'seek', positionMs: main.positionMs })
      toast(result ? 'Lyrics saved' : 'Lyrics removed', 'ok')
      close()
    } catch (e) {
      toast(`The lyrics couldn’t be saved: ${errorMessage(e)}`, 'error')
      setSaving(false)
      setAsking(false)
    }
  }

  // Captured before the app's own shortcuts, so Space plays the editor's player and not the queue.
  const onKey = useRef<(e: KeyboardEvent) => void>(() => {})
  onKey.current = (e) => {
    const t = e.target as HTMLElement
    const typing = t instanceof HTMLInputElement || t instanceof HTMLTextAreaElement
    const mod = e.ctrlKey || e.metaKey
    const k = e.key.toLowerCase()
    const done = () => {
      e.preventDefault()
      e.stopPropagation()
    }
    if (mod && k === 's') return done(), void save()
    if (mod && (k === '=' || k === '+' || k === '-' || k === '0')) return // zoom still works
    if (e.key === 'Escape') {
      done()
      if (editing != null) return setEditing(null)
      return asking ? setAsking(false) : requestClose()
    }
    // The rest of the app's shortcuts would act behind the editor.
    if (typing || mode === 'text') {
      if (!typing && e.key === ' ' && !(t instanceof HTMLButtonElement)) return done(), void toggle()
      if (mod && !['z', 'y', 'a', 'c', 'v', 'x'].includes(k)) e.stopPropagation()
      return
    }
    if (mod && (k === 'y' || (k === 'z' && e.shiftKey))) return done(), step(redo, undo)
    if (mod && k === 'z') return done(), step(undo, redo)
    if (e.key === 'Tab') return
    if (asking) return e.stopPropagation()
    // Space and Enter mean the same whatever was clicked last.
    if (e.key === ' ') return done(), void (e.repeat || toggle())
    if (e.key === 'Enter') return done(), void (e.repeat || (e.shiftKey ? insert() : stamp()))
    if (e.key === 'ArrowDown') return done(), void select(index + 1)
    if (e.key === 'ArrowUp') return done(), void select(index - 1)
    if (e.key === 'ArrowLeft' || e.key === 'ArrowRight') {
      const dir = e.key === 'ArrowLeft' ? -1 : 1
      done()
      if (e.altKey) return nudge(dir * NUDGE, e.shiftKey)
      return preview?.seek(preview.position() + dir * SEEK)
    }
    if (e.key === 'Backspace') return done(), void clear()
    if (e.key === 'Delete') return done(), remove()
    if (e.key === 'F2' || (!mod && !e.altKey && k === 'e')) return done(), setEditing(sel)
    if (!mod && !e.altKey && k === 'p') return done(), void (line?.t != null && playFrom(line.t))
    e.stopPropagation()
  }
  useEffect(() => {
    const key = (e: KeyboardEvent) => onKey.current(e)
    window.addEventListener('keydown', key, true)
    return () => window.removeEventListener('keydown', key, true)
  }, [])

  const active = useActiveLine(preview, lines)
  const list = useRef<HTMLDivElement>(null)
  const touched = useRef(0)
  const reveal = (i: number, block: ScrollLogicalPosition) => list.current?.querySelector(`[data-i="${i}"]`)?.scrollIntoView({ block, behavior: 'smooth' })
  // Keep the line you're on in view, and follow the song when you haven't touched anything for a bit.
  useEffect(() => {
    touched.current = Date.now()
    if (index >= 0) reveal(index, 'center')
  }, [index, mode, !doc]) // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => {
    if (active >= 0 && preview?.playing && Date.now() - touched.current > 5000) reveal(active, 'center')
  }, [active, preview])

  return (
    <Modal
      className="lyred"
      width={860}
      onClose={requestClose}
      title={track ? `Lyrics · ${track.title}` : 'Lyrics'}
      footer={
        asking ? (
          <>
            <span className="left lyred-ask">Save your changes to the lyrics?</span>
            <Button kind="ghost" onClick={() => setAsking(false)}>
              Keep Editing
            </Button>
            <Button kind="danger" onClick={close}>
              Discard
            </Button>
            <Button kind="primary" disabled={saving} onClick={() => void save()}>
              {saving ? 'Saving…' : 'Save'}
            </Button>
          </>
        ) : (
          <>
            {missing > 0 && (
              <span className="left lyred-note">
                {missing === 1 ? '1 line has no time yet. It’s' : `${plural(missing, 'line')} have no time yet. They’re`} saved, but won’t show while the song plays.
              </span>
            )}
            <Button kind="ghost" onClick={requestClose}>
              Cancel
            </Button>
            <Button kind="primary" disabled={!dirty || saving} onClick={() => void save()}>
              {saving ? 'Saving…' : 'Save'}
            </Button>
          </>
        )
      }
    >
      {!doc ? (
        <div className="center-spin">
          <Spinner />
        </div>
      ) : (
        <>
          <div className="lyred-bar">
            <Segmented
              label="Editor"
              value={mode}
              onChange={setTab}
              options={[
                { value: 'synced', label: 'Synced', title: 'Time each line to the song' },
                { value: 'text', label: 'Plain text', title: 'Type or paste the whole text' },
              ]}
            />
            {mode === 'synced' && L.isTimed(doc) && (
              <span className="lyred-all">
                All lines
                <Button small title="Move every line 0.1 s earlier (Alt+Shift+←)" onClick={() => nudge(-NUDGE, true)}>
                  −0.1 s
                </Button>
                <Button small title="Move every line 0.1 s later (Alt+Shift+→)" onClick={() => nudge(NUDGE, true)}>
                  +0.1 s
                </Button>
              </span>
            )}
            {mode === 'synced' && (
              <span className="lyred-undo">
                <IconButton icon="undo" title="Undo (Ctrl+Z)" disabled={!undo.current.length} onClick={() => step(undo, redo)} />
              </span>
            )}
          </div>
          {mode === 'text' ? (
            <textarea
              className="lyred-text"
              autoFocus
              value={text}
              spellCheck={false}
              placeholder={'Type or paste the lyrics, one line each.\n\nThen switch to Synced to time them to the song.'}
              onChange={(e) => setText(e.target.value)}
            />
          ) : (
            <div className="lyred-list" ref={list} onWheel={() => (touched.current = Date.now())}>
              {!lines.length && (
                <div className="lyred-empty">
                  <p>There are no lines yet.</p>
                  <div className="row">
                    <Button onClick={() => setTab('text')}>Type or Paste Lyrics</Button>
                    <Button kind="ghost" icon="plus" onClick={() => insert(-1)}>
                      Add a Line
                    </Button>
                  </div>
                </div>
              )}
              {lines.map((l, i) => (
                <div
                  key={l.id}
                  data-i={i}
                  className={cx('lyred-line', L.isGap(l) && 'gap', l.id === sel && 'sel', i === active && 'on')}
                  onClick={() => select(i)}
                  onDoubleClick={() => setEditing(l.id)}
                >
                  <button
                    className={cx('lyred-time', l.t == null && 'none', late.has(l.id) && 'late')}
                    disabled={l.t == null}
                    title={late.has(l.id) ? 'This time is before the line above. Click to play from here' : 'Play from here'}
                    onClick={() => l.t != null && playFrom(l.t)}
                  >
                    {l.t == null ? '–:––.––' : L.lrcTime(l.t)}
                  </button>
                  {editing === l.id ? <LineInput line={l} onInput={setDraft} onDone={(v) => commit(l, v)} onCancel={() => setEditing(null)} /> : <span className="lyred-words">{l.text || (l.t != null ? '♪' : 'Blank line')}</span>}
                  <span className="lyred-tools" onDoubleClick={(e) => e.stopPropagation()}>
                    <IconButton icon="timer" size={16} title="Set to the current time" disabled={!preview} onClick={() => stamp(i)} />
                    <IconButton icon="edit" size={16} title="Edit the words (F2)" onClick={() => setEditing(l.id)} />
                    <IconButton icon="plus" size={16} title="Add a line below (Shift+Enter)" onClick={() => insert(i)} />
                    <IconButton icon="trash" size={16} title="Delete the line (Delete)" onClick={() => remove(i)} />
                  </span>
                </div>
              ))}
            </div>
          )}
          <div className="lyred-player">
            <IconButton icon={preview?.playing ? 'pause' : 'play'} size={28} title="Play / pause (Space)" disabled={!preview || !!audioError} onClick={toggle} />
            <Position preview={preview} />
            {mode === 'synced' && (
              <Button kind="primary" icon="timer" disabled={!preview || !line} title="Give the selected line the current time, and go to the next one (Enter)" onClick={() => stamp()}>
                Set Time
              </Button>
            )}
          </div>
          {audioError && <div className="lyred-error">This song can’t be played here: {audioError}</div>}
          {mode === 'synced' ? (
            <div className="lyred-keys">
              <Key k="Space">play</Key>
              <Key k="Enter">set time, next line</Key>
              <Key k="↑ ↓">choose line</Key>
              <Key k="← →">3 s back / forward</Key>
              <Key k="Alt ← →">move line 0.1 s</Key>
              <Key k="F2">edit words</Key>
              <Key k="Backspace">clear time</Key>
              <Key k="P">play line</Key>
            </div>
          ) : (
            <div className="lyred-keys">One line of text per lyric. A time looks like [01:23.45] at the start of its line.</div>
          )}
        </>
      )}
    </Modal>
  )
}

function Key({ k, children }: { k: string; children: string }) {
  return (
    <span>
      <span className="kbd">{k}</span> {children}
    </span>
  )
}

function LineInput({ line, onInput, onDone, onCancel }: { line: L.EditLine; onInput: (v: string) => void; onDone: (v: string) => void; onCancel: () => void }) {
  const ref = useRef<HTMLTextAreaElement>(null)
  const over = useRef(false)
  useEffect(() => ref.current?.select(), [])
  const finish = (f: () => void) => {
    if (over.current) return
    over.current = true
    f()
  }
  // A one-row text area rather than an input: it keeps the line breaks of pasted text.
  return (
    <textarea
      ref={ref}
      className="lyred-input"
      rows={1}
      autoFocus
      defaultValue={line.text}
      aria-label="Words"
      onChange={(e) => onInput(e.target.value)}
      onClick={(e) => e.stopPropagation()}
      onDoubleClick={(e) => e.stopPropagation()}
      onBlur={(e) => finish(() => onDone(e.target.value.trim()))}
      onKeyDown={(e) => {
        if (e.key === 'Enter') {
          e.preventDefault()
          const v = e.currentTarget.value.trim()
          finish(() => onDone(v))
        } else if (e.key === 'Escape') finish(onCancel)
      }}
    />
  )
}

/** Seek bar and clock; the only part that redraws with every frame. */
function Position({ preview }: { preview: Preview | null }) {
  const [pos, setPos] = useState(0)
  useEffect(() => {
    if (!preview) return
    let raf = 0
    const tick = () => {
      setPos(preview.position())
      raf = requestAnimationFrame(tick)
    }
    tick()
    return () => cancelAnimationFrame(raf)
  }, [preview])
  return (
    <>
      <span className="lyred-clock">{L.lrcTime(pos)}</span>
      <Slider label="Position" value={pos} max={preview?.durationMs ?? 0} onCommit={(v) => preview?.seek(v)} />
      <span className="lyred-clock end">{duration(preview?.durationMs ?? 0)}</span>
    </>
  )
}

function useActiveLine(preview: Preview | null, lines: L.EditLine[]): number {
  const [active, setActive] = useState(-1)
  useEffect(() => {
    if (!preview) return
    let raf = 0
    const tick = () => {
      setActive(L.lineAt(lines, preview.position() + 20))
      raf = requestAnimationFrame(tick)
    }
    tick()
    return () => cancelAnimationFrame(raf)
  }, [preview, lines])
  return active
}
