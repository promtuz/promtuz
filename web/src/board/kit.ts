import { ease, mix, rand, type Ink, type Pen, type Spot } from './dots'
import { key, lock, watch } from './shapes'

export type Step = { title: string; text: string; secs: number }
export type Case = { name: string; steps: Step[]; draw: (s: Stage, t: number[]) => void; touch?: Touch }
/** Things to switch off while the second step waits. */
export type Touch = { keys: number[]; names: string[]; go: string; at: (s: Stage, key: number) => Spot[]; status: (off: number) => string }
/** Where things stand, in a wide and in a tall board. */
export type Plan = { cols: number; rows: number; you: Spot; them: Spot; ring: Spot; round: number; turn: number; wake: Spot }
export const plans: Record<'wide' | 'tall', Plan> = {
  wide: { cols: 172, rows: 82, you: [20, 41], them: [152, 41], ring: [86, 41], round: 29, turn: 0, wake: [127, 12] },
  tall: { cols: 92, rows: 158, you: [20, 130], them: [74, 22], ring: [46, 80], round: 25, turn: -Math.PI / 2, wake: [26, 20] },
}
const ICONS = { key: [62, 26, key], lock: [30, 44, lock], eye: [64, 46, watch] } as const
const NODES = 11
export const HOMES = [NODES - 1, 0, 1], MINE = 5
const at = (p: Plan, i: number): Spot => { const a = p.turn + (i + (p.turn ? 0.35 : 0.2)) / NODES * Math.PI * 2; return [p.ring[0] + Math.cos(a) * p.round, p.ring[1] + Math.sin(a) * p.round] }

