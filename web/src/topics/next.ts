import { ease, mix, type Spot } from '../board/dots'
import { type Case } from '../board/kit'

export const cases: Case[] = [
  {
    name: 'Calls',
    steps: [
      { title: 'What’s there', text: 'The part that carries voice and video between two people is written.', secs: 2.8 },
      { title: 'What isn’t', text: 'There’s no call button in the app yet, and it hasn’t been tested enough on real networks.', secs: 2.8 },
      { title: 'How it will work', text: 'Straight between the two devices where that’s possible, and through a relay where it isn’t. Locked either way.', secs: 3.6 },
    ],
    draw(s, [a, b, c]) {
      const l = s.at([24, 41], [24, 124]), r = s.at([148, 41], [68, 34]), mid = s.at([86, 20], [20, 66]), p: Spot = s.tall ? [32, 104] : [36, 41], q: Spot = s.tall ? [60, 54] : [136, 41]
      s.who(l, 'You'); s.who(r, 'Your friend'); const way = ease(c, 0.5, 0.65)
      for (let i = 0; i < 46; i++) { const t = i / 45, n = Math.sin(t * 22 - s.now * 7) * Math.sin(t * 9 + s.now * 2.3) * Math.sin(t * Math.PI) * 6.5 * ease(a, 0.1, 0.5) * (1 - 0.85 * ease(b, 0, 0.2) * (1 - ease(c, 0, 0.2))); const u = Math.sin(t * Math.PI) * way, x = mix(mix(p[0], q[0], t), mid[0], u * 0.75), y = mix(mix(p[1], q[1], t), mid[1] + (s.tall ? 0 : 6), u * 0.75); for (const k of [-1, 0, 1]) s.pen.dot(x + (s.tall ? n * k : 0), y + (s.tall ? 0 : n * k), k ? 'sky' : 'blue', k ? 0.8 : 1, 0.36) }
      s.pen.relay(mid, way, 0, 1.3 * ease(c, 0.3, 0.5)); s.note('not in the app yet', s.at([86, 62], [24, 74]), ease(b, 0.1, 0.3) * (1 - ease(c, 0, 0.2)))
    },
  },
  {
    name: 'An open network',
    steps: [
      { title: 'Today', text: 'Anyone can run a relay, but it only joins once we’ve signed its certificate.', secs: 2.6 },
      { title: 'Why it’s like that', text: 'Without a gate, one person could start a thousand relays and sit in the middle of everything.', secs: 3.2 },
      { title: 'What we want', text: 'A network that can protect itself and doesn’t need our signature. How to do that isn’t settled.', secs: 3.4 },
    ],
    draw(s, [a, b, c]) {
      const [x, y] = s.plan.ring, R = s.plan.round + 9; s.net(Object.fromEntries([...Array(11).keys()].map(i => [i, ease(c, 0.3 + i * 0.04, 0.5 + i * 0.04)])))
      const gate = 1 - ease(c, 0, 0.35); s.pen.ring(x, y, R, R, 'red', 0.8 * ease(a, 0.2, 0.6) * gate, 0.28, 1.1)
      for (let i = 0; i < 16; i++) { const g = i / 16 * 6.283 + 0.3, t = ease(b, 0.05 + (i % 5) * 0.06, 0.5 + (i % 5) * 0.06), far = mix(R + 26, R + 6, t), px = x + Math.cos(g) * far * (s.tall ? 0.96 : 1.35), py = y + Math.sin(g) * far * (s.tall ? 1.3 : 0.8); if (t > 0 && Math.hypot(px - x, py - y) > R + 4 && py > 4 && py < s.plan.rows - 4 && px > 4 && px < s.plan.cols - 4) s.pen.relay([px, py], 0, 0, 0.8 * t * gate) }
      s.note('our signature', [x, y], ease(a, 0.4, 0.7) * gate)
    },
  },
  {
    name: 'iPhone and web',
    steps: [
      { title: 'Android and computers first', text: 'Today there are apps for Android, Mac, Windows and Linux.', secs: 2.6 },
      { title: 'Then the iPhone', text: 'We’ve tried it, and it can work. It’s on hold until the desktop app is finished.', secs: 2.8 },
      { title: 'And the browser', text: 'A first test sent messages from a browser tab. It’s on hold too.', secs: 2.8 },
    ],
    draw(s, [a, b, c]) {
      const wide = !s.tall, at: Spot[] = wide ? [[22, 38], [66, 41], [108, 38], [145, 38]] : [[13, 34], [61, 38], [24, 108], [66, 108]]
      s.who(at[0], 'Android', 1, ease(a, 0, 0.3)); s.desk(at[1], 'Computers', ease(a, 0.25, 0.55))
      const ghost = 0.28 + 0.5 * ease(b, 0.1, 0.5); s.pen.box(...at[2], 21, 37, 5.5, 'blue', ghost * ease(b, 0, 0.3)); s.pen.box(at[2][0], at[2][1] - 14.6, 6, 1.8, 0.9, 'blue', ghost * ease(b, 0, 0.3), true); s.note('iPhone', [at[2][0], at[2][1] + 23], ease(b, 0, 0.3))
      const w = ease(c, 0, 0.3); s.pen.box(at[3][0], at[3][1], 36, 27, 3.4, 'blue', 0.75 * w); s.pen.box(at[3][0], at[3][1] - 8.6, 35, 0.5, 0, 'blue', 0.6 * w, true); for (let i = 0; i < 3; i++) s.pen.box(at[3][0] - 14 + i * 2.8, at[3][1] - 11, 1.4, 1.4, 0.7, 'blue', w, true); s.note('Browser', [at[3][0], at[3][1] + 19], w)
      const d: Spot[] = [at[2], [at[3][0], at[3][1] + 2]]; d.forEach((q, i) => { const k = [b, c][i]; if (k > 0) s.pen.message(...q, 0.5 + 0.5 * Math.sin(s.now * 1.4 + i), s.now, 0.9, ease(k, 0.3, 0.6) * 0.8) })
    },
  },
]
