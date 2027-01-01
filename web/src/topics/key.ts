import { ease, mix, rand, type Spot } from '../board/dots'
import { type Case, type Stage } from '../board/kit'

const scatter = (s: Stage, [x, y]: Spot, t: number, scale = 0.62) => { const w = 62 * scale, h = 26 * scale; for (let i = 0; i < 46; i++) { const a = rand(i + 1) * 6.283 + s.now * 0.3, r = 14 + rand(i + 50) * 22, k = ease(t, rand(i) * 0.3, 0.7 + rand(i) * 0.3), tx = x + (rand(i + 9) - 0.5) * w * 0.7, ty = y + (rand(i + 19) - 0.5) * h * 0.25; s.pen.dot(mix(x + Math.cos(a) * r, tx, k), mix(y + Math.sin(a) * r * 0.8, ty, k), i % 3 ? 'sky' : 'blue', 0.9 * (1 - ease(t, 0.75, 1)), 0.42) } }
const words = (s: Stage, [x, y]: Spot, t: number, out = 0) => { const cols = s.tall ? 4 : 6, rows = 24 / cols; for (let i = 0; i < 24; i++) { const k = ease(t, i * 0.025, i * 0.025 + 0.3) * (1 - out), len = 6 + Math.round(rand(i + 30) * 5), px = x + (i % cols - (cols - 1) / 2) * 15.5, py = y + (Math.floor(i / cols) - (rows - 1) / 2) * 7.5; s.pen.box(px, py, 13, 5, 2, 'faint', 0.8 * k); s.pen.box(px, py, len, 1.5, 0.7, 'ink', 0.8 * k, true) } }

