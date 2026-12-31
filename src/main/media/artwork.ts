// Cover art: fetch the best original, keep it for the archive, and produce the embedded version
// (JPEG, fit within maxSize x maxSize, never upscaled).

import { readFile } from 'node:fs/promises'
import sharp from 'sharp'
import type { Transport } from '@main/import/source-types'

export interface Image {
  data: Buffer
  mime: string
}

export function extForMime(mime: string): string {
  if (mime.includes('png')) return 'png'
  if (mime.includes('webp')) return 'webp'
  if (mime.includes('gif')) return 'gif'
  return 'jpg'
}

export function sniffMime(data: Uint8Array): string | null {
  if (data[0] === 0xff && data[1] === 0xd8) return 'image/jpeg'
  if (data[0] === 0x89 && data[1] === 0x50 && data[2] === 0x4e && data[3] === 0x47) return 'image/png'
  if (data[0] === 0x52 && data[1] === 0x49 && data[2] === 0x46 && data[3] === 0x46 && data[8] === 0x57) return 'image/webp'
  if (data[0] === 0x47 && data[1] === 0x49 && data[2] === 0x46) return 'image/gif'
  return null
}

/** Tries each URL in order; returns the first response that is really an image. */
export async function fetchImage(urls: string[], transport: Transport, signal?: AbortSignal): Promise<Image | null> {
  for (const url of urls) {
    try {
      const res = await transport(url, { signal, redirect: 'follow' })
      if (!res.ok) continue
      const data = Buffer.from(await res.arrayBuffer())
      const mime = sniffMime(data)
      if (mime && data.length > 1024) return { data, mime }
    } catch (e) {
      if (signal?.aborted) throw e
    }
  }
  return null
}

export async function loadImage(file: string): Promise<Image | null> {
  try {
    const data = await readFile(file)
    const mime = sniffMime(data)
    return mime ? { data, mime } : null
  } catch {
    return null
  }
}

export async function imageSize(img: Image): Promise<{ width: number; height: number } | null> {
  try {
    const m = await sharp(img.data).metadata()
    return m.width && m.height ? { width: m.width, height: m.height } : null
  } catch {
    return null
  }
}

/** The version embedded in library files. JPEGs already within bounds are kept byte-for-byte. */
export async function embeddable(img: Image, maxSize = 2000, quality = 90): Promise<Image> {
  const size = await imageSize(img)
  if (img.mime === 'image/jpeg' && size && size.width <= maxSize && size.height <= maxSize) return img
  const data = await sharp(img.data)
    .rotate()
    .flatten({ background: '#ffffff' })
    .resize(maxSize, maxSize, { fit: 'inside', withoutEnlargement: true })
    .jpeg({ quality, mozjpeg: true, chromaSubsampling: '4:4:4' })
    .toBuffer()
  return { data, mime: 'image/jpeg' }
}

const PRINT = 32

/** A tiny RGB copy of a picture for sameArt(); null when it can't be read. */
export async function artPrint(img: Image): Promise<Buffer | null> {
  try {
    return await sharp(img.data).rotate().flatten({ background: '#ffffff' }).toColourspace('srgb').resize(PRINT, PRINT, { fit: 'fill' }).removeAlpha().raw().toBuffer()
  } catch {
    return null
  }
}

/**
 * Whether two pictures are the same art. Another size or a re-encode is; a different picture isn't,
 * nor is the same cover with something changed on it (a few clearly different spots are enough).
 */
export function sameArt(a: Buffer, b: Buffer): boolean {
  if (a.length !== b.length) return false
  const px = PRINT * PRINT
  const ch = a.length / px
  let sum = 0
  let spots = 0
  for (let i = 0; i < a.length; i += ch) {
    let max = 0
    for (let c = 0; c < ch; c++) {
      const d = Math.abs(a[i + c] - b[i + c])
      sum += d
      if (d > max) max = d
    }
    if (max > 48) spots++
  }
  return sum / a.length <= 10 && spots <= px * 0.02
}

/** How far apart two prints are overall: the mean difference per channel, 0–255. */
export function artDistance(a: Buffer, b: Buffer): number {
  if (a.length !== b.length) return 255
  let sum = 0
  for (let i = 0; i < a.length; i++) sum += Math.abs(a[i] - b[i])
  return sum / a.length
}

/** Small preview as a data: URL, for questions about an import whose files the UI can't reach. */
export async function previewUrl(img: Image, size = 176): Promise<string> {
  const data = await sharp(img.data).rotate().flatten({ background: '#ffffff' }).resize(size, size, { fit: 'cover' }).jpeg({ quality: 70, mozjpeg: true }).toBuffer()
  return `data:image/jpeg;base64,${data.toString('base64')}`
}

/** Picks the best of several candidate images (largest pixel area, square-ish preferred). */
export async function pickBest(images: Array<Image | null | undefined>): Promise<Image | null> {
  let best: { img: Image; score: number } | null = null
  for (const img of images) {
    if (!img) continue
    const s = await imageSize(img)
    if (!s) continue
    const aspect = Math.min(s.width, s.height) / Math.max(s.width, s.height)
    const score = s.width * s.height * (aspect > 0.9 ? 1 : 0.5)
    if (!best || score > best.score) best = { img, score }
  }
  return best?.img ?? null
}
