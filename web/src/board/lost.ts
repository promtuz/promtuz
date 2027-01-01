import { clamp, ease, mix, rand, RES, SIZE, stage, type Spot } from './dots'
import { off } from './shapes'

const canvas = document.querySelector<HTMLCanvasElement>('#lost')!
const RELAYS = 6, FLY = 0.75, ASK = 1.15
/** A four made of round strokes, filled with dots at the site's usual spacing whatever its size. */
const fours = new Map<number, Spot[]>()
function four(k: number) {
  const out = fours.get(k) ?? []
  if (!out.length) { fours.set(k, out); for (let y = -24 * k; y <= 24 * k; y += 1 / RES) for (let x = -19 * k; x <= 19 * k; x += 1 / RES) if (Math.min(off(x / k, y / k, 6, -19, -14, 8), off(x / k, y / k, -14, 8, 15, 8), off(x / k, y / k, 6, -19, 6, 20)) < 3.5) out.push([x, y]) }
  return out
}

const small = () => canvas.clientWidth < 620
const size = () => small() ? { cols: 102, rows: 46, k: 0.72 } : { cols: 154, rows: 62, k: 1.12 }
const node = (i: number, r: number): Spot => { const a = (i / RELAYS - 0.25) * Math.PI * 2; return [Math.cos(a) * r, Math.sin(a) * r] }
let now = 0, t = 0, from = 3, to = 0, next = -1

const board = stage(canvas, {
  shape: () => { const { cols, rows } = size(); return [cols, rows] },
  draw(pen, gone) {
    const { cols, rows, k } = size(), still = !board || board.calm.matches, cx = cols / 2, cy = rows / 2, round = 21.5 * k
    now += gone; t += gone
    if (t > FLY + ASK) { t = 0; from = to; to = next >= 0 && next !== from ? next : (from + 1 + Math.floor(rand(now) * (RELAYS - 1))) % RELAYS; next = -1 }
    const asked = still ? 0 : t - FLY, lit = clamp(asked / 0.15) * (1 - ease(asked, 0.55, 0.95)), no = asked > 0 ? Math.sin(asked * 26) * Math.exp(-asked * 4) * 0.9 : 0
    const [nx, ny] = node(to, round), front = asked * 62

    // Every answer runs through the two fours as a wave.
    for (const side of [-1, 1]) for (const [i, j] of four(k)) {
      const x = cx + side * 49 * k + i, y = cy + j, dx = x - cx - nx, dy = y - cy - ny, d = Math.hypot(dx, dy) || 1
      const wave = asked > 0 ? Math.exp(-((d - front) ** 2) / 46) * Math.exp(-asked * 1.1) : 0
      pen.dot(x + dx / d * wave * 1.8, y + dy / d * wave * 1.8, wave > 0.35 ? 'blue' : 'ink', 0.9, SIZE * (1 + wave * 0.35))
    }
    pen.ring(cx, cy, round, round, 'faint')
    for (let i = 0; i < RELAYS; i++) { const [x, y] = node(i, round); pen.hole(cx + x, cy + y, 7.5, 7.5); pen.relay([cx + x + (i === to ? no : 0), cy + y], i === to ? lit : 0, 0) }

    const a = node(from, round * 0.47), b = node(to, round * 0.47), go = still ? 1 : ease(t, 0, FLY), lift = Math.sin(go * Math.PI) * 2.4
    const [x, y] = still ? [0, 0] : [mix(a[0], b[0], go), mix(a[1], b[1], go) - lift]
    pen.message(cx + x, cy + y, still ? 0 : ease(go, 0, 0.3) * (1 - ease(asked, 0.55, 0.9)), now, k < 1 ? 0.8 : 1.1)
    return !still
  },
})
canvas.onpointermove = e => { canvas.style.cursor = near(e) < 0 ? '' : 'pointer' }
canvas.onclick = e => { const i = near(e); if (i < 0) return; next = i; if (t > FLY) t = FLY + ASK; board.wake() }
function near(e: MouseEvent) {
  const { cols, rows, k } = size(), box = canvas.getBoundingClientRect(), u = cols / box.width, x = (e.clientX - box.left) * u - cols / 2, y = (e.clientY - box.top) * u - rows / 2
  return Array.from({ length: RELAYS }, (_, i) => node(i, 21.5 * k)).findIndex(([a, b]) => Math.hypot(a - x, b - y) < 7)
}
Object.assign(canvas, { seek: (at: number) => { t = at; board.paint() } })
