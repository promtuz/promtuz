import { ease, mix, rand, RES, SIZE, stage, type Ink, type Pen, type Spot } from './dots'
import { code, eye, key, lock } from './shapes'

const canvas = document.querySelector<HTMLCanvasElement>('#foot')!
// The four pieces of the logo, from design/logo.svg.
const LOGO = [
  ['#0F66FF', 'M9.429,19.228V37.559C9.408,38.744 8.902,39.873 8.02,40.704C7.138,41.535 5.951,42 4.714,42C3.477,42 2.29,41.535 1.408,40.704C0.526,39.873 0.021,38.744 0,37.559V19.228C0.021,20.412 0.526,21.542 1.408,22.372C2.29,23.203 3.477,23.669 4.714,23.669C5.951,23.669 7.138,23.203 8.02,22.372C8.902,21.542 9.408,20.412 9.429,19.228Z'],
  ['#A0E9FF', 'M39.996,19.228C39.996,24.327 37.881,29.217 34.117,32.823C30.353,36.429 25.248,38.454 19.924,38.454H19.802C18.552,38.454 17.353,37.978 16.468,37.131C15.584,36.285 15.087,35.136 15.087,33.938C15.087,32.74 15.584,31.591 16.468,30.744C17.353,29.897 18.552,29.421 19.802,29.421H19.924C21.323,29.421 22.707,29.158 23.999,28.645C25.291,28.133 26.464,27.381 27.453,26.434C28.442,25.487 29.226,24.363 29.761,23.126C30.296,21.888 30.572,20.562 30.572,19.223C30.592,18.038 31.098,16.909 31.98,16.078C32.862,15.247 34.049,14.782 35.286,14.782C36.523,14.782 37.71,15.247 38.592,16.078C39.474,16.909 39.979,18.038 40,19.223L39.996,19.228Z'],
  ['#44D6FF', 'M39.996,19.228C39.975,18.043 39.47,16.914 38.588,16.083C37.706,15.252 36.519,14.787 35.282,14.787C34.045,14.787 32.858,15.252 31.976,16.083C31.094,16.914 30.588,18.043 30.567,19.228C30.567,16.523 29.446,13.929 27.449,12.016C25.452,10.104 22.744,9.029 19.92,9.029H19.798C18.569,9.013 17.395,8.538 16.527,7.705C15.658,6.871 15.163,5.746 15.148,4.569C15.133,3.392 15.598,2.255 16.445,1.402C17.292,0.548 18.453,0.045 19.681,0H19.924C22.56,-0 25.17,0.497 27.606,1.464C30.041,2.43 32.254,3.846 34.118,5.632C35.981,7.417 37.46,9.537 38.468,11.87C39.477,14.203 39.996,16.703 39.996,19.228Z'],
  ['#00B2FF', 'M19.951,9.033C17.15,9.066 14.475,10.155 12.507,12.064C10.539,13.973 9.435,16.548 9.435,19.232C9.414,20.416 8.909,21.545 8.027,22.376C7.145,23.207 5.958,23.673 4.721,23.673C3.484,23.673 2.297,23.207 1.415,22.376C0.533,21.545 0.027,20.416 0.007,19.232C0.005,14.172 2.085,9.317 5.795,5.717C9.506,2.117 14.549,0.063 19.83,0C18.588,0.028 17.409,0.524 16.547,1.38C15.685,2.236 15.21,3.384 15.226,4.573C15.242,5.762 15.747,6.898 16.632,7.733C17.516,8.567 18.709,9.034 19.951,9.032V9.033Z'],
]
type Dot = { hx: number; hy: number; x: number; y: number; vx: number; vy: number; shade: number; seed: number }
type Plan = { cols: number; rows: number; tall: number; word: [x: number, y: number, w: number, h: number] }
let dots: Dot[] = [], plan: Plan, now = 0, seen = 0, key0 = ''

