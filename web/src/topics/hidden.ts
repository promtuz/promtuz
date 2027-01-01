import { ease, type Spot } from '../board/dots'
import { type Case, type Stage } from '../board/kit'

const names = ['Maya', 'Leo', 'Ana', 'Sam']
const row = (s: Stage, i: number): Spot => [s.tall ? 46 : 46, (s.tall ? 24 : 15) + i * 17]
const frame = (s: Stage) => s.pen.box(46, s.tall ? 49.5 : 41, 74, s.tall ? 78 : 74, 5, 'ink', 0.8)
function chat(s: Stage, i: number, [x, y]: Spot, lock = 0, alpha = 1) { if (alpha <= 0.01) return; const { pen } = s; pen.box(x - 27, y, 9, 9, 3, lock > 0.5 ? 'blue' : 'sky', 0.9 * alpha, true); pen.say(names[i], x - 17.6, y - 2.6, 'ink', alpha, 3, true); for (let d = 0; d < 20; d++) { const on = lock > 0.5 && (d * 7 + Math.floor(s.now * 2)) % 5 < 3; pen.box(x - 17 + d * 1.75, y + 2.8, 1.5, 1.3, 0.6, lock > 0.5 ? 'sky' : 'soft', (lock > 0.5 ? (on ? 0.9 : 0.25) : 0.45) * alpha, true) } if (lock > 0) s.icon('lock', [x + 28, y], 'blue', lock * alpha, 0.16) }
const side = (s: Stage): Spot => s.at([128, 41], [46, 122])
const code = (s: Stage, [x, y]: Spot, t: number, alpha = 1) => { s.pen.box(x, y, 46, 11, 3.5, 'ink', 0.8 * alpha); for (let i = 0; i < 6; i++) s.pen.box(x - 15 + i * 6, y, 3, 3, 1.5, t * 6 > i ? 'blue' : 'faint', alpha, true) }