export class Stage {
  off = new Set<number>()
  constructor(readonly pen: Pen, public plan: Plan, public now = 0) {}
  get tall() { return this.plan === plans.tall }
  /** One of two spots, for a wide and a tall board. */
  at(wide: Spot, tall: Spot) { return this.tall ? tall : wide }
  who(at: Spot, name: string, on = 1, alpha = 1) { if (alpha <= 0.01) return; this.pen.dim = alpha; this.pen.phone(...at, on); this.pen.dim = 1; this.pen.say(name, at[0], at[1] + 23, 'soft', alpha) }
  desk(at: Spot, name: string, alpha = 1) { if (alpha <= 0.01) return; this.pen.dim = alpha; this.pen.laptop(...at); this.pen.dim = 1; this.pen.say(name, at[0], at[1] + 19.5, 'soft', alpha) }
  note(text: string, [x, y]: Spot, alpha = 1, ink: Ink = 'soft') { this.pen.say(text, x, y, ink, alpha) }
  icon(name: 'key' | 'lock' | 'eye', [x, y]: Spot, ink: Ink = 'blue', alpha = 1, scale = 0.3) { const [w, h, inside] = ICONS[name]; this.pen.shape(`${name}${scale}`, w * scale, h * scale, (a, b) => inside(a / scale, b / scale), x, y, ink, alpha) }
  /** A file in sixteen pieces. `has` is how much of each is there. */
  file([x, y]: Spot, has: (i: number) => number, size = 4.4, ink: Ink = 'blue') { for (let i = 0; i < 16; i++) { const [a, b] = this.piece([x, y], i, size), k = has(i); this.pen.box(a, b, size * 0.8, size * 0.8, size * 0.2, 'faint', 0.55 * (1 - k)); this.pen.box(a, b, size * 0.8, size * 0.8, size * 0.2, ink, k, true) } }
  piece([x, y]: Spot, i: number, size = 4.4): Spot { return [x + (i % 4 - 1.5) * size, y + (Math.floor(i / 4) - 1.5) * size] }
  /** One thing moving from one spot to another: gives where it is, or nothing before and after. */
  move(a: Spot, b: Spot, t: number, bend = 3): Spot | undefined { return t <= 0 || t >= 1 ? undefined : [mix(a[0], b[0], t), mix(a[1], b[1], t) - Math.sin(t * Math.PI) * bend] }
  wall([x, y]: Spot, long: number, alpha = 1, gap = 0, flat = false) { for (let k = -long / 2; k <= long / 2; k += 0.6) for (const q of [0, 0.6, 1.2]) if (Math.abs(k) >= gap) this.pen.dot(x + (flat ? k : q), y + (flat ? q : k), 'red', 0.85 * alpha) }
  cross([x, y]: Spot, alpha = 1, size = 3, ink: Ink = 'red') { for (let i = -1; i <= 1.001; i += 0.4 / size) { this.pen.dot(x + i * size, y + i * size, ink, alpha, 0.34); this.pen.dot(x + i * size, y - i * size, ink, alpha, 0.34) } }
  tick([x, y]: Spot, t = 1, ink: Ink = 'blue') { const n = 20; for (let i = 0; i < n * t; i++) { const k = i / n * 9, [a, b] = k < 3 ? [k - 4, k - 0.5] : [k - 4, 5.5 - k]; this.pen.dot(x + a * 0.8, y + b * 0.8, ink, 1, 0.36) } }
  /** Someone, as a small picture of a person. */
  face([x, y]: Spot, name = '', on = 1, alpha = 1, ink: Ink = 'sky') { const { pen } = this; pen.box(x, y, 12, 12, 4, 'ink', 0.85 * alpha); pen.box(x, y - 1.8, 3.6, 3.6, 1.8, ink, (0.25 + 0.75 * on) * alpha, true); pen.box(x, y + 2.7, 6.4, 2.6, 1.3, ink, (0.25 + 0.75 * on) * alpha, true); if (name) pen.say(name, x, y + 10.5, 'soft', alpha) }
  /** Six people in a circle. */
  six(i: number, r = this.tall ? 31 : 29): Spot { const a = (i / 6) * 6.283 - 2.094, [x, y] = this.plan.ring; return [x + Math.cos(a) * r * (this.tall ? 1 : 1.5), y + Math.sin(a) * r * (this.tall ? 1.35 : 1)] }
  /** A code to scan. */
  code([x, y]: Spot, alpha = 1, size = 15) {
    if (alpha <= 0.01) return
    const { pen } = this, u = size / 11; pen.hole(x, y, size + 3, size + 3, alpha)
    for (const [a, b] of [[-4, -4], [4, -4], [-4, 4]]) { pen.box(x + a * u, y + b * u, u * 2.9, u * 2.9, 0.9, 'ink', alpha); pen.box(x + a * u, y + b * u, u, u, 0.4, 'blue', alpha, true) }
    for (let i = 0; i < 11; i++) for (let j = 0; j < 11; j++) if (!((i < 4 && (j < 4 || j > 6)) || (i > 6 && j < 4)) && rand(i * 13 + j * 7 + 2) > 0.5) pen.box(x + (i - 5) * u, y + (j - 5) * u, u * 0.72, u * 0.72, 0.3, 'blue', alpha, true)
  }
  /** A name tag with a few lines on it, such as what a relay writes down. */
  card([x, y]: Spot, lines: string[], alpha = 1, w = 44, shown: (i: number) => number = () => 1) { if (alpha <= 0.01) return; const h = lines.length * 5.2 + 5; this.pen.box(x, y, w, h, 3, 'ink', 0.7 * alpha); lines.forEach((l, i) => this.pen.say(l, x, y + (i - (lines.length - 1) / 2) * 5.2, i ? 'soft' : 'ink', alpha * shown(i))) }
  node(i: number) { return at(this.plan, i) }
  slot(who: Spot): Spot { return [who[0] + (who === this.plan.you ? 2.5 : -2.5), who[1] + 7.5] }
  beside(i: number): Spot { const [x, y] = this.node(i), [cx, cy] = this.plan.ring, d = Math.hypot(x - cx, y - cy); return [x - (x - cx) / d * 9, y - (y - cy) / d * 9] }
  /** The network and both phones. `busy` lights relays by number. */
  base(awake: number, busy: Record<number, number> = {}, youOn = 1) {
    const { pen, plan } = this, wide = plan.turn === 0
    pen.phone(...plan.you, youOn); pen.phone(...plan.them, awake)
    pen.say('You', plan.you[0], plan.you[1] + 23, 'soft'); pen.say(awake > 0.5 ? 'Your friend' : 'Your friend, asleep', plan.them[0], plan.them[1] + 23, 'soft')
    this.net(busy)
    if (awake < 0.5) for (const k of [0, 1, 2]) { const u = (this.now * 0.35 + k / 3) % 1; pen.say('z', plan.them[0] + 12 + u * 4 * (wide ? 1 : 0.6), plan.them[1] - 15 - u * 7, 'soft', Math.sin(u * Math.PI), 2.4 + u * 2) }
  }
  net(busy: Record<number, number> = {}, skip = -1) { const { pen, plan } = this; pen.ring(...plan.ring, plan.round, plan.round, 'faint'); for (let i = 0; i < NODES; i++) if (i !== skip) pen.relay(this.node(i), busy[i] ?? 0, this.off.has(i) ? 1 : 0) }
  /** A small knock: a dot with a tail. */
  knock(a: Spot, b: Spot, t: number, ink: Ink = 'blue') { if (t > 0 && t < 1) for (let i = 0; i < 6; i++) { const k = t - i * 0.05; if (k > 0) this.pen.dot(mix(a[0], b[0], k), mix(a[1], b[1], k), ink, 1 - i * 0.16, 0.75 - i * 0.09) } }
  /** A server with a name under it. */
  server([x, y]: Spot, name: string, alpha = 1, lit = 0) { this.pen.box(x, y, 11, 11, 3, 'ink', 0.85 * alpha); if (lit > 0) this.pen.box(x, y, 7, 7, 1.8, 'blue', lit * alpha, true); else this.pen.box(x, y, 2, 2, 0.7, 'soft', alpha, true); this.pen.say(name, x, y + 10, 'soft', alpha) }
  /** A locked message on its way from one spot to another. */
  fly(a: Spot, b: Spot, t: number, scale = 0.62, alpha = 1) {
    if (t <= 0 || t >= 1) return
    this.pen.line(a, b, 'sky', 0.7 * Math.sin(t * Math.PI), 1)
    const bend = Math.sin(t * Math.PI) * 2.5
    this.pen.message(mix(a[0], b[0], t), mix(a[1], b[1], t) - bend, 1, this.now, scale, alpha)
  }
  copies(shown: (i: number) => number) { for (const i of HOMES) { const a = shown(i); if (a > 0) this.pen.message(...this.beside(i), 1, this.now, 0.5, a * (this.off.has(i) ? 0.25 : 1)) } }
  /** Written and locked on your phone, then over to your relay. */
  leave(lock: number, go: number) {
    const { pen, plan } = this, from = this.slot(plan.you)
    if (go <= 0) pen.message(...from, lock, this.now, 1)
    else { pen.message(...from, 0, this.now, 1, 1); this.fly(from, this.node(MINE), go, mix(0.95, 0.62, Math.min(1, go * 3))) }
  }
  arrive(t: number) { if (t > 0) this.pen.message(...this.slot(this.plan.them), 1 - t, this.now, mix(0.62, 1, Math.min(1, t * 2))) }
  split(t: number) { for (const [k, i] of HOMES.entries()) this.fly(this.node(MINE), this.beside(i), ease(t, k * 0.08, 0.8 + k * 0.08), 0.5) }
  key(alpha: number, name = 'their key') { const { ring, round, turn } = this.plan, a = turn + (turn ? 0.35 : 0.2) / NODES * Math.PI * 2, out = round + 7, x = ring[0] + Math.cos(a) * out, y = ring[1] + Math.sin(a) * out; this.pen.box(x, y, 3, 3, 1, 'blue', alpha, true); this.pen.say(name, x - (turn ? 10 : 0), y + (turn ? 0 : 5), 'blue', alpha) }
}