function layout(): Plan {
  const w = canvas.clientWidth, u = w < 700 ? 4.6 : 7.2, cols = w / u, tall = Math.min(23, cols / 5.6), wide = tall * 4.7, rows = w < 700 ? 62 : 66
  return { cols, rows, tall, word: [(cols - wide) / 2, (rows - tall) / 2, wide, tall] }
}
/** The logo and the name, drawn once out of sight and read back as dots. */
function spell() {
  const { word: [wx, wy, ww], tall } = plan, k = RES * 1.06, sheet = document.createElement('canvas'), c = sheet.getContext('2d', { willReadFrequently: true })!; sheet.width = Math.ceil(ww * k); sheet.height = Math.ceil(tall * k * 1.2)
  const s = tall * k / 46.6, pieces = LOGO.map(([, d]) => new Path2D(d)); c.save(); c.scale(s, s); pieces.forEach(d => c.fill(d)); c.restore()
  const edge = 41.4 * s + tall * k * 0.24; let size = tall * k * 0.93; c.font = `700 ${size}px Commons, system-ui, sans-serif`; size *= Math.min(1, (sheet.width - edge) / c.measureText('Promtuz').width); c.font = `700 ${size}px Commons, system-ui, sans-serif`; c.textBaseline = 'alphabetic'; c.fillText('Promtuz', edge, tall * k * 0.83)
  const { data } = c.getImageData(0, 0, sheet.width, sheet.height), old = dots; dots = []
  for (let y = 0; y < sheet.height; y++) for (let x = 0; x < sheet.width; x++) {
    if (data[(y * sheet.width + x) * 4 + 3] < 128) continue
    const hx = wx + (x + 0.5) / k, hy = wy + (y + 0.5) / k, seed = dots.length, a = rand(seed) * 6.283, far = 14 + rand(seed + 7) * 40
    const piece = Math.max(...[[0, 0], [1, 0], [-1, 0], [0, 1], [0, -1]].map(([a, b], i) => i && pieces.some(d => c.isPointInPath(d, (x + 0.5) / s, (y + 0.5) / s)) ? -1 : pieces.findLastIndex(d => c.isPointInPath(d, (x + 0.5) / s + a, (y + 0.5) / s + b))))
    dots.push({ hx, hy, x: old.length ? hx : hx + Math.cos(a) * far, y: old.length ? hy : hy + Math.sin(a) * far, vx: 0, vy: 0, seed, shade: x < edge - tall * k * 0.12 ? Math.max(0, piece) : -1 })
  }
}

