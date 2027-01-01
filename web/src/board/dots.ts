// Shapes are described in units and filled with dots, so RES alone decides how fine every picture is.
export const RES = 1.7
export type Ink = 'ink' | 'soft' | 'faint' | 'blue' | 'sky' | 'pale' | 'ground' | 'red'
export type Spot = [number, number]
type Where = (x: number, y: number) => boolean
export const mix = (a: number, b: number, t: number) => a + (b - a) * t
export const clamp = (t: number) => Math.min(1, Math.max(0, t))
/** 0 before `from`, 1 after `to`, smooth in between. */
export const ease = (t: number, from = 0, to = 1) => { const u = clamp((t - from) / (to - from)); return u * u * (3 - 2 * u) }
export const rand = (n: number) => { const s = Math.sin(n * 127.1 + 11.7) * 43758.5453; return s - Math.floor(s) }
const INKS: Ink[] = ['ink', 'soft', 'faint', 'blue', 'sky', 'pale', 'ground', 'red']
export const SIZE = 0.39 / RES

/** The dots inside a shape. */
function lattice(w: number, h: number, inside: Where): Spot[] {
  const nx = Math.max(1, Math.round(w * RES)), ny = Math.max(1, Math.round(h * RES)), out: Spot[] = []
  for (let j = 0; j < ny; j++) for (let i = 0; i < nx; i++) { const x = ((i + 0.5) / nx - 0.5) * w, y = ((j + 0.5) / ny - 0.5) * h; if (inside(x, y)) out.push([x, y]) }
  return out
}
/** A corner eases into its sides, and cuts as much off the tip as a round one of `r` would. */
const corner = (r: number, half: number) => { r = Math.min(Math.max(r, 0.01), half); const reach = Math.min(r * 1.6, half); return { reach, power: -Math.LN2 / Math.log(1 - r * (1 - Math.SQRT1_2) / reach) } }
const rounded = (w: number, h: number, r: number): Where => { const { reach, power } = corner(r, Math.min(w, h) / 2); return (x, y) => { const dx = Math.max(0, Math.abs(x) - w / 2 + reach) / reach, dy = Math.max(0, Math.abs(y) - h / 2 + reach) / reach; return dx ** power + dy ** power <= 1.0001 } }
/** The edge of a squircle around the middle, clockwise, with a radius for each corner from the top left. */
function outline(w: number, h: number, radii: number[]): Spot[] {
  const out: Spot[] = []
  for (const [i, [sx, sy]] of [[-1, -1], [1, -1], [1, 1], [-1, 1]].entries()) {
    const { reach, power } = corner(radii[i], Math.min(w, h) / 2), along = (v: number) => reach * (Math.max(0, v) ** (2 / power) - 1)
    for (let k = 0; k <= 16; k++) { const t = (i % 2 ? k : 16 - k) / 16 * Math.PI / 2; out.push([sx * (w / 2 + along(Math.cos(Math.PI / 2 - t))), sy * (h / 2 + along(Math.cos(t)))]) }
  }
  return out
}
export function squircle(c: CanvasRenderingContext2D, x: number, y: number, w: number, h: number, r: number | number[]) {
  outline(w, h, typeof r === 'number' ? [r, r, r, r] : r).forEach(([a, b], i) => c[i ? 'lineTo' : 'moveTo'](x + w / 2 + a, y + h / 2 + b)); c.closePath()
}
/** Dots at even steps along that edge. */
function rim(w: number, h: number, r: number): Spot[] {
  const edge = outline(w, h, [r, r, r, r]), sides = edge.map(([x, y], i) => { const [a, b] = edge[(i + 1) % edge.length]; return Math.hypot(a - x, b - y) }), lap = sides.reduce((a, b) => a + b), n = Math.round(lap * RES), out: Spot[] = []
  for (let i = 0, k = 0, done = 0; i < n; i++) { const s = i / n * lap; while (done + sides[k] < s) done += sides[k++]; const [x, y] = edge[k], [a, b] = edge[(k + 1) % edge.length], t = (s - done) / (sides[k] || 1); out.push([mix(x, a, t), mix(y, b, t)]) }
  return out
}
const kept = new Map<string, Spot[]>()
const keep = (key: string, make: () => Spot[]) => { let it = kept.get(key); if (!it) kept.set(key, it = make()); return it }

