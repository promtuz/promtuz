import { ease, mix, rand, type Spot } from '../board/dots'
import { type Case, type Stage } from '../board/kit'

const pair = (s: Stage): [Spot, Spot] => s.tall ? [[46, 44], [46, 108]] : [[52, 38], [120, 38]]

export const cases: Case[] = [
  {
    name: 'Why two',
    steps: [
      { title: 'The one we trust', text: 'The first lock, X25519, has protected much of the internet for years. Nobody is known to have broken it.', secs: 2.8 },
      { title: 'The one for later', text: 'A large quantum computer could break it one day. The second, ML-KEM, is made to hold against those too.', secs: 3 },
      { title: 'Both or nothing', text: 'The key of a chat is mixed from both. Anyone who wants in has to break the two of them.', secs: 3.4 },
    ],
    draw(s, [a, b, c]) {
      const [l, r] = pair(s), m: Spot = [(l[0] + r[0]) / 2, (l[1] + r[1]) / 2], j = ease(c, 0.15, 0.6), A: Spot = [mix(l[0], m[0] - (s.tall ? 0 : 15), j), mix(l[1], m[1] - (s.tall ? 18 : 0), j)], B: Spot = [mix(r[0], m[0] + (s.tall ? 0 : 15), j), mix(r[1], m[1] + (s.tall ? 18 : 0), j)], z = s.tall ? 0.8 : 0.95
      s.icon('lock', A, 'ink', ease(a, 0.05, 0.4), z); s.icon('lock', B, 'blue', ease(b, 0.1, 0.5), z); s.note('X25519', [l[0], l[1] + 27], ease(a, 0.3, 0.5) * (1 - ease(c, 0, 0.2))); s.note('ML-KEM-768', [r[0], r[1] + 27], ease(b, 0.4, 0.6) * (1 - ease(c, 0, 0.2)), 'blue')
      s.note('one key from both', [m[0], m[1] + (s.tall ? 42 : 30)], ease(c, 0.6, 0.8), 'ink')
    },
  },
  {
    name: 'Saved for later',
    steps: [
      { title: 'Somebody listens', text: 'Someone records your messages today. They’re noise, but noise can be kept.', secs: 2.8 },
      { title: 'They wait', text: 'For years, until a computer exists that opens the first lock.', secs: 2.8 },
      { title: 'And still can’t read', text: 'The second lock was there from the start. That’s why it has to be used now, long before anybody needs it.', secs: 3.4 },
    ],
    draw(s, [a, b, c]) {
      const box = s.at([86, 50], [46, 96]), from: Spot = s.at([-8, 20], [-8, 30]), pass = s.at([180, 20], [100, 30]), years = Math.round(2027 + ease(b, 0.05, 0.9) * 18)
      for (let i = 0; i < 4; i++) { const t = a * 1.5 - i * 0.16; if (t > 0 && t < 1) { const x = mix(from[0], pass[0], t); s.pen.message(x, from[1], 1, s.now + i, 0.6) } const k = ease(a, 0.35 + i * 0.13, 0.6 + i * 0.13); if (k > 0) s.pen.message(box[0] + (i - 1.5) * (s.tall ? 15 : 17), mix(from[1], box[1], k), 1, s.now + i, 0.6, k) }
      const w = s.tall ? 76 : 88, show = ease(a, 0.1, 0.3); s.pen.box(box[0], box[1], w, 20, 4, 'ink', 0.7 * show); s.icon('eye', [box[0], box[1] - 21], 'red', show, 0.2); s.note(String(years), [box[0], box[1] + 17], show, 'ink')
      const la: Spot = [box[0] - 11, box[1] + (s.tall ? 30 : 0)], lb: Spot = [box[0] + 11, la[1]], off = s.tall ? 0 : 58; const A: Spot = [la[0] - off, la[1]], B: Spot = [lb[0] + off, lb[1]], brk = ease(c, 0.15, 0.35), L = ease(b, 0.3, 0.6); s.icon('lock', A, brk > 0.5 ? 'soft' : 'ink', L * (1 - brk * 0.5), 0.42); s.cross(A, brk, 5.5); s.icon('lock', B, 'blue', L, 0.42 ); if (c > 0.45) s.pen.ring(B[0], B[1], 9.5, 12, 'blue', ease(c, 0.45, 0.65), 0.28)
    },
  },
  {
    name: 'A key for each message',
    steps: [
      { title: 'Used once', text: 'Every message gets a key of its own, made from the one before.', secs: 2.8 },
      { title: 'Then thrown away', text: 'Once a message has been opened, its key is gone. You can’t go back from a later key to an earlier one.', secs: 3 },
      { title: 'A stolen key opens little', text: 'Someone who takes a key from your phone today can’t use it on messages they recorded last week.', secs: 3.4 },
    ],
    draw(s, [a, b, c]) {
      const n = s.tall ? 4 : 6, at = (i: number): Spot => s.tall ? [46, 22 + i * 36] : [18 + i * 27.2, 34], k = (i: number) => ease(a, i * 0.11, i * 0.11 + 0.3), used = (i: number) => i < n - 2 ? ease(b, i * 0.16, i * 0.16 + 0.35) : 0
      for (let i = 0; i < n; i++) { const [x, y] = at(i), key: Spot = s.tall ? [x - 20, y] : [x, y + 19]; s.pen.message(s.tall ? x + 16 : x, y, 1 - used(i), s.now + i, 0.85, k(i)); s.icon('key', key, i === n - 2 && c > 0.1 ? 'red' : 'blue', k(i) * (1 - used(i)), 0.24); const u = used(i); if (u > 0 && u < 1) for (let d = 0; d < 9; d++) s.pen.dot(key[0] + (rand(d + i) - 0.5) * 16 * u * 1.6, key[1] + (rand(d + i + 7) - 0.5) * 7 + u * 6, 'sky', 1 - u, 0.4); if (i < n - 1) { const q = at(i + 1), t = ease(a, i * 0.11 + 0.15, i * 0.11 + 0.35); s.pen.line(s.tall ? [key[0], key[1] + 5] : [key[0] + 8, key[1]], s.tall ? [q[0] - 20, q[1] - 4] : [q[0] - 8, q[1] + 19], 'soft', 0.8 * t, t) } }
      const [sx, sy] = at(n - 2), t = ease(c, 0.3, 0.8); if (c > 0) for (let i = n - 3; i >= 0; i--) { const [x, y] = at(i), q = ease(t, (n - 3 - i) * 0.2, (n - 3 - i) * 0.2 + 0.35); s.cross(s.tall ? [x - 20, y] : [x, y + 19], q, 2.6) } s.note('stolen', s.tall ? [sx - 20, sy + 8] : [sx, sy + 27], ease(c, 0.05, 0.2), 'red')
    },
  },
]
