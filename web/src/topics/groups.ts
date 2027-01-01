import { ease, mix, type Spot } from '../board/dots'
import { type Case, type Stage } from '../board/kit'

const names = ['You', 'Maya', 'Leo', 'Ana', 'Sam', 'Ines']
const beside = (s: Stage, i: number, k = 13): Spot => { const [x, y] = s.six(i), [cx, cy] = s.plan.ring, d = Math.hypot(cx - x, cy - y); return [x + (cx - x) / d * k, y + (cy - y) / d * k] }
const ring = (s: Stage, on: (i: number) => number = () => 1) => names.forEach((n, i) => s.face(s.six(i), n, on(i)))
/** The old key of a group is drawn pale, the new one blue. */
const keys = (s: Stage, turn: (i: number) => number, has: (i: number) => number = () => 1, out: Spot = [0, 0]) => names.forEach((_, i) => { const t = turn(i); const q = s.six(i), x = q[0] + (i === 2 ? out[0] : 0), y = q[1] + (i === 2 ? out[1] : 0); s.icon('key', [x, y - 9.5], 'soft', 0.7 * (1 - t) * has(i), 0.19); s.icon('key', [x, y - 9.5], 'blue', t * has(i), 0.19) })
const mid = (s: Stage): Spot => s.plan.ring

