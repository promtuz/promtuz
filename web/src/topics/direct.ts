import { ease, mix, type Spot } from '../board/dots'
import { type Case, type Stage } from '../board/kit'

const set = (s: Stage) => { const l = s.at([22, 44], [22, 124]), r = s.at([150, 44], [70, 34]), relay = s.at([86, 16], [20, 62]); return { l, r, relay, le: s.at([33, 44], [32, 104]), re: s.at([139, 44], [60, 54]) } }
const scene = (s: Stage, names = ['You', 'Your friend']) => { const p = set(s); s.who(p.l, names[0]); s.who(p.r, names[1]); return p }
const bridge = (s: Stage, k: number, lit = 0) => { const p = set(s); s.pen.line(p.le, p.relay, 'sky', 0.8 * k); s.pen.line(p.relay, p.re, 'sky', 0.8 * k); s.pen.relay(p.relay, lit, 0, 1.4); s.note('a relay', [p.relay[0], p.relay[1] - 8]) }
const pass = (s: Stage, a: Spot, b: Spot, t: number) => { for (let i = 0; i < 7; i++) { const k = (t + i / 7) % 1; s.pen.box(mix(a[0], b[0], k), mix(a[1], b[1], k), 3, 3, 0.8, 'blue', Math.min(1, Math.sin(k * 3.1416) * 2), true) } }

export const cases: Case[] = [
  {
    name: 'Finding a way',
    steps: [
      { title: 'Start with a relay', text: 'You send a file to a contact. Your devices meet on a relay first, because that nearly always works.', secs: 2.8 },
      { title: 'Swap addresses', text: 'Through the locked chat, each tells the other where it can be reached. Relays can’t read that.', secs: 2.8 },
      { title: 'Knock together', text: 'Routers turn away strangers. If both devices knock at the same moment, each router thinks its own side started it.', secs: 3 },
      { title: 'Straight across', text: 'Now the file goes directly. In the same house, it doesn’t even leave your Wi-Fi.', secs: 3.4 },
    ],
    draw(s, [a, b, c, d]) {
      const p = scene(s), mid: Spot = [(p.le[0] + p.re[0]) / 2, (p.le[1] + p.re[1]) / 2], open = ease(c, 0.6, 0.9); bridge(s, ease(a, 0.2, 0.7) * (1 - ease(d, 0, 0.3) * 0.75), ease(a, 0.5, 0.8) * (1 - ease(d, 0, 0.3)))
      if (b > 0 && b < 1) { const two: [Spot, Spot][] = [[p.le, p.re], [p.re, p.le]]; for (const [f, t] of two) { const q = ease(b, 0.1, 0.5), w = ease(b, 0.5, 0.9); if (q > 0 && q < 1) s.pen.message(mix(f[0], p.relay[0], q), mix(f[1], p.relay[1], q), 1, s.now, 0.5); else if (w > 0 && w < 1) s.pen.message(mix(p.relay[0], t[0], w), mix(p.relay[1], t[1], w), 1, s.now, 0.5) } }
      const gate = ease(c, 0, 0.1) * (1 - ease(d, 0.2, 0.5)); for (const q of [0.3, 0.7]) { const x = mix(p.le[0], p.re[0], q), y = mix(p.le[1], p.re[1], q); s.wall([x, y], 24, gate, open * 5, s.tall) }
      const k = ease(c, 0.15, 0.6); if (c < 1) { s.knock(p.le, mid, k); s.knock(p.re, mid, k) }
      if (d > 0) { s.pen.line(p.le, p.re, 'sky', 0.9 * ease(d, 0, 0.2), ease(d, 0, 0.2)); if (d < 1) pass(s, p.le, p.re, d * 2.2); else pass(s, p.le, p.re, 0.4) }
    },
  },
  {
    name: 'No way through',
    steps: [
      { title: 'Some doors stay shut', text: 'Offices, hotels and some mobile networks don’t let a knock in from either side.', secs: 2.8 },
      { title: 'The relay carries it', text: 'So everything keeps going through the relay. It works the same, only slower.', secs: 3.4 },
      { title: 'Still only noise', text: 'The line runs from your device to theirs, with the relay in the middle passing on what it can’t open.', secs: 3 },
    ],
    draw(s, [a, b, c]) {
      const p = scene(s), at = (q: number): Spot => [mix(p.le[0], p.re[0], q), mix(p.le[1], p.re[1], q)]; bridge(s, 1, ease(b, 0, 0.2)); for (const q of [0.3, 0.7]) s.wall(at(q), 24, 1, 0, s.tall)
      const k = ease(a, 0.2, 0.55), back = ease(a, 0.6, 0.9); s.knock(p.le, at(0.28), k); s.knock(p.re, at(0.72), k); s.knock(at(0.28), p.le, back); s.knock(at(0.72), p.re, back)
      if (b > 0) { const t = (b * 1.6 + c * 1.4) % 1; pass(s, p.le, p.relay, t); pass(s, p.relay, p.re, t) } s.icon('lock', s.at([86, 32], [10, 74]), 'blue', ease(c, 0.1, 0.4), 0.26)
    },
  },
  {
    name: 'Rather not',
    steps: [
      { title: 'They’d see your address', text: 'On a direct line, your contact’s device learns your IP address. That says roughly where you are.', secs: 2.8 },
      { title: 'So it’s your choice', text: 'In Settings on your computer, choose “Always go through a relay”. It then applies to all your devices.', secs: 2.8 },
      { title: 'They see the relay', text: 'Files take a little longer, and your contacts never learn your address.', secs: 3 },
    ],
    draw(s, [a, b, c]) {
      const p = scene(s, ['You', 'Your contact']), off = ease(b, 0.35, 0.6), y = s.at([86, 62], [56, 92]); bridge(s, off, ease(c, 0, 0.2)); s.pen.line(p.le, p.re, 'sky', 0.9 * (1 - off), ease(a, 0, 0.4)); s.note('your address', s.at([112, 38], [66, 74]), ease(a, 0.4, 0.6) * (1 - off), 'red')
      s.icon('eye', s.at([126, 50], [78, 66]), 'red', ease(a, 0.5, 0.7) * (1 - off), 0.15)
      const sw = ease(b, 0, 0.2); if (sw > 0) { s.pen.box(...y, 15, 8.4, 4.2, 'ink', 0.8 * sw); s.pen.box(y[0] - 3.3 + off * 6.6, y[1], 5.6, 5.6, 2.8, off > 0.5 ? 'blue' : 'soft', sw, true); s.note('Always use a relay', [y[0], y[1] + 9], sw) }
      if (c > 0) { const t = (c * 1.5) % 1; pass(s, p.le, p.relay, t); pass(s, p.relay, p.re, t) }
    },
  },
]