export const cases: Case[] = [
  {
    name: 'A locked chat',
    steps: [
      { title: 'It gets its own code', text: 'Lock a chat with a code of six characters or more. It’s encrypted again with a key made from that code.', secs: 3 },
      { title: 'Shut, but there', text: 'The chat stays in your list. Instead of the last message, it says it’s locked.', secs: 2.8 },
      { title: 'Open when you say', text: 'Enter the code and it opens. On Android, your fingerprint can do that too, if you turn it on.', secs: 3.2 },
    ],
    draw(s, [a, b, c]) {
      const m = side(s), lk = ease(a, 0.75, 0.9), open = ease(c, 0.5, 0.75); frame(s); names.forEach((_, i) => chat(s, i, row(s, i), i === 1 ? lk : 0))
      const first = ease(a, 0.1, 0.25) * (1 - ease(b, 0, 0.15)); code(s, m, ease(a, 0.25, 0.7), first); s.note('a code for this chat', [m[0], m[1] - 12], first)
      const shut = ease(b, 0.15, 0.4) * (1 - open); s.icon('lock', m, 'blue', shut, 0.7); if (c > 0) { code(s, [m[0], m[1] + 27], ease(c, 0.05, 0.45), 1 - open); if (open > 0) { s.pen.box(m[0] - 8, m[1] - 11, 24, 6, 3, 'soft', 0.45 * open, true); s.pen.box(m[0] + 8, m[1] - 2, 26, 6, 3, 'sky', 0.9 * open, true); s.pen.box(m[0] - 5, m[1] + 7, 30, 6, 3, 'soft', 0.45 * open, true) } }
    },
  },
  {
    name: 'A hidden one',
    steps: [
      { title: 'Gone from the list', text: 'A locked chat between two people can also be hidden. Then it isn’t in your list at all.', secs: 2.8 },
      { title: 'No hints', text: 'Searching for the name finds nothing, and nothing in your chat list says that something’s missing.', secs: 2.8 },
      { title: 'The code finds it', text: 'Type its code into the search field, and it’s there. Close it, and it’s gone again.', secs: 3.4 },
    ],
    draw(s, [a, b, c]) {
      const m = side(s), up = ease(a, 0.45, 0.85); frame(s); [0, 1, 2, 3].forEach(i => { const [x, y] = row(s, i); if (i === 1) chat(s, i, [x, y], 1, 1 - ease(a, 0.2, 0.5)); else chat(s, i, [x, i > 1 ? y - up * 17 : y]) })
      const show = ease(b, 0.05, 0.2), typed = c > 0 ? '' : 'Leo'.slice(0, Math.round(ease(b, 0.25, 0.5) * 3)); s.pen.box(m[0], m[1] - 14, 54, 11, 3.5, 'ink', 0.8 * show); s.pen.ring(m[0] - 20.5, m[1] - 14.4, 1.7, 1.7, 'soft', show, 0.24, 0.6); for (let i = 0; i < 4; i++) s.pen.dot(m[0] - 19.1 + i * 0.45, m[1] - 13 + i * 0.45, 'soft', show, 0.26)
      if (typed) s.pen.say(typed, m[0] - 14, m[1] - 14, 'ink', show, 3, true); s.note('nothing found', [m[0], m[1] + 3], ease(b, 0.6, 0.75) * (1 - ease(c, 0, 0.1))); const t = ease(c, 0.05, 0.45); if (c > 0) for (let i = 0; i < 6; i++) if (t * 6 > i) s.pen.box(m[0] - 12 + i * 5, m[1] - 14, 2.6, 2.6, 1.3, 'blue', 1, true)
      chat(s, 1, [m[0], m[1] + 8], 1, ease(c, 0.5, 0.7))
    },
  },
  {
    name: 'You forget the code',
    steps: [
      { title: 'We can’t help', text: 'The code never leaves your device, and the chat can’t be opened without it. There’s nothing to ask us for.', secs: 3 },
      { title: 'You can start over', text: 'If you allowed it when you locked the chat, you can reset it from settings.', secs: 2.6 },
      { title: 'What was inside is gone', text: 'A reset erases the messages. That’s the point, because otherwise anyone holding your phone could do it.', secs: 3.2 },
    ],
    draw(s, [a, b, c]) {
      const m: Spot = s.at([86, 36], [46, 66]), wrong = ease(a, 0.6, 0.75), shake = Math.sin(a * 60) * 1.6 * wrong * (1 - ease(a, 0.8, 1)), fall = ease(c, 0.05, 0.6); s.icon('lock', [m[0], m[1] - 4], 'blue', 1 - ease(c, 0.5, 0.9), 0.8); code(s, [m[0] + shake, m[1] + 29], ease(a, 0.1, 0.55) * (1 - ease(b, 0, 0.15)), 1 - ease(b, 0.1, 0.3)); s.cross([m[0] + 30, m[1] + 29], wrong * (1 - ease(b, 0, 0.2)), 2.4)
      const btn = ease(b, 0.25, 0.5) * (1 - ease(c, 0, 0.2)); s.pen.box(m[0], m[1] + 29, 46, 11, 3.5, 'red', btn * 0.9); s.note('Reset this chat', [m[0], m[1] + 29], btn, 'red')
      for (let i = 0; i < 5; i++) { const side = i % 2 ? 1 : -1, x = m[0] + side * (s.tall ? 27 : 38) , y = m[1] - 20 + i * 9; const k = ease(fall, i * 0.1, i * 0.1 + 0.5); s.pen.box(x, y + k * 14, 20 - i, 5, 2.4, 'sky', 0.8 * (1 - k), true) } const e = ease(c, 0.6, 0.9); s.pen.box(m[0], m[1] + 4, 60, 34, 5, 'faint', e); s.note('an empty chat', [m[0], m[1] + 4], e)
    },
  },
]