export const cases: Case[] = [
  {
    name: 'A message to everyone',
    steps: [
      { title: 'Locked once', text: 'Everyone in the group holds the same key. You write something, and your phone locks it a single time.', secs: 2.8 },
      { title: 'Sent once', text: 'It goes up one time, with a list of who it’s for. That’s easy on your data, even in a large group.', secs: 2.8 },
      { title: 'Opened by each', text: 'The relays take it to every member, and each of them opens it on their own device.', secs: 3.4 },
    ],
    draw(s, [a, b, c]) {
      const m = mid(s), from = beside(s, 0, 17), go = ease(b, 0.1, 0.8)
      ring(s, () => 1); s.pen.relay(m, ease(b, 0.75, 0.9) * (1 - ease(c, 0.3, 0.5)), 0, 1.7); s.note('a relay', [m[0], m[1] + 10], ease(b, 0, 0.3))
      if (go <= 0) s.pen.message(...from, ease(a, 0.45, 0.9), s.now, 0.75, ease(a, 0.1, 0.3)); else s.fly(from, m, go, 0.7)
      names.slice(1).forEach((_, k) => { const i = k + 1, to = beside(s, i, 14); s.fly(m, to, ease(c, 0.05 + k * 0.04, 0.5 + k * 0.04), 0.55); const t = ease(c, 0.5 + k * 0.04, 0.55 + k * 0.04); if (t > 0) s.pen.message(...to, 1 - ease(c, 0.62 + k * 0.05, 0.78 + k * 0.05), s.now, 0.6, t) })
    },
  },
  {
    name: 'Someone joins',
    steps: [
      { title: 'They’re added', text: 'By default any member can add someone. Their device gets an invitation that only it can open.', secs: 2.8 },
      { title: 'Everyone gets a new key', text: 'The group changes its key at that moment, for the people who were there and for the new one.', secs: 3 },
      { title: 'They start from here', text: 'They read what’s written from now on. Nobody can hand them the older messages through the group.', secs: 3.2 },
    ],
    draw(s, [a, b, c]) {
      const inn = ease(a, 0.35, 0.8), home = s.six(1), out: Spot = s.tall ? [86, 8] : [home[0] + 22, home[1] - 8]
      names.forEach((n, i) => { if (i !== 1) s.face(s.six(i), n); else s.face([mix(out[0], home[0], inn), mix(out[1], home[1], inn)], n, inn, ease(a, 0, 0.2)) })
      keys(s, i => ease(b, 0.25 + i * 0.07, 0.45 + i * 0.07), i => i === 1 ? ease(b, 0.3, 0.45) : 1)
      const m = mid(s), y = (k: number) => m[1] - 12 + k * 8; for (let k = 0; k < 4; k++) { const fresh = k > 1, t = fresh ? ease(c, 0.1 + k * 0.1, 0.3 + k * 0.1) : 1; s.pen.box(m[0] + (k % 2 ? 4 : -4), y(k), 22 - k * 2, 5, 2.4, fresh ? 'blue' : 'soft', fresh ? t : 0.35, true) }
      const l = ease(c, 0, 0.15); if (l > 0) for (let x = -19; x <= 19; x += 1.3) s.pen.dot(m[0] + x, m[1], 'ink', 0.7 * l, 0.22); s.note('Maya starts here', [m[0], m[1] + 20], l)
    },
  },
  {
    name: 'Someone is removed',
    steps: [
      { title: 'An admin decides', text: 'Only admins can remove people, and only an owner can remove another owner. Anyone can leave by themself.', secs: 2.8 },
      { title: 'The key changes', text: 'Everyone who stays gets a new one. The person who was removed doesn’t.', secs: 3 },
      { title: 'The door is closed', text: 'They can’t open anything written after that. What they’ve already read stays on their device.', secs: 3.4 },
    ],
    draw(s, [a, b, c]) {
      const gone = ease(a, 0.5, 0.9), home = s.six(2), out: Spot = s.tall ? [home[0], home[1] + 3] : [home[0] + 15, home[1] + 3], at: Spot = [mix(home[0], out[0], gone), mix(home[1], out[1], gone)]
      names.forEach((n, i) => i === 2 ? s.face(at, n, 1 - gone, 1 - gone * 0.35) : s.face(s.six(i), n)); keys(s, i => i === 2 ? 0 : ease(b, 0.15 + i * 0.08, 0.35 + i * 0.08), () => 1, [at[0] - home[0], at[1] - home[1]])
      const m = mid(s), t = ease(c, 0.1, 0.2); if (t > 0) { s.pen.message(...m, 1, s.now, 0.8, t); names.forEach((_, i) => { if (i !== 2 && i !== 0) s.fly(m, beside(s, i, 14), ease(c, 0.25 + i * 0.03, 0.7 + i * 0.03), 0.45) }); const stop: Spot = beside(s, 2, 14), g = ease(c, 0.25, 0.6); s.fly(m, stop, g, 0.45); if (g >= 1) { s.pen.message(...stop, 1, s.now, 0.45, 0.8); s.cross(stop, ease(c, 0.62, 0.75), 3) } }
    },
  },
  {
    name: 'Two changes at once',
    steps: [
      { title: 'Nobody’s in charge', text: 'There’s no server that decides what happened first. So two admins can change the group in the same second.', secs: 3 },
      { title: 'The same rule for all', text: 'Every device compares the two changes in the same way, so they all pick the same winner without asking anyone.', secs: 3.4 },
      { title: 'Back to one', text: 'The group carries on with that one. If the other change still makes sense, it can be made again on top.', secs: 3 },
    ],
    draw(s, [a, b, c]) {
      const m = mid(s), L: Spot = s.tall ? [m[0], m[1] - 13] : [m[0] - 15, m[1]], R: Spot = s.tall ? [m[0], m[1] + 13] : [m[0] + 15, m[1]], i1 = s.tall ? 0 : 5, i2 = s.tall ? 3 : 2, join = ease(b, 0.6, 0.9)
      const side = (i: number) => s.tall ? [5, 0, 1].includes(i) : [0, 4, 5].includes(i)
      names.forEach((n, i) => { const on = Math.max(side(i) ? 1 : ease(b, 0.55 + i * 0.05, 0.75 + i * 0.05), 0); s.face(s.six(i), n, 1, 1, on > 0.5 || a < 0.5 ? 'sky' : 'soft') })
      const first: Spot = [mix(beside(s, i1)[0], L[0], ease(a, 0.2, 0.6)), mix(beside(s, i1)[1], L[1], ease(a, 0.2, 0.6))], second: Spot = [mix(beside(s, i2)[0], R[0], ease(a, 0.25, 0.65)), mix(beside(s, i2)[1], R[1], ease(a, 0.25, 0.65))]
      const won: Spot = [mix(first[0], m[0], join), mix(first[1], m[1], join)], show = ease(a, 0.1, 0.25); s.pen.box(...won, 17, 9, 3, 'blue', show, true); s.pen.box(...second, 17, 9, 3, 'soft', 0.6 * show * (1 - join), true)
      if (b > 0 && join < 1) { const q = ease(b, 0.1, 0.5); s.pen.line(L, R, 'ink', 0.8 * (1 - join), q); s.note('the same rule', [m[0], s.tall ? m[1] : m[1] + 12], q * (1 - join), 'ink') }
      const all = ease(c, 0, 0.4); names.forEach((_, i) => s.pen.line(m, beside(s, i, 8), 'sky', 0.8 * all, all))
    },
  },
]
