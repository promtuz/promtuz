import { Desktop, lines, Phone, type App } from './apps'
import { clamp, ease, mix, rand, SIZE, squircle, stage, type Spot } from './dots'

type Plan = { cols: number; rows: number; ring: Spot; rx: number; ry: number; big: number; around: boolean; phone: [x: number, y: number, w: number, app: Phone]; desk: [x: number, y: number, w: number, app: Desktop] }
const canvas = document.querySelector<HTMLCanvasElement>('#live')!, hero = document.querySelector<HTMLElement>('#hero')!, note = document.querySelector<HTMLElement>('#live-note')!, button = document.querySelector<HTMLButtonElement>('#live-off')!, hold = document.querySelector<HTMLButtonElement>('#live-hold')!
const row: Plan = { cols: 184, rows: 78, ring: [72.5, 38], rx: 18, ry: 18, big: 0.9, around: false, phone: [4, 2, 39, new Phone(372, 690)], desk: [103, 4, 76, new Desktop(860, 620)] }
const tall: Plan = { cols: 92, rows: 176, ring: [46, 79], rx: 14, ry: 14, big: 0.85, around: false, phone: [18, 105, 56, new Phone(330, 410)], desk: [5, 2, 82, new Desktop(520, 330)] }
const sides = [new Phone(372, 690), new Desktop(540, 520)] as const
/** On a big screen the two of them stand at the edges, and the relays go around the words. */
function plan(): Plan {
  const w = canvas.clientWidth; if (innerWidth < 1120) return w < 700 ? tall : row
  const h = hero.clientHeight, u = Math.min(w / 200, h / 114), cols = w / u, rows = h / u, x = cols / 2, y = rows / 2 + 3
  hero.style.setProperty('--u', `${u}px`)
  return { cols, rows, ring: [x, y], rx: 38.5, ry: 42, big: 1.3, around: true, phone: [x - 92, y - 38, 41, sides[0]], desk: [x + 45, y - 28, 52, sides[1]] }
}
const FIRST = 7, NODES = 11, TRIP = 3
const off = new Set<number>()
const spot = (p: Plan, a: number, k = 1): Spot => [p.ring[0] + Math.cos(a) * p.rx * k, p.ring[1] + Math.sin(a) * p.ry * k]
const angle = (i: number) => (i + 0.5) / NODES * Math.PI * 2
const node = (p: Plan, i: number): Spot => spot(p, angle(i))
const near = (p: Plan, at: Spot) => [...Array(NODES).keys()].filter(i => !off.has(i)).sort((a, b) => { const [ax, ay] = node(p, a), [bx, by] = node(p, b); return Math.hypot(ax - at[0], ay - at[1]) - Math.hypot(bx - at[0], by - at[1]) })

// When each of the last messages is typed, sent and there.
const script = (() => { let t = 1.2; return lines.slice(FIRST).map((l, k) => { const start = t, send = start + 0.35 + l.text!.length * 0.055, there = send + TRIP; t = there + 0.9; return { i: FIRST + k, mine: l.from === 'Mira', text: l.text!, start, send, there } }) })()
const END = script.at(-1)!.there + 5, seeds = Array.from({ length: 110 }, (_, j) => ({ u: rand(j + 1), v: rand(j + 51), a: rand(j + 101) * 6.283, r: Math.sqrt(rand(j + 151)), late: rand(j + 201) }))
let t = 0, now = 0, sized = '', held = false, age = 0, drops: [x: number, y: number, at: number][] = []