const heart: Where = (x, y) => { const a = x / 3.1, b = 0.12 - y / 2.75, k = a * a + b * b - 1; return k * k * k - a * a * b * b * b <= 0 }
const CELLS = lattice(11, 9, rounded(11, 9, 2.6)).map(([x, y], i) => ({ x, y, nx: x, ny: y, heart: heart(x, y), seed: i * 1.37 + 3 }))
CELLS.map((c, i) => [rand(i + 3), i]).sort((a, b) => a[0] - b[0]).forEach(([, from], i) => { CELLS[i].nx = CELLS[from].x; CELLS[i].ny = CELLS[from].y })

export class Pen {
  unit = 1
  /** Fades everything drawn until it is set back. */
  dim = 1
  inks = {} as Record<Ink, string>
  /** Where the cursor is, how strongly it is felt, and where it is heading. */
  hand = { x: 0, y: 0, on: 0, vx: 0, vy: 0 }
  constructor(readonly canvas: HTMLCanvasElement, private ctx = canvas.getContext('2d')!) {}
  size(cols: number, rows: number) {
    const scale = Math.min(devicePixelRatio, 2.5), w = this.canvas.clientWidth
    this.canvas.width = w * scale; this.canvas.height = w * scale * rows / cols; this.unit = w * scale / cols
    const css = getComputedStyle(this.canvas)
    for (const name of INKS) this.inks[name] = css.getPropertyValue(`--${name}`).trim()
  }
  clear() { this.ctx.globalAlpha = 1; this.ctx.clearRect(0, 0, this.canvas.width, this.canvas.height) }
  dot(x: number, y: number, ink: Ink, alpha = 1, r = SIZE) {
    alpha *= this.dim; if (alpha <= 0.01 || r <= 0.02) return
    const { x: hx, y: hy, on, vx, vy } = this.hand
    if (on > 0.01) {
      const dx = x - hx, dy = y - hy, d = Math.hypot(dx, dy) || 1, f = on * Math.exp(-d * d / 40)
      if (f > 0.01) { x += dx / d * f * 1.5 + vx * f; y += dy / d * f * 1.5 + vy * f; r *= 1 + f * 0.45 }
    }
    const c = this.ctx, u = this.unit; c.globalAlpha = Math.min(1, alpha); c.fillStyle = this.inks[ink]; c.beginPath(); c.arc(x * u, y * u, r * u, 0, 7); c.fill()
  }
  say(text: string, x: number, y: number, ink: Ink = 'soft', alpha = 1, size = 3, left = false) {
    alpha *= this.dim; if (alpha <= 0.01) return
    const c = this.ctx, u = this.unit, px = Math.max(size * u, 12 * this.canvas.width / this.canvas.clientWidth)
    c.globalAlpha = alpha; c.fillStyle = this.inks[ink]; c.font = `500 ${px}px Commons, system-ui, sans-serif`; c.textAlign = left ? 'left' : 'center'; c.textBaseline = 'middle'; c.fillText(text, x * u, y * u)
  }
  /** Wipes a patch, so that something can be drawn on top of it. */
  hole(x: number, y: number, w: number, h: number, alpha = 1) { const c = this.ctx, u = this.unit; c.globalCompositeOperation = 'destination-out'; c.globalAlpha = alpha; c.fillRect((x - w / 2) * u, (y - h / 2) * u, w * u, h * u); c.globalCompositeOperation = 'source-over' }
  spots(list: Spot[], x: number, y: number, ink: Ink, alpha = 1, scale = 1) { for (const [i, j] of list) this.dot(x + i * scale, y + j * scale, ink, alpha, SIZE * scale) }
  /** A rounded box centred on a spot, as an outline or filled. */
  box(x: number, y: number, w: number, h: number, round: number, ink: Ink, alpha = 1, filled = false) {
    if (w < 0.1 || h < 0.1) return
    w = Math.round(w * 10) / 10; h = Math.round(h * 10) / 10; const r = Math.round(Math.min(round, w / 2, h / 2) * 10) / 10
    this.spots(filled ? keep(`f${w},${h},${r}`, () => lattice(w, h, rounded(w, h, r))) : keep(`r${w},${h},${r}`, () => rim(w, h, r)), x, y, ink, alpha)
  }
  shape(name: string, w: number, h: number, inside: Where, x: number, y: number, ink: Ink, alpha = 1, scale = 1) { this.spots(keep(`s${name}`, () => lattice(w, h, inside)), x, y, ink, alpha, scale) }
  line([ax, ay]: Spot, [bx, by]: Spot, ink: Ink, alpha: number, shown = 1) {
    const n = Math.floor(Math.hypot(bx - ax, by - ay) * RES / 2.4)
    for (let i = 1; i < n * shown; i++) this.dot(mix(ax, bx, i / n), mix(ay, by, i / n), ink, alpha, 0.17)
  }
  ring(x: number, y: number, rx: number, ry: number, ink: Ink, alpha = 1, r = 0.16, every = 1.35) { const n = Math.round(Math.PI * (rx + ry) / every); for (let i = 0; i < n; i++) { const a = i / n * Math.PI * 2; this.dot(x + Math.cos(a) * rx, y + Math.sin(a) * ry, ink, alpha, r) } }
  /** The message. Unlocked it is a heart in a bubble, locked it is the same dots as noise. */
  message(x: number, y: number, lock: number, now: number, scale = 1, alpha = 1, ink: Ink = 'blue') {
    const size = SIZE * 1.06 * scale * (0.85 + 0.15 * scale)
    for (const c of CELLS) {
      const t = ease(lock * 1.6 - rand(c.seed) * 0.6), lift = Math.sin(t * Math.PI) * 1.6
      const px = x + mix(c.x, c.nx, t) * scale, py = y + (mix(c.y, c.ny, t) - lift) * scale, noise = rand(c.seed + Math.floor(now * 3 + rand(c.seed + 5) * 9) * 7)
      if (t < 0.5) { if (!c.heart) this.dot(px, py, ink, alpha, size) }
      else this.dot(px, py, noise > 0.66 ? 'sky' : noise > 0.3 ? 'blue' : 'pale', alpha * (0.35 + 0.65 * noise), size)
    }
  }
  phone(x: number, y: number, awake = 1) {
    const dim = 0.14 + 0.32 * awake
    this.box(x, y, 21, 37, 4.5, 'ink', 0.85); this.box(x, y - 15.6, 4, 0.7, 0.3, 'ink', 0.5, true)
    this.box(x - 6.6, y - 12.4, 2.8, 2.8, 1.4, 'sky', 0.25 + 0.65 * awake, true); this.box(x - 1, y - 12.9, 6, 0.7, 0.3, 'soft', dim + 0.2, true); this.box(x - 2.2, y - 11.6, 3.6, 0.6, 0.3, 'soft', dim, true)
    this.box(x - 3.2, y - 7.6, 10, 3, 1.5, 'soft', dim, true); this.box(x + 4, y - 3.6, 8.5, 3, 1.5, 'sky', 0.1 + 0.6 * awake, true); this.box(x - 2.2, y + 0.4, 12, 3, 1.5, 'soft', dim, true)
    this.box(x - 1.6, y + 15.4, 13, 2.6, 1.3, 'soft', 0.16 + 0.3 * awake); this.box(x + 6.8, y + 15.4, 2.6, 2.6, 1.3, 'blue', 0.2 + 0.8 * awake, true)
  }
  laptop(x: number, y: number) {
    this.box(x, y - 3, 47, 30, 3, 'ink', 0.85); this.box(x, y + 13.6, 57, 2.4, 1.2, 'ink', 0.85, true); this.box(x - 11, y - 3, 0.6, 28, 0, 'faint', 0.8, true)
    for (let i = 0; i < 5; i++) { const on = i === 1, j = y - 13 + i * 4.9; if (on) this.box(x - 17, j, 9.6, 4.4, 1.3, 'faint', 0.45, true); this.box(x - 20, j, 2.9, 2.9, 1.45, on ? 'blue' : 'soft', on ? 1 : 0.5, true); this.box(x - 15.2, j - 0.7, 4.6, 0.6, 0.3, 'soft', 0.75, true); this.box(x - 14.7, j + 0.8, 5.6, 0.6, 0.3, 'soft', 0.35, true) }
    this.box(x - 2.5, y - 12, 13, 3, 1.5, 'soft', 0.45, true); this.box(x + 14, y - 8, 14, 3, 1.5, 'sky', 0.8, true); this.box(x - 1, y - 4, 16, 3, 1.5, 'soft', 0.45, true); this.box(x + 4.5, y + 9, 27, 2.6, 1.3, 'soft', 0.4); this.box(x + 20, y + 9, 2.6, 2.6, 1.3, 'blue', 1, true)
  }
  /** A relay: a small disc that fills up while it is busy. */
  relay([x, y]: Spot, lit = 0, off = 0, k = 1) {
    this.box(x, y, 6.6 * k, 6.6 * k, 3.3 * k, off > 0.5 ? 'faint' : 'ink', off > 0.5 ? 1 : 0.8)
    if (off > 0.5) for (let i = -4; i <= 4; i++) { const d = i * 0.36 * k; this.dot(x + d, y + d, 'soft', 0.8); this.dot(x + d, y - d, 'soft', 0.8) }
    else { if (lit > 0.01) this.box(x, y, 4.6 * k, 4.6 * k, 2.3 * k, 'blue', lit, true); if (lit < 0.5 && k > 0.5) this.box(x, y, 1.3, 1.3, 0.65, 'soft', 0.8, true) }
  }
}

