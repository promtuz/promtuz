import { ease, mix, type Spot } from '../board/dots'
import { type Case, type Stage } from '../board/kit'

const plot = (s: Stage) => ({ phone: s.at([24, 41], [20, 30]), desk: s.at([86, 41], [46, 82]), second: s.at([148, 41], [70, 132]) })
const sealed = (s: Stage, a: Spot, b: Spot, t: number, n = 6) => { for (let i = 0; i < n; i++) s.fly(a, b, ease(t, i * 0.1, i * 0.1 + 0.45), 0.5) }

export const cases: Case[] = [
  {
    name: 'Adding one',
    steps: [
      { title: 'It shows a code', text: 'The new device makes its own key and shows a code. Your main one scans it, and asks whether you’re sure.', secs: 3 },
      { title: 'Your chats move over', text: 'Contacts and messages go across locked, newest first. Close the lid and it carries on later.', secs: 3.6 },
      { title: 'A device of its own', text: 'From now on it works by itself. Your phone can be off, or at the bottom of a bag.', secs: 2.8 },
    ],
    draw(s, [a, b, c]) {
      const p = s.at([34, 41], [22, 36]), d = s.at([124, 41], [48, 112]), off = ease(c, 0.2, 0.5); s.who(p, off > 0.5 ? 'Your phone, off' : 'Your phone', 1 - off * 0.9); const ready = ease(b, 0.05, 0.25); s.pen.dim = 0.3 + 0.7 * ready; s.pen.laptop(...d); s.pen.dim = 1; s.note('Your computer', [d[0], d[1] + 19.5])
      const q = ease(a, 0.05, 0.3) * (1 - ready); if (q > 0) s.code([d[0], d[1] - 3], q, 19)
      const from: Spot = s.at([45, 41], [34, 52]), to: Spot = s.at([98, 38], [44, 94]), scan = ease(a, 0.35, 0.6) * q; for (const k of [-8, 0, 8]) s.pen.line(from, s.tall ? [d[0] + k, d[1] - 14] : [d[0] - 11, d[1] - 3 + k], 'sky', 0.8 * scan, ease(a, 0.35, 0.65)); s.tick([p[0], p[1] + 5], ease(a, 0.75, 0.95) * (1 - ease(b, 0, 0.1)))
      sealed(s, from, to, ease(b, 0.1, 1)); if (c > 0.5) s.pen.message(d[0] + 13, d[1] + 2, 1 - ease(c, 0.6, 0.85), s.now, 0.7, ease(c, 0.5, 0.6))
    },
  },
  {
    name: 'A message for all',
    steps: [
      { title: 'Every device has a key', text: 'They don’t share one. To a friend, you’re one contact, and behind it are up to ten devices.', secs: 3 },
      { title: 'Each gets its own', text: 'Their device locks a message so that every one of yours can open it.', secs: 3 },
      { title: 'In step', text: 'Read it on your computer, and your phone knows. What you send from one shows up on the others.', secs: 2.8 },
    ],
    draw(s, [a, b, c]) {
      const { phone, desk, second } = plot(s), all = [phone, desk, second]; const read = (at: number) => c > at ? ', read' : ''; s.who(phone, 'Phone' + read(0.66)); s.desk(desk, 'Computer' + read(0.15)); s.who(second, 'Old phone' + read(0.66)); all.forEach((d, i) => s.icon('key', s.tall ? [d[0] + (i === 1 ? 36 : 21) * (i === 2 ? -1 : 1), d[1]] : [d[0], d[1] - (i === 1 ? 25 : 27)], 'blue', ease(a, 0.15 + i * 0.2, 0.4 + i * 0.2), 0.24))
      const src: Spot = s.at([86, -8], [100, 6]), slot = (i: number): Spot => i === 1 ? [desk[0] + 13, desk[1] + 2] : [all[i][0] + 1, all[i][1] + 7]; for (let i = 0; i < 3; i++) { s.fly(src, slot(i), ease(b, i * 0.05, 0.5 + i * 0.05), 0.55); const t = ease(b, 0.55 + i * 0.05, 0.6 + i * 0.05); if (t > 0) s.pen.message(...slot(i), 1 - ease(b, 0.66 + i * 0.05, 0.9), s.now, 0.7, t) }
      if (c > 0) for (const i of [0, 2]) s.knock(slot(1), slot(i), ease(c, 0.2, 0.66))
    },
  },
  {
    name: 'Cutting one off',
    steps: [
      { title: 'You take it off the list', text: 'Your old phone was stolen. On your main device, you remove it, and the new list goes to the relays.', secs: 3 },
      { title: 'The keys change', text: 'Relays stop handing it anything, and your chats move on to keys it doesn’t have.', secs: 3 },
      { title: 'It hears nothing more', text: 'It can’t read what’s written from then on. What was already on it stays there, so its screen lock still matters.', secs: 3.4 },
    ],
    draw(s, [a, b, c]) {
      const { phone, desk, second } = plot(s), cut = ease(a, 0.5, 0.9); s.who(phone, 'Main phone'); s.desk(desk, 'Computer'); s.who(second, cut > 0.5 ? 'Removed' : 'Old phone', 1 - cut); const k = ease(b, 0.3, 0.7); [phone, desk, second].forEach((d, i) => { const q: Spot = s.tall ? [d[0] + (i === 1 ? 36 : 21) * (i === 2 ? -1 : 1), d[1]] : [d[0], d[1] - (i === 1 ? 25 : 27)]; s.icon('key', q, 'soft', 0.7 * (i === 2 ? 1 : 1 - k), 0.24); if (i < 2) s.icon('key', q, 'blue', k, 0.24) })
      s.cross([second[0], second[1] + 6], cut, 4.5); const src: Spot = s.at([86, -8], [100, 6]); for (const i of [0, 1]) { const to: Spot = i ? [desk[0] + 13, desk[1] + 2] : [phone[0] + 1, phone[1] + 7]; s.fly(src, to, ease(c, 0.05, 0.55), 0.55); if (c > 0.55) s.pen.message(...to, 1 - ease(c, 0.6, 0.85), s.now, 0.7) }
    },
  },
  {
    name: 'The main one is gone',
    steps: [
      { title: 'One device leads', text: 'The first device holds your account’s key. Only it can add and remove others.', secs: 2.8 },
      { title: 'Your words replace it', text: 'If it’s lost, type your 24 words on another device. That one becomes the main device.', secs: 3 },
      { title: 'Everyone else signs out', text: 'The devices you had before are signed out, the lost one too. You link the ones you still have again.', secs: 3.2 },
    ],
    draw(s, [a, b, c]) {
      const { phone, desk, second } = plot(s), lost = ease(a, 0.65, 0.95), fresh = ease(b, 0.05, 0.35), out = ease(c, 0.15, 0.5); s.who(phone, lost > 0.5 ? 'Lost' : 'Main phone', 1 - lost, 1 - lost * 0.6); s.pen.dim = 1 - out * 0.65; s.pen.laptop(...desk); s.pen.dim = 1; s.note(out > 0.5 ? 'Signed out' : 'Computer', [desk[0], desk[1] + 19.5]); s.who(second, fresh > 0 ? 'New main phone' : '', fresh, fresh)
      const z = 0.24, home = (d: Spot): Spot => [d[0], d[1] + 7]; s.icon('key', home(phone), 'blue', 1 - lost, z); for (let i = 0; i < 24; i++) { const t = ease(b, 0.3 + i * 0.012, 0.62 + i * 0.012), x = second[0] + (s.tall ? -40 : -30) + (i % 4) * 5, y = second[1] - 18 + Math.floor(i / 4) * 5; if (t < 1) s.pen.box(mix(x, second[0], t), mix(y, second[1] + 7, t), 3.6, 1.5, 0.7, 'sky', fresh * (1 - t * 0.5), true) } s.icon('key', home(second), 'blue', ease(b, 0.75, 0.95), z); s.cross(home(phone), out, 4)
    },
  },
]
