// A second, small player for the lyrics editor: plays one file by itself, so timing a song never
// touches the queue or counts as a play. It uses the same engines as the Player (any format the
// library plays, plays here).

import { detectMute } from './player'
import { ElementEngine } from './element-engine'
import type { AudioEngine } from './engine'
import { rgGain, volumeToGain } from './policy'
import type { PlayerState, PlayItem } from './types'
import { WorkletEngine } from './worklet-engine'

export class Preview {
  playing = false
  durationMs: number
  error: string | null = null
  onChange: (() => void) | null = null
  private ended = false
  private disposed = false
  /** Position last heard from the engine, and when. */
  private base = 0
  private at = 0
  private seekAt = 0

  private constructor(
    private ctx: AudioContext,
    private engine: AudioEngine,
    private item: PlayItem,
    private gain: number,
  ) {
    this.durationMs = item.durationMs
    engine.on('position', ({ positionMs }) => {
      // Paused, the clock stays where it stopped.
      if (!this.playing) return
      // Right after a seek, a report from the old place can still arrive.
      if (performance.now() - this.seekAt < 300 && Math.abs(positionMs - this.raw()) > 400) return
      this.mark(positionMs)
    })
    engine.on('duration', ({ durationMs }) => {
      this.durationMs = durationMs
      this.changed()
    })
    engine.on('ended', () => {
      this.ended = true
      this.playing = false
      this.mark(this.durationMs)
      this.changed()
    })
    engine.on('error', ({ message }) => {
      this.error = message
      this.playing = false
      this.changed()
    })
  }

  static async create(item: PlayItem, startMs: number, like: PlayerState | null): Promise<Preview> {
    const ctx = new AudioContext({ latencyHint: 'interactive' })
    const vol = new GainNode(ctx, { gain: (await detectMute()) || like?.muted ? 0 : volumeToGain(like?.volume ?? 1) })
    vol.connect(ctx.destination)
    if (like?.outputDeviceId && like.outputDeviceId !== 'default')
      await (ctx as AudioContext & { setSinkId?: (id: string) => Promise<void> }).setSinkId?.(like.outputDeviceId).catch(() => {})
    let engine: AudioEngine = new WorkletEngine(ctx, vol)
    try {
      await engine.init()
    } catch {
      engine.dispose()
      engine = new ElementEngine(ctx, vol)
      await engine.init()
    }
    const p = new Preview(ctx, engine, item, rgGain(item, like?.rgMode ?? 'off', false))
    p.load(startMs)
    return p
  }

  private changed(): void {
    if (!this.disposed) this.onChange?.()
  }

  private mark(ms: number): void {
    this.base = ms
    this.at = performance.now()
  }

  private raw(): number {
    return this.playing ? this.base + (performance.now() - this.at) : this.base
  }

  private load(startMs: number): void {
    this.ended = false
    this.mark(startMs)
    this.engine.load(this.item, { startMs, autoplay: false, gain: this.gain })
  }

  /** What is being heard right now (the engine runs ahead of the speakers by the output's delay). */
  position(): number {
    const late = this.playing ? (this.ctx.outputLatency || this.ctx.baseLatency || 0) * 1000 : 0
    return Math.min(this.durationMs || Infinity, Math.max(0, this.raw() - late))
  }

  play(): void {
    if (this.disposed || this.playing) return
    if (this.ended) this.load(0)
    this.error = null
    this.mark(this.base)
    this.playing = true
    this.engine.play()
    this.changed()
  }

  pause(): void {
    if (!this.playing) return
    this.mark(this.position())
    this.playing = false
    this.engine.pause()
    this.changed()
  }

  seek(ms: number): void {
    const to = Math.min(Math.max(0, ms), Math.max(0, (this.durationMs || Infinity) - 200))
    if (this.ended) this.load(to)
    else {
      this.mark(to)
      this.seekAt = performance.now()
      this.engine.seek(to)
    }
    this.changed()
  }

  dispose(): void {
    if (this.disposed) return
    this.disposed = true
    this.onChange = null
    this.playing = false
    this.engine.stop()
    this.engine.dispose()
    void this.ctx.close().catch(() => {})
  }
}
