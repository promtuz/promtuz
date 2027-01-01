import { createCanvas, GlobalFonts, loadImage } from '@napi-rs/canvas'
import { order } from '../data/topics'
import { Pen, rand, type Ink, type Spot } from './dots'
import { plans, Stage } from './kit'

// The pictures that chats and feeds show next to a link. Drawn while the site is built.
const W = 1200, H = 630
const INKS: Record<Ink, string> = { ink: '#E9EEF8', soft: '#98A5BD', faint: '#3A4861', blue: '#4C92FF', sky: '#7DB6FF', pale: '#35527F', ground: '#0D121C', red: '#F08A84' }
/** Each is drawn around the middle of the right half. `unit` is how many pixels a step takes. */
type Art = { title: string; unit?: number; x?: number; draw: (s: Stage) => void }
const beat = (i: number) => 3 + 13 * Math.abs(Math.sin(i * 0.9) * Math.cos(i * 0.37 + 0.4))
const chat = (s: Stage, y: number, lit: boolean, alpha = 1) => { s.pen.box(0, y, 46, 10.5, 3.4, 'faint', alpha); s.pen.box(-17, y, 6, 6, 3, lit ? 'blue' : 'soft', alpha * (lit ? 1 : 0.6), true); s.pen.box(-3, y - 1.5, 14, 1.2, 0.5, 'ink', alpha * 0.8, true); s.pen.box(1, y + 1.6, 22, 1.2, 0.5, 'soft', alpha * 0.5, true) }
const ring = (s: Stage, r: number, busy: number[], n = 9) => { s.pen.ring(0, 0, r, r, 'faint', 1, 0.2); for (let i = 0; i < n; i++) { const a = (i / n - 0.25) * Math.PI * 2, at: Spot = [Math.cos(a) * r, Math.sin(a) * r]; s.pen.hole(...at, 7.4, 7.4); s.pen.relay(at, busy.includes(i) ? 1 : 0) } }
const arts: Record<string, Omit<Art, 'title'> & { title?: string }> = {
  home: { title: 'Private chats, without the phone number', unit: 12.5, x: 940, draw(s) { ring(s, 27, [1, 5, 8]); s.pen.hole(0, 0, 24, 41); s.pen.phone(0, 0); s.pen.message(2.4, 8.2, 0, 1, 1.05); s.pen.message(-18.2, 3.5, 1, 2, 0.75) } },
  how: { title: 'How it works', draw(s) { ring(s, 20, [0, 3, 6]); s.pen.message(0, 0, 0, 1, 1.9) } },
  download: { title: 'Get Promtuz', unit: 8.8, draw(s) { s.pen.laptop(-3, -2); s.pen.hole(23, 6, 24, 40); s.pen.phone(23, 6) } },
  invite: { title: 'You’re invited to Promtuz', draw(s) { s.face([-17, 0]); s.face([17, 0]); s.pen.line([-11, 0], [11, 0], 'sky', 0.9); s.pen.hole(0, 0, 15, 13); s.pen.message(0, 0, 0, 1, 1.15); s.pen.ring(0, 0, 25, 25, 'faint', 0.9, 0.2) } },
  contact: { title: 'Someone to talk to on Promtuz', draw(s) { s.pen.box(0, 0, 44, 27, 6, 'ink', 0.85); s.face([-11.5, -2]); s.pen.box(8.5, -5, 17, 2.4, 1.2, 'ink', 0.9, true); s.pen.box(6, 0, 12, 1.6, 0.8, 'soft', 0.7, true); s.pen.box(0, 8.6, 34, 0.5, 0.2, 'faint', 1, true); s.pen.hole(15, 13.5, 13, 11); s.pen.message(15, 13.5, 0, 1, 1) } },
  messages: { draw(s) { s.pen.line([-14, 12], [16, -14], 'sky', 0.7); for (const [x, y] of [[-14, 12], [1, -1], [16, -14]]) s.pen.hole(x, y, 16, 14); s.pen.message(-14, 12, 0, 1, 1.35); s.pen.message(1, -1, 0.5, 1, 1.2); s.pen.message(16, -14, 1, 2, 1.2) } },
  groups: { draw(s) { for (let i = 0; i < 6; i++) { const a = i / 6 * Math.PI * 2 - Math.PI / 2; s.pen.line([0, 0], [Math.cos(a) * 19, Math.sin(a) * 19], 'faint', 1); s.pen.hole(Math.cos(a) * 19, Math.sin(a) * 19, 13, 13); s.face([Math.cos(a) * 19, Math.sin(a) * 19]) } s.pen.hole(0, 0, 14, 12); s.pen.message(0, 0, 0, 1, 1.15) } },
  files: { draw(s) { s.file([0, 2], i => i < 11 && i !== 6 ? 1 : 0, 9.4); s.pen.box(21, -21, 7.5, 7.5, 1.9, 'sky', 1, true); } },
  direct: { unit: 9.8, draw(s) { s.pen.phone(-19, 2); s.pen.phone(19, 2); for (let i = 0; i < 24; i++) { const a = Math.PI * (1 + i / 23); s.pen.dot(Math.cos(a) * 19, -19 + Math.sin(a) * 6, 'faint', 1, 0.25) } s.pen.line([-8, 2], [8, 2], 'sky', 1); s.pen.hole(0, 2, 11, 9); s.pen.message(0, 2, 1, 1, 0.9) } },
  strangers: { draw(s) { s.face([-18, 0], '', 0.3, 0.8, 'soft'); s.pen.message(-3, 0, 1, 2, 0.9); s.wall([6, 0], 40); s.pen.box(18, 0, 14, 14, 4.6, 'ink', 0.85); s.pen.box(18, -2.1, 4.2, 4.2, 2.1, 'sky', 1, true); s.pen.box(18, 3.1, 7.4, 3, 1.5, 'sky', 1, true) } },
  key: { draw(s) { s.icon('key', [0, 0], 'blue', 1, 0.78) } },
  locks: { draw(s) { s.icon('lock', [-11, -4], 'ink', 0.9, 0.62); s.pen.hole(9, 9.5, 20, 15); s.icon('lock', [9, 5], 'blue', 1, 0.62) } },
  hidden: { draw(s) { chat(s, -18, false); chat(s, -6, true); chat(s, 18, false); for (let i = 0; i < 260; i++) { const x = (rand(i) - 0.5) * 50, y = 6 + (rand(i + 400) - 0.5) * 11; s.pen.dot(x, y, rand(i + 9) > 0.6 ? 'sky' : 'pale', 0.25 + 0.75 * rand(i + 70), 0.16 + rand(i + 5) * 0.14) } } },
  devices: { unit: 8.8, draw(s) { s.pen.laptop(-3, -6); s.pen.hole(23, 4, 24, 40); s.pen.phone(23, 4); s.icon('key', [-14, 18], 'blue', 1, 0.24); s.icon('key', [23, 29], 'blue', 1, 0.24) } },
  backups: { draw(s) { let i = 0; for (let y = -17; y <= 17; y += 0.72) for (let x = -21; x <= 21; x += 0.72) { const n = rand(++i); if ((x / 21) ** 6 + (y / 17) ** 6 <= 1 && (x / 9) ** 4 + (y / 12) ** 4 > 1) s.pen.dot(x, y, n > 0.66 ? 'sky' : n > 0.3 ? 'blue' : 'pale', 0.3 + 0.7 * n, 0.29) } s.icon('lock', [0, 0], 'ink', 1, 0.42) } },
  relays: { draw(s) { ring(s, 20, [0, 1, 8], 11); s.pen.box(0, 0, 13, 13, 6.5, 'ink', 0.85); s.pen.box(0, 0, 9, 9, 4.5, 'blue', 1, true) } },
  notifications: { unit: 11, draw(s) { for (const r of [15, 21, 27]) s.pen.ring(0, 0, r, r, 'blue', 1.15 - r / 30, 0.28); s.pen.hole(0, 0, 24, 41); s.pen.phone(0, 0, 0.15); s.pen.hole(0, 3, 12, 10); s.pen.message(0, 3, 1, 1, 0.95) } },
  limits: { draw(s) { s.icon('eye', [0, 0], 'blue', 1, 0.78) } },
  next: { draw(s) { for (let i = 0; i < 13; i++) { const h = beat(i) * 1.9, x = (i - 6) * 3.9; s.pen.box(x, 0, 2.5, h, 1.25, i < 7 ? 'blue' : 'faint', 1, i < 7) } } },
}
export const cards: Record<string, Art> = Object.fromEntries(Object.entries(arts).map(([name, art]) => [name, { ...art, title: art.title ?? order.find(t => t.slug === name)!.name }]))