/** Keeps a canvas sized, themed and aware of the cursor, and draws only while it is seen and has something to show. */
export function stage(canvas: HTMLCanvasElement, opts: { shape: () => [cols: number, rows: number]; draw: (pen: Pen, gone: number) => boolean | void }) {
  const pen = new Pen(canvas), calm = matchMedia('(prefers-reduced-motion: reduce)'), to = { x: 0, y: 0, on: 0 }
  let seen = false, going = false, last = 0
  const paint = (gone: number) => { pen.clear(); return opts.draw(pen, gone) }
  function tick(t: number) {
    const gone = Math.min(0.05, (t - last) / 1000), h = pen.hand, k = 1 - Math.exp(-gone * 14); last = t
    const x = mix(h.x, to.x, k), y = mix(h.y, to.y, k)
    h.vx = mix(h.vx, (x - h.x) * 1.4, 0.3); h.vy = mix(h.vy, (y - h.y) * 1.4, 0.3); h.x = x; h.y = y; h.on = mix(h.on, to.on, 1 - Math.exp(-gone * 7))
    const more = paint(gone)
    if (seen && !document.hidden && (more || to.on || h.on > 0.02)) requestAnimationFrame(tick); else { going = false; if (h.on <= 0.02) h.on = 0 }
  }
  const wake = () => { if (calm.matches) paint(0); else if (!going && seen) { going = true; last = performance.now(); requestAnimationFrame(tick) } }
  const fit = () => { if (!canvas.clientWidth) return; const [c, r] = opts.shape(); canvas.style.aspectRatio = `${c} / ${r}`; pen.size(c, r); paint(0) }
  const feel = (e: PointerEvent) => { if (e.pointerType !== 'mouse') return; const box = canvas.getBoundingClientRect(), u = opts.shape()[0] / box.width; to.x = (e.clientX - box.left) * u; to.y = (e.clientY - box.top) * u; if (!to.on && pen.hand.on < 0.05) { pen.hand.x = to.x; pen.hand.y = to.y } to.on = 1; wake() }
  const area = canvas.closest<HTMLElement>('[data-feel]') ?? canvas
  area.addEventListener('pointermove', feel); area.addEventListener('pointerleave', () => { to.on = 0 })
  new ResizeObserver(fit).observe(canvas); matchMedia('(prefers-color-scheme: dark)').addEventListener('change', fit); document.fonts.ready.then(fit)
  new IntersectionObserver(all => { seen = all.at(-1)!.isIntersecting; if (seen) wake() }, { threshold: 0.1 }).observe(canvas); document.addEventListener('visibilitychange', wake)
  return { pen, wake, calm, paint: () => paint(0) }
}
