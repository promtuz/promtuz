import { ease, mix, rand, type Spot } from '../board/dots'
import { type Case, type Stage } from '../board/kit'

const chest = (s: Stage, [x, y]: Spot, alpha: number, lit = 0) => { s.pen.box(x, y, 34, 26, 5, 'ink', 0.85 * alpha); for (let i = 0; i < 7; i++) for (let j = 0; j < 5; j++) { const v = rand(i * 7 + j * 3 + Math.floor(s.now * 2 + rand(i + j * 9) * 7)); s.pen.box(x - 12 + i * 4, y - 8 + j * 4, 2.6, 2.6, 0.7, v > 0.6 ? 'blue' : 'sky', alpha * lit * (0.3 + 0.7 * v), true) } }

export const cases: Case[] = [
  {
    name: 'Making one',
    steps: [
      { title: 'Gathered', text: 'Your contacts, chats, settings and smaller pictures are put together on your device.', secs: 2.8 },
      { title: 'Locked with your key', text: 'They’re locked with a key made from your account’s. Nobody else has one that fits.', secs: 2.8 },
      { title: 'Put somewhere safe', text: 'Android takes it along in your phone’s own Google backup. On a computer you pick the folder, such as iCloud Drive.', secs: 3.2 },
    ],
    draw(s, [a, b, c]) {
      const p = s.at([30, 41], [46, 30]), m: Spot = s.at([86, 41], [46, 84]), out: Spot = s.at([146, 41], [46, 134]), go = ease(c, 0.1, 0.6), at: Spot = [mix(m[0], out[0], go), mix(m[1], out[1], go)]; s.who(p, 'You')
      const things: [number, number][] = [[10, 4], [7, 7], [13, 4], [6, 6], [9, 4], [7, 7], [12, 4], [6, 6], [10, 4]]; things.forEach(([w, h], i) => { const t = ease(a, i * 0.06, i * 0.06 + 0.42), x = m[0] - 10 + (i % 3) * 10, y = m[1] - 7.5 + Math.floor(i / 3) * 7.5, q = ease(b, 0.25, 0.6); if (t > 0) s.pen.box(mix(p[0], x, t), mix(p[1], y, t) - Math.sin(t * 3.14) * 5, Math.min(w, 8.5), h, 1.8, i % 2 ? 'sky' : 'soft', (1 - q) * 0.9, true) })
      chest(s, at, ease(a, 0.5, 0.9), ease(b, 0.3, 0.7)); s.icon('key', [m[0], m[1] - 21], 'blue', ease(b, 0, 0.2) * (1 - ease(c, 0, 0.1)), 0.3); s.note('in your own storage', [out[0], out[1] + 19], ease(c, 0.55, 0.75))
    },
  },
  {
    name: 'Coming back',
    steps: [
      { title: 'A new phone', text: 'Install the app, and type your 24 words. They’re the key to the backup too.', secs: 2.8 },
      { title: 'It opens', text: 'Your contacts and chats are back as they were when the copy was made.', secs: 3 },
      { title: 'Groups take a moment', text: 'A backup holds no keys of your groups. So a member’s device has to let you back in, which happens by itself.', secs: 3.4 },
    ],
    draw(s, [a, b, c]) {
      const box: Spot = s.at([28, 41], [46, 24]), p = s.at([92, 41], [46, 80]), g: Spot = s.at([146, 41], [46, 132]); chest(s, box, 1, 1 - ease(b, 0.2, 0.7) * 0.8); s.note('your backup', [box[0], box[1] + 19]); s.who(p, 'Your new phone', ease(a, 0.5, 0.8))
      const e: Spot = s.at([60, 41], [70, 52]); for (let i = 0; i < 24; i++) { const t = ease(a, 0.35 + i * 0.012, 0.7 + i * 0.012), x = e[0] - 8 + (i % 4) * 5, y = e[1] - 24 + Math.floor(i / 4) * 4; if (t < 1) s.pen.box(mix(x, p[0], t), mix(y, p[1] + 7, t), 3.6, 1.5, 0.7, 'sky', ease(a, 0, 0.2) * (1 - t * 0.5), true) } s.icon('key', [p[0], p[1] + 7], 'blue', ease(a, 0.8, 1) * (1 - ease(b, 0.3, 0.5)), 0.26)
      for (let i = 0; i < 10; i++) { const q = s.move(box, [p[0], p[1] + 6], ease(b, 0.1 + i * 0.05, 0.45 + i * 0.05)); if (q) s.pen.box(...q, 7, 4, 1.8, i % 2 ? 'sky' : 'blue', 1, true) }
      if (c > 0) { const t = ease(c, 0, 0.2); for (const [i, [dx, dy]] of ([[0, -15], [-11, 8], [11, 8]] as Spot[]).entries()) s.face([g[0] + dx, g[1] + (s.tall ? dy * 0.75 : dy)], '', 1, t * (i < 3 ? 1 : 0)); s.note('a group', [g[0], g[1] + (s.tall ? 21 : 26)], t); const from: Spot = s.tall ? [p[0] + 14, p[1] + 14] : [p[0] + 12, p[1]], to: Spot = s.tall ? [g[0], g[1] - 18] : [g[0] - 19, g[1] + 6]; s.knock(from, to, ease(c, 0.2, 0.5)); const k = ease(c, 0.55, 0.85); if (k > 0) s.icon('key', [mix(to[0], p[0], k), mix(to[1], p[1] + 7, k)], 'blue', 1, 0.22) }
    },
  },
  {
    name: 'Someone finds it',
    steps: [
      { title: 'It’s a file', text: 'It sits in a cloud, and clouds can be searched, hacked, or asked for by a court.', secs: 2.8 },
      { title: 'They see noise', text: 'Without your words it’s noise. We couldn’t open it either, and we don’t have a copy.', secs: 3 },
      { title: 'Two locks deep', text: 'Your locked and hidden chats are in there under their own codes. Even your words don’t open those.', secs: 3.2 },
    ],
    draw(s, [a, b, c]) {
      const m: Spot = s.at([86, 42], [46, 76]), look = ease(a, 0.3, 0.6); chest(s, m, 1, 1); s.icon('eye', [m[0], m[1] - 25], 'red', look * (1 - ease(c, 0, 0.3)), 0.28); for (const k of [-10, 0, 10]) s.pen.line([m[0], m[1] - 20], [m[0] + k, m[1] - 11], 'red', 0.7 * look * (1 - ease(c, 0, 0.3)), ease(a, 0.5, 0.8))
      const tries: Spot[] = [[-34, 2], [34, 2]]; tries.forEach(([dx, dy], i) => { const q = ease(b, 0.05 + i * 0.35, 0.3 + i * 0.35), x = m[0] + dx * (s.tall ? 0.9 : 1.1), y = m[1] + dy + (s.tall ? 27 : 0); s.icon('key', [x, y], 'soft', q * 0.8 * (1 - ease(c, 0, 0.2)), 0.26); s.cross([x, y], ease(b, 0.3 + i * 0.35, 0.42 + i * 0.35) * (1 - ease(c, 0, 0.2)), 3.4) })
      const t = ease(c, 0.25, 0.6); if (t > 0) { s.pen.hole(...m, 17, 17, t); s.pen.box(m[0], m[1], 15, 15, 3.6, 'ink', 0.85 * t); s.icon('lock', m, 'blue', t, 0.24) } s.note('a hidden chat', [m[0], m[1] + 20], ease(c, 0.5, 0.7))
    },
  },
]