for (const [file, weight] of [['bold', 'Bold'], ['medium', 'Medium']]) GlobalFonts.registerFromPath(`public/${file}.ttf`, `Share ${weight}`)
export async function share(name: string) {
  const { title, unit = 11.5, x = 880, draw } = cards[name], layer = createCanvas(W, H), art = layer.getContext('2d'), sheet = createCanvas(W, H), c = sheet.getContext('2d')
  const pen = new Pen(layer as never, art as never); pen.unit = unit; pen.inks = INKS
  art.translate(x, H / 2); draw(new Stage(pen, plans.wide, 2))

  c.fillStyle = INKS.ground; c.fillRect(0, 0, W, H); c.drawImage(layer, 0, 0)
  c.drawImage(await loadImage('public/logo.png'), 64, 60, 72, 72)
  c.fillStyle = INKS.ink; c.textBaseline = 'alphabetic'; c.letterSpacing = '-0.5px'; c.font = '38px "Share Bold"'; c.fillText('Promtuz', 152, 109)
  let size = 86, lines: string[] = []
  do { size -= 2; c.font = `${size}px "Share Bold"`; c.letterSpacing = `${-size * 0.022}px`; lines = ['']; for (const word of title.split(' ')) { const line = `${lines.at(-1)} ${word}`.trim(); if (c.measureText(line).width > 480 && lines.at(-1)) lines.push(word); else lines[lines.length - 1] = line } } while (lines.length > 4 || lines.some(l => c.measureText(l).width > 480))
  lines.forEach((line, i) => c.fillText(line, 64, H - 72 - (lines.length - 1 - i) * size * 1.03))
  return sheet.encode('png')
}