// What drifts around it. Each has a size, a colour and a mind of its own.
const grid = (w: number, h: number, inside: (x: number, y: number) => boolean, scale: number): Spot[] => { const out: Spot[] = [], gap = 1 / RES / scale; for (let y = -h / 2; y <= h / 2; y += gap) for (let x = -w / 2; x <= w / 2; x += gap) if (inside(x, y)) out.push([x * scale, y * scale]); return out }
const bubble = (heart: boolean) => (x: number, y: number) => { const r = 9, dx = Math.max(0, Math.abs(x) - (17 - r)), dy = Math.max(0, Math.abs(y) - (14 - r)), a = x / 9, b = 0.12 - y / 8, k = a * a + b * b - 1; return Math.hypot(dx, dy) <= r && !(heart ? k * k * k - a * a * b * b * b <= 0 : Math.abs(y) < 2 && [-8, 0, 8].some(q => Math.hypot(x - q, y) < 2.1)) }
const relay = (x: number, y: number) => { const d = Math.hypot(x, y); return d < 15 && d > 12.4 || d < 8 }
const pieces = (x: number, y: number) => Math.abs(x) < 15 && Math.abs(y) < 15 && (x + 15) % 10.4 < 8.6 && (y + 15) % 10.4 < 8.6 && !(x > 5 && y < -5)
const phone = (x: number, y: number) => { const box = (w: number, h: number, r: number) => Math.hypot(Math.max(0, Math.abs(x) - (w - r)), Math.max(0, Math.abs(y) - (h - r))) <= r; return box(11, 19, 5) && !box(9, 17, 3.4) || x > -6 && x < 3 && y > -9 && y < -5 || x > -3 && x < 6 && y > -2 && y < 2 }
const face = (x: number, y: number) => { const d = Math.hypot(x, y); return d < 15 && !(Math.hypot(Math.abs(x) - 5, y + 4) < 2) && !(y > 2 && Math.abs(Math.hypot(x, y - 1) - 8) < 1.2) }
type Thing = { spots: Spot[]; ink: Ink; r: number; x: number; y: number; vx: number; vy: number; turn: number; loose: number }
const thing = (i: number, w: number, h: number, inside: (x: number, y: number) => boolean, scale: number, ink: Ink): Thing => ({ spots: grid(w, h, inside, scale), ink, r: Math.max(w, h) * scale / 2, x: 0, y: 0, vx: 0, vy: 0, turn: rand(i) * 6, loose: 0 })
const things = [thing(1, 36, 30, bubble(true), 0.34, 'blue'), thing(2, 62, 26, key, 0.23, 'sky'), thing(3, 30, 44, lock, 0.26, 'soft'), thing(4, 32, 32, relay, 0.27, 'sky'), thing(5, 36, 30, bubble(false), 0.3, 'soft'), thing(6, 32, 32, pieces, 0.3, 'blue'), thing(7, 24, 40, phone, 0.3, 'soft'), thing(8, 32, 32, face, 0.28, 'sky'), thing(9, 60, 40, eye, 0.2, 'soft'), thing(10, 66, 40, code, 0.2, 'blue')]
const shown = () => plan.cols < 110 ? things.slice(0, 6) : things

