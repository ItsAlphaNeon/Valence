// Renders resources/icons/icon.svg (the Bond mark) to every icon the apps ship: the PNG sizes
// electron-builder and the tray use, the native app's copy, the Windows .ico, and the Android
// adaptive-icon layers (ink background; the mark alone as foreground and monochrome).
// Run: node scripts/make-icon.mjs
import sharp from 'sharp'
import { copyFileSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'

const repo = join(import.meta.dirname, '..')
const dir = join(repo, 'resources', 'icons')
const svg = readFileSync(join(dir, 'icon.svg'))
const render = (size) => sharp(svg, { density: Math.max(72, (size / 1024) * 72 * 4) }).resize(size, size).png()

await render(1024).toFile(join(dir, 'icon.png'))
await render(32).toFile(join(dir, 'tray.png'))
await render(256).toFile(join(dir, 'icon-256.png'))

// Native app: the same SVG and 256 px PNG.
const assets = join(repo, 'native', 'crates', 'valence-app', 'assets')
copyFileSync(join(dir, 'icon.svg'), join(assets, 'icon.svg'))
copyFileSync(join(dir, 'icon-256.png'), join(assets, 'icon-256.png'))

// Windows .ico: PNG-compressed entries, one per size.
const sizes = [16, 24, 32, 48, 64, 128, 256]
const pngs = await Promise.all(sizes.map((s) => render(s).toBuffer()))
const head = Buffer.alloc(6 + 16 * sizes.length)
head.writeUInt16LE(0, 0)
head.writeUInt16LE(1, 2)
head.writeUInt16LE(sizes.length, 4)
let offset = head.length
sizes.forEach((s, i) => {
  const e = 6 + 16 * i
  head.writeUInt8(s >= 256 ? 0 : s, e)
  head.writeUInt8(s >= 256 ? 0 : s, e + 1)
  head.writeUInt16LE(1, e + 4)
  head.writeUInt16LE(32, e + 6)
  head.writeUInt32LE(pngs[i].length, e + 8)
  head.writeUInt32LE(offset, e + 12)
  offset += pngs[i].length
})
writeFileSync(join(repo, 'native', 'packaging', 'valence.ico'), Buffer.concat([head, ...pngs]))

// Android adaptive icon: 108 dp layers; the mark sits inside the 66 dp safe zone.
const fg = Buffer.from(`<svg xmlns="http://www.w3.org/2000/svg" width="432" height="432" viewBox="-25 -24.5 150 150">
  <g stroke="#EDE6D8" stroke-width="7" stroke-linecap="round"><line x1="29" y1="31" x2="50" y2="70"/><line x1="71" y1="31" x2="50" y2="70"/></g>
  <circle cx="29" cy="31" r="9" fill="#EDE6D8"/><circle cx="71" cy="31" r="9" fill="#FF6B2C"/><circle cx="50" cy="70" r="10.5" fill="#EDE6D8"/>
</svg>`)
const bg = Buffer.from('<svg xmlns="http://www.w3.org/2000/svg" width="432" height="432"><rect width="432" height="432" fill="#16181D"/></svg>')
const res = join(repo, 'android', 'app', 'src', 'main', 'res')
for (const [d, px] of Object.entries({ mdpi: 108, hdpi: 162, xhdpi: 216, xxhdpi: 324, xxxhdpi: 432 })) {
  await sharp(fg, { density: 72 * 4 }).resize(px, px).png().toFile(join(res, `mipmap-${d}`, 'ic_launcher_foreground.png'))
  await sharp(bg).resize(px, px).png().toFile(join(res, `mipmap-${d}`, 'ic_launcher_background.png'))
}
console.log('icons written')