export const cases: Case[] = [
  {
    name: 'A new account',
    steps: [
      { title: 'Your device rolls the dice', text: 'It picks a random number, so large that nobody will ever pick the same one. That number is your account.', secs: 3.2 },
      { title: 'Two halves', text: 'One half is secret and is for signing. The other you give away, and it’s how people find you.', secs: 3 },
      { title: 'Nobody to ask', text: 'No phone number, no email, no SIM, and no form. You don’t register anywhere, so nobody can say no.', secs: 3 },
    ],
    draw(s, [a, b, c]) {
      const m: Spot = s.at([86, 38], [46, 66]), part = ease(b, 0.1, 0.5), d = s.tall ? 0 : 36, e = s.tall ? 26 : 0, made = ease(a, 0.65, 0.95); scatter(s, m, a)
      s.icon('key', [m[0] - d * part, m[1] - e * part], 'blue', made, 0.72); s.icon('key', [m[0] + d * part, m[1] + e * part], 'sky', part, 0.72)
      const t = ease(b, 0.45, 0.7); s.note('stays with you', [m[0] - d, m[1] - e + 17], t); s.note('for everyone else', [m[0] + d, m[1] + e + 17], t)
      ;['phone number', 'email', 'SIM'].forEach((w, i) => { const k = ease(c, 0.05 + i * 0.15, 0.2 + i * 0.15), p: Spot = s.tall ? [46, 124 + i * 9] : [46 + i * 40, 73]; s.note(w, p, k); const n = ease(c, 0.2 + i * 0.15, 0.4 + i * 0.15), half = w.length * 0.85; for (let x = -half; x < half * (2 * n - 1); x += 0.6) s.pen.dot(p[0] + x, p[1] + 0.2, 'red', 0.9, 0.26) })
    },
  },
  {
    name: 'Twenty-four words',
    steps: [
      { title: 'A key you can write down', text: 'The secret half can also be written as 24 ordinary English words. They aren’t a password, they are the key.', secs: 3.2 },
      { title: 'Phone in a lake', text: 'You lose everything. But the piece of paper is still in the drawer.', secs: 2.6 },
      { title: 'You again', text: 'Type the words on a new phone and you’re back, with the same account and the same name.', secs: 3.2 },
    ],
    draw(s, [a, b, c]) {
      const old = s.at([22, 41], [22, 30]), fresh = s.at([150, 41], [70, 128]), m: Spot = s.at([86, 41], [46, 79]), drop = ease(b, 0.15, 0.7)
      if (drop < 1) { s.pen.dim = 1 - drop; s.pen.phone(old[0], old[1] + drop * 16, 1 - drop); s.pen.dim = 1; s.icon('key', [old[0], old[1] + 7 + drop * 16], 'blue', 1 - drop, 0.22) } if (b > 0.3) s.pen.ring(old[0], old[1] + 21, 6 + b * 9, 1.6 + b * 2, 'sky', (1 - ease(c, 0, 0.5)) * 0.9, 0.24)
      words(s, m, a); s.note('24 words', [m[0] + (s.tall ? 24 : 0), m[1] + (s.tall ? -27 : -21)], ease(a, 0.6, 0.9)); const t = ease(c, 0, 0.3); s.who(fresh, 'Your new phone', ease(c, 0.5, 0.8), t); const g = ease(c, 0.25, 0.7); for (let i = 0; i < 12; i++) s.knock([m[0] + (rand(i) - 0.5) * 60, m[1] + (rand(i + 5) - 0.5) * 24], [fresh[0], fresh[1] + 6], ease(c, 0.2 + i * 0.02, 0.6 + i * 0.02)); s.icon('key', [fresh[0], fresh[1] + 7], 'blue', ease(g, 0.9, 1), 0.22)
    },
  },
  {
    name: 'Is it really them?',
    steps: [
      { title: 'Names can be copied', text: 'Anyone may call themself Maya. Names aren’t unique here, and we can’t check them.', secs: 2.8 },
      { title: 'Keys can’t', text: 'A contact in your list is a key, never just a name. Someone else with the same name is a different contact.', secs: 3 },
      { title: 'Compare once', text: 'In the desktop app, you can both open a picture made from your two keys. If they look the same, nobody is in between.', secs: 3.6 },
    ],
    draw(s, [a, b, c]) {
      const l = s.at([40, 34], [24, 40]), r = s.at([132, 34], [68, 40]), fake = ease(b, 0.3, 0.6), gone = ease(c, 0, 0.2); s.pen.dim = 1 - gone; s.face(l, 'Maya', 1, ease(a, 0.05, 0.25)); s.face(r, 'Maya', 1, ease(a, 0.4, 0.6), fake > 0.5 ? 'soft' : 'sky'); const k = ease(b, 0.05, 0.3); s.icon('key', [l[0], l[1] + 24], 'blue', k, 0.34); s.pen.shape('other', 21, 9, (x, y) => { const d = Math.hypot(x + 6, y); return (d < 4.2 && d > 1.9) || (x > -2 && x < 10 && Math.abs(y) < 1) || (x > 3 && x < 5 && y > 0 && y < 4) || (x > 7.5 && x < 9.5 && y > 0 && y < 3) }, r[0], r[1] + 24, 'red', k); s.pen.dim = 1
      const art = (x: number, y: number) => { for (let i = 0; i < 11; i++) for (let j = 0; j < 11; j++) { const v = rand(Math.min(i, 10 - i) * 17 + j * 5 + 3), t = ease(c, 0.15 + v * 0.3, 0.35 + v * 0.3); s.pen.box(x - 12 + i * 2.4, y - 12 + j * 2.4, 2, 2, 1, v > 0.62 ? 'blue' : v > 0.35 ? 'sky' : 'faint', t, true) } }
      if (c > 0) { const p = s.at([52, 38], [46, 42]), q = s.at([120, 38], [46, 108]); art(...p); art(...q); const t = ease(c, 0.3, 0.5); s.note('on your computer', [p[0], p[1] + 20], t); s.note('on theirs', [q[0], q[1] + 20], t); s.tick(s.at([86, 38], [46, 76]), ease(c, 0.7, 0.9)) }
    },
  },
]