function place() { const list = shown(), { cols, rows } = plan; list.forEach((o, i) => { o.x = cols * ((Math.floor(i / 2) + 0.5) / Math.ceil(list.length / 2) + (rand(i + 20) - 0.5) * 0.1); o.y = i % 2 ? rows - 9 - rand(i) * 4 : 9 + rand(i) * 4 }) }
function drift(gone: number, hand: Pen['hand']) {
  const list = shown(), { cols, rows, word: [wx, wy, ww, wh] } = plan
  for (const [i, o] of list.entries()) {
    let fx = Math.sin(now * 0.23 + i * 2.1) * 1.5 + Math.sin(now * 0.11 + i * 5.3) * 1.2, fy = Math.cos(now * 0.19 + i * 3.7) * 1.3
    const push = (x: number, y: number, room: number, force: number) => { const dx = o.x - x, dy = o.y - y, d = Math.hypot(dx, dy) || 1; if (d < room) { const f = (1 - d / room) * force; fx += dx / d * f; fy += dy / d * f; return f } return 0 }
    for (const q of list) if (q !== o) push(q.x, q.y, o.r + q.r + 7, 22)
    push(Math.min(wx + ww, Math.max(wx, o.x)), Math.min(wy + wh, Math.max(wy, o.y)), o.r + 5, 46)
    if (o.y > wy && o.y < wy + wh && o.x > wx && o.x < wx + ww) fy += o.y < wy + wh / 2 ? -60 : 60
    const hit = hand.on * push(hand.x, hand.y, o.r + 11, 70 * hand.on); o.loose = Math.max(0, mix(o.loose, hit > 24 ? 1 : 0, 1 - Math.exp(-gone * (hit > 24 ? 9 : 1.6))))
    const m = o.r + 1; if (o.x < m) fx += (m - o.x) * 9; if (o.x > cols - m) fx -= (o.x - cols + m) * 9; if (o.y < m) fy += (m - o.y) * 9; if (o.y > rows - m) fy -= (o.y - rows + m) * 9
    const hold = Math.exp(-gone * 1.1); o.vx = (o.vx + fx * gone) * hold; o.vy = (o.vy + fy * gone) * hold; o.x += o.vx * gone; o.y += o.vy * gone
  }
}
const board = stage(canvas, {
  shape: () => { const p = layout(), k = `${Math.round(p.cols)}`; if (!plan || k !== key0) { key0 = k; plan = p; spell(); place() } return [plan.cols, plan.rows] },
  draw(pen, gone) {
    const still = !board || board.calm.matches, c = canvas.getContext('2d')!, u = pen.unit, hand = pen.hand, on = hand.on
    now += gone; seen += gone; if (!still) drift(gone, hand); hand.on = 0
    for (const [i, o] of shown().entries()) {
      const a = Math.sin(now * 0.3 + o.turn) * 0.28, cos = Math.cos(a), sin = Math.sin(a), fade = still ? 1 : ease(seen, 0.3 + i * 0.09, 1.1 + i * 0.09)
      o.spots.forEach(([x, y], j) => { const s = o.loose * (1.5 + rand(j + i * 90) * 5), q = rand(j + i * 50) * 6.283 + now * o.loose; pen.dot(o.x + x * cos - y * sin + Math.cos(q) * s, o.y + x * sin + y * cos + Math.sin(q) * s, o.ink, fade * (o.ink === 'soft' ? 0.5 : 0.75) * (1 - o.loose * 0.3 * rand(j)), SIZE) })
    }
    // Every so often the name turns into noise and back, from left to right.
    const [wx, , ww] = plan.word, lap = now % 11, front = wx + (lap - 6.5) / 1.6 * ww, groups: Dot[][] = Array.from({ length: LOGO.length + 1 }, () => [])
    for (const d of dots) {
      if (still) { d.x = d.hx; d.y = d.hy } else {
        let fx = (d.hx - d.x) * 62, fy = (d.hy - d.y) * 62
        if (Math.abs(d.hx - front) < ww * 0.05 && rand(d.seed + Math.floor(now / 11)) > 0.35) { const a = rand(d.seed + 3) * 6.283; fx += Math.cos(a) * 420; fy += Math.sin(a) * 420 }
        if (on > 0.02) { const dx = d.x - hand.x, dy = d.y - hand.y, q = dx * dx + dy * dy; if (q < 90) { const s = Math.sqrt(q) || 1, f = on * (1 - q / 90) * 330; fx += dx / s * f + hand.vx * 60; fy += dy / s * f + hand.vy * 60 } }
        const hold = Math.exp(-gone * 8.5); d.vx = (d.vx + fx * gone) * hold; d.vy = (d.vy + fy * gone) * hold; d.x += d.vx * gone; d.y += d.vy * gone
      }
      groups[d.shade + 1].push(d)
    }
    c.globalAlpha = still ? 1 : ease(seen, 0, 0.7); const r = SIZE * 0.97 * u
    groups.forEach((list, i) => { c.fillStyle = i ? LOGO[i - 1][0] : pen.inks.ink; c.beginPath(); for (const d of list) { c.moveTo(d.x * u + r, d.y * u); c.arc(d.x * u, d.y * u, r, 0, 7) } c.fill() })
    hand.on = on
    return !still
  },
})
document.fonts.load('700 30px Commons').then(() => { if (!plan) return; spell(); board.paint(); board.wake() })
canvas.onpointerdown = e => { const b = canvas.getBoundingClientRect(), k = plan.cols / b.width, x = (e.clientX - b.left) * k, y = (e.clientY - b.top) * k; if (board.calm.matches) return; for (const d of dots) { const dx = d.x - x, dy = d.y - y, s = Math.hypot(dx, dy) || 1, f = Math.exp(-s / 16) * 150; d.vx += dx / s * f; d.vy += dy / s * f } for (const o of shown()) { const dx = o.x - x, dy = o.y - y, s = Math.hypot(dx, dy) || 1, f = Math.exp(-s / 26) * 60; o.vx += dx / s * f; o.vy += dy / s * f; if (s < o.r + 4) o.loose = 1 } board.wake() }
Object.assign(canvas, { seek: (at: number) => { now = at; seen = 9 } })