/** A smooth way through the given spots. */
function along(path: Spot[], u: number): Spot {
  const n = path.length - 1, k = Math.min(n - 1, Math.floor(u * n)), f = u * n - k, at = (i: number) => path[Math.min(n, Math.max(0, i))], [a, b, c, d] = [at(k - 1), at(k), at(k + 1), at(k + 2)]
  return [0, 1].map(q => 0.5 * (2 * b[q] + (c[q] - a[q]) * f + (2 * a[q] - 5 * b[q] + 4 * c[q] - d[q]) * f * f + (3 * b[q] - a[q] - 3 * c[q] + d[q]) * f * f * f)) as Spot
}
/** From one relay to another. Around the words a copy takes the upper or the lower way. */
function between(p: Plan, a: number, b: number, way: number): Spot[] {
  if (!p.around) return []
  const from = angle(a); let turn = (angle(b) - from + Math.PI * 4) % (Math.PI * 2); if (way === 1 || way === 2 && turn > Math.PI) turn -= Math.PI * 2
  const n = Math.max(1, Math.round(Math.abs(turn) / 0.6)); return Array.from({ length: n - 1 }, (_, i) => spot(p, from + turn * (i + 1) / n, 1.02 + way * 0.035))
}
/** The dots behind everything. They light up where a message passes, and ripple where one lands. */
function field(c: CanvasRenderingContext2D, u: number, p: Plan, inks: Record<string, string>, hand: { x: number; y: number; on: number }, heads: Spot[], waves: [x: number, y: number, age: number][], born: number) {
  const gap = 2.15, level: number[][] = Array.from({ length: 12 }, () => []), rects = [[...p.phone.slice(0, 3), p.phone[3]], [...p.desk.slice(0, 3), p.desk[3]]].map(([x, y, w, app]) => [x as number, y as number, w as number, (w as number) * (app as App).h / (app as App).w])
  for (let j = 0, y = gap / 2; y < p.rows; y += gap, j++) for (let x = gap / 2 + (j % 2) * gap / 2; x < p.cols; x += gap) {
    if (rects.some(([a, b, w, h]) => x > a - 2 && x < a + w + 2 && y > b - 2 && y < b + h + 2)) continue
    const dx = (x - p.ring[0]) / p.rx, dy = (y - p.ring[1]) / p.ry, from = Math.hypot(dx, dy)
    const clear = p.around ? ease(from, 0.8, 1.02) : 1, edge = ease(y, 0, p.around ? 16 : 6) * ease(p.rows - y, 0, 18) * clear; if (edge < 0.02) continue
    let v = 0.27 + 0.15 * Math.sin(x * 0.07 + y * 0.05 - now * 0.7) + 0.12 * Math.sin(y * 0.11 - x * 0.03 + now * 0.45)
    for (const [hx, hy] of heads) { const d = (x - hx) ** 2 + (y - hy) ** 2; if (d < 260) v += 0.75 * Math.exp(-d / 42) }
    for (const [wx, wy, age] of waves) { const d = Math.hypot(x - wx, y - wy) - age * 34; if (d > -9 && d < 5) v += 0.7 * Math.exp(-d * d / 9) * (1 - age / 1.7) }
    if (hand.on > 0.02) { const d = (x - hand.x) ** 2 + (y - hand.y) ** 2; if (d < 420) v += 0.5 * hand.on * Math.exp(-d / 75) }
    v *= edge * ease(born * 2.2 - from * 0.55); const k = Math.min(11, Math.floor(v * 12)); if (k > 0) level[k].push(x, y)
  }
  level.forEach((list, k) => {
    if (!list.length) return
    const r = (0.07 + k * 0.032) * u; c.globalAlpha = k < 4 ? 0.45 + k * 0.17 : 0.35 + k * 0.055; c.fillStyle = k < 4 ? inks.faint : k < 8 ? inks.blue : inks.sky; c.beginPath()
    for (let i = 0; i < list.length; i += 2) { const x = list[i] * u, y = list[i + 1] * u; c.moveTo(x + r, y); c.arc(x, y, r, 0, 7) }
    c.fill()
  })
}
const board = stage(canvas, {
  shape: () => [plan().cols, plan().rows],
  draw(pen, gone) {
    const p = plan(), c = canvas.getContext('2d')!, u = pen.unit, key = `${u}${p.cols}`, ends: [Plan['phone'] | Plan['desk'], App][] = [[p.phone, p.phone[3]], [p.desk, p.desk[3]]]
    age += gone; if (key !== sized) { sized = key; for (const [[, , w], app] of ends) app.size(Math.round(w * u)) }
    if (board?.calm.matches) t = END - 2; else if (!held) { t += gone; now += gone; if (t > END) t = 0 }
    const fade = ease(t, END - 1, END - 0.2), [phone, desk] = [p.phone[3], p.desk[3]]
    for (const a of [phone, desk]) { a.typing = 0; a.draft = ''; a.away.clear(); for (const s of script) { a.shown[s.i] = 0; a.gone[s.i] = 0 } }
    for (const s of script) {
      const from = s.mine ? phone : desk, to = s.mine ? desk : phone
      if (t > s.start && t < s.send) from.draft = s.text.slice(0, Math.ceil((t - s.start) / (s.send - s.start - 0.3) * s.text.length))
      to.typing = Math.max(to.typing, ease(t, s.start + 0.2, s.start + 0.5) * (1 - ease(t, s.there - 0.5, s.there - 0.2)))
      if (t < s.there + 0.5) from.away.add(s.i)
      from.shown[s.i] = ease(t, s.send, s.send + 0.3) * (1 - fade); to.shown[s.i] = ease(t, s.there - 0.5, s.there - 0.15) * (1 - fade); to.gone[s.i] = 1 - ease(t, s.there - 0.1, s.there + 0.25)
    }
    const heads: Spot[] = [], waves = drops.map(([x, y, at]): [number, number, number] => [x, y, (now - at)]).filter(d => d[2] < 1.7), draws: (() => void)[] = []
    drops = drops.filter(d => now - d[2] < 1.7)
    for (const [[x, y, w], app] of ends) { app.draw(now); draws.push(() => {
      const h = w * app.h / app.w, r = (app === phone ? 5.2 : 2.2) * u
      c.globalAlpha = 1; c.save(); c.beginPath(); squircle(c, x * u, y * u, w * u, h * u, r); c.clip(); c.drawImage(app.canvas, x * u, y * u, w * u, h * u); c.restore()
      pen.box(x + w / 2, y + h / 2, w + 2, h + 2, app === phone ? 6.2 : 3.2, 'ink', 0.8)
      if (app === desk) pen.box(x + w / 2, y + h + 3, w + 5, 2.2, 1.1, 'ink', 0.8, true)
    }) }
    const lit: number[] = Array(NODES).fill(0), fly: (() => void)[] = []
    for (const s of script) {
      const f = (t - s.send - 0.1) / (TRIP - 0.2); if (f <= 0 || f >= 1.5) continue
      const [a, b] = (s.mine ? ends : [...ends].reverse()).map(([[x, y, w], app]) => { const r = app.spots[s.i], k = w / app.w; return { x: x + r.x * k, y: y + r.y * k, w: r.w * k, h: r.h * k } }), mid = (r: typeof a): Spot => [r.x + r.w / 2, r.y + r.h / 2]
      const first = near(p, mid(a))[0], homes = near(p, mid(b)).slice(0, 3)
      if (f > 0.9) { const r = ends.find(([, app]) => app === (s.mine ? desk : phone))![0]; waves.push([s.mine ? r[0] : r[0] + r[2], mid(b)[1], (f - 0.9) * (TRIP - 0.2)]) }
      homes.forEach((home, way) => {
        const path = [mid(a), node(p, first), ...between(p, first, home, way), node(p, home), mid(b)], lead = clamp(f * 1.32 - 0.1 - way * 0.04), head = along(path, mix(lead, ease(lead), 0.5)); if (lead > 0.08 && lead < 0.95) heads.push(head)
        for (const i of [first, home]) { const [nx, ny] = node(p, i); lit[i] = Math.max(lit[i], clamp(1.5 - Math.hypot(nx - head[0], ny - head[1]) / 9)) }
        for (const [j, d] of seeds.entries()) {
          const q = clamp(f * 1.32 - d.late * 0.24 - way * 0.04); if (q <= 0 || q >= 1) continue
          const leave = 1 - ease(q, 0, 0.16), land = ease(q, 0.84, 1), clump = (1 - leave) * (1 - land), [x, y] = along(path, mix(q, ease(q), 0.5)), box = leave > land ? a : b, k = Math.max(leave, land), tilt = d.a + now * 1.6, noise = rand(j + Math.floor(now * 5 + j) * 3)
          const px = x + (d.u - 0.5) * box.w * k + Math.cos(tilt) * d.r * 2.4 * clump, py = y + (d.v - 0.5) * box.h * k + Math.sin(tilt) * d.r * 2.4 * clump
          fly.push(() => pen.dot(px, py, clump < 0.4 ? 'blue' : noise > 0.6 ? 'sky' : noise > 0.25 ? 'blue' : 'pale', 0.35 + 0.65 * (clump < 0.4 ? 1 : noise), SIZE * (p.around ? 1.45 : 1.25)))
        }
      })
    }
    field(c, u, p, pen.inks, pen.hand, heads, waves, board?.calm.matches ? 2 : age); for (const d of draws) d()
    for (let i = 0; i < NODES; i++) pen.relay(node(p, i), lit[i], off.has(i) ? 1 : 0, p.big)
    for (const f of fly) f()
    return !held && !board?.calm.matches
  },
})
const words = () => {
  note.textContent = !off.size ? 'This is how messages travel. Press a relay to switch it off.' : off.size < NODES - 1 ? `${off.size === 1 ? 'One relay is' : `${off.size} relays are`} off. Messages take another way.` : 'Only one relay is left, and that’s enough.'
  button.textContent = off.size < NODES - 1 ? 'Switch one off' : 'Switch all on'
}
function flip(i: number) { if (off.has(i)) off.delete(i); else if (off.size < NODES - 1) off.add(i); words(); board.calm.matches ? board.paint() : board.wake() }
const under = (e: MouseEvent) => { const p = plan(), r = canvas.getBoundingClientRect(), k = p.cols / r.width, x = (e.clientX - r.left) * k, y = (e.clientY - r.top) * k; return [...Array(NODES).keys()].find(i => { const [a, b] = node(p, i); return Math.hypot(a - x, b - y) < 6 }) }
canvas.onmousemove = e => { canvas.style.cursor = under(e) === undefined ? '' : 'pointer' }
canvas.onclick = e => { const i = under(e), r = canvas.getBoundingClientRect(), k = plan().cols / r.width; if (i !== undefined) flip(i); if (!held) drops.push([(e.clientX - r.left) * k, (e.clientY - r.top) * k, now]) }
button.onclick = () => { if (off.size >= NODES - 1) { off.clear(); words(); board.wake(); board.paint() } else flip([...Array(NODES).keys()].map(i => i * 4 % NODES).find(i => !off.has(i))!) }
hold.onclick = () => { held = !held; hold.textContent = held ? 'Play' : 'Pause'; board.wake() }; hold.hidden = board.calm.matches
words(); Object.assign(canvas, { seek: (at: number) => { t = at; now = at; board.paint() } })
