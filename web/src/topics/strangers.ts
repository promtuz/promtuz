import { ease, mix, type Spot } from '../board/dots'
import { type Case, type Stage } from '../board/kit'

const two = (s: Stage, other: string, on = 1) => { const you = s.at([138, 41], [66, 120]), them = s.at([34, 41], [26, 36]); s.who(you, 'You'); s.who(them, other, on); return { you, them, ye: s.at([127, 41], [60, 99]), te: s.at([45, 41], [34, 57]) } }
const mid = (s: Stage): Spot => s.at([86, 41], [46, 78])

export const cases: Case[] = [
  {
    name: 'Someone writes to you',
    steps: [
      { title: 'They need your card', text: 'There’s no directory to search and no number to guess. Someone has to have your contact card first.', secs: 3 },
      { title: 'It waits at the door', text: 'Their first message shows up as a request, away from your chats.', secs: 2.8 },
      { title: 'They learn nothing', text: 'Until you accept, they don’t see whether you’ve read it, whether you’re online, or your picture.', secs: 3 },
      { title: 'You decide', text: 'Accept and it becomes a normal chat. Until then, you can’t be reached any further.', secs: 2.8 },
    ],
    draw(s, [a, b, c, d]) {
      const p = two(s, 'A stranger'), m = mid(s), open = ease(d, 0.25, 0.6), wall: Spot = [mix(p.te[0], p.ye[0], 0.72), mix(p.te[1], p.ye[1], 0.72)], stop: Spot = [mix(p.te[0], p.ye[0], 0.5), mix(p.te[1], p.ye[1], 0.5)], card = ease(a, 0.15, 0.4)
      s.pen.box(p.them[0], p.them[1] + 6, 13, 9, 2.4, 'blue', card * (1 - ease(b, 0, 0.2)), true); s.note('your card', [p.them[0], p.them[1] + (s.tall ? 29 : -24)], card * (1 - ease(b, 0, 0.3)), 'blue')
      s.wall(wall, s.tall ? 46 : 52, ease(a, 0.5, 0.8), open * 11, s.tall); const go = ease(b, 0.1, 0.7); s.fly(p.te, stop, go, 0.7)
      if (go >= 1) { const q = ease(d, 0.5, 0.9); const home = s.slot(p.you); s.pen.message(mix(stop[0], home[0], q), mix(stop[1], home[1], q), 1 - ease(b, 0.75, 1), s.now, mix(0.7, 1, q)) }
      const marks: [string, Spot][] = [['read?', [-8, -8]], ['online?', [-8, 0]], ['picture?', [-8, 8]]]; if (c > 0 && open < 1) marks.forEach(([w, [x, y]], i) => s.note(w, [m[0] - (s.tall ? 24 - i * 20 : 14) + x, s.tall ? m[1] - 14 : m[1] + y], ease(c, 0.1 + i * 0.15, 0.3 + i * 0.15) * (1 - open)))
    },
  },
  {
    name: 'You invite them',
    steps: [
      { title: 'A code for ten minutes', text: 'You show a code or send a link. It stops working ten minutes later.', secs: 2.8 },
      { title: 'They scan it', text: 'The code carries your key, so their phone knows exactly who it’s talking to.', secs: 2.8 },
      { title: 'You’re connected', text: 'You become contacts right away, without a request. You’d already said yes by showing the code.', secs: 3 },
    ],
    draw(s, [a, b, c]) {
      const p = two(s, 'A friend'), q = ease(a, 0.1, 0.4), [x, y] = [p.you[0], p.you[1] + 1], left = 1 - ease(a, 0.4, 1) * 0.3 - b * 0.3; s.code([x, y], q * (1 - ease(c, 0, 0.25)), 16)
      const t: Spot = [x, y - (s.tall ? 0 : 28)]; if (!s.tall) s.note(`${Math.max(1, Math.round(left * 10))} min`, t, q * (1 - ease(c, 0, 0.3)))
      const scan = ease(b, 0.05, 0.3) * (1 - ease(c, 0, 0.2)), from: Spot = [p.te[0], p.te[1]]; if (scan > 0) for (const k of [-7, 0, 7]) s.pen.line(from, [x - (s.tall ? k : 8), y + (s.tall ? -8 : k)], 'sky', 0.8 * scan, ease(b, 0.05, 0.5)); s.knock([x, y], p.te, ease(b, 0.45, 0.95))
      const l = ease(c, 0.05, 0.45); s.pen.line(p.te, p.ye, 'blue', l, l); s.tick(mid(s), ease(c, 0.45, 0.8))
    },
  },
  {
    name: 'You say no',
    steps: [
      { title: 'Decline', text: 'The request disappears. The sender sees that it was declined.', secs: 2.6 },
      { title: 'Or block', text: 'Anything they send you directly from then on is dropped. They see “declined” here too, so they can’t tell.', secs: 3.2 },
      { title: 'Or shut the door', text: 'In the privacy settings, let only your contacts write to you. Then strangers can’t send a request at all.', secs: 3 },
    ],
    draw(s, [a, b, c]) {
      const p = two(s, 'A stranger', 1), stop: Spot = [mix(p.te[0], p.ye[0], 0.5), mix(p.te[1], p.ye[1], 0.5)], w: Spot = [mix(p.te[0], p.ye[0], 0.75), mix(p.te[1], p.ye[1], 0.75)], no = ease(a, 0.35, 0.7)
      if (no < 1) { s.pen.message(...stop, 0, s.now, 0.75, 1 - no) } s.cross([p.them[0], p.them[1] + 6], no * (1 - ease(b, 0, 0.15)), 2.6, 'soft'); s.note('declined', [stop[0], stop[1] + (s.tall ? -8 : 11)], no * (1 - ease(c, 0, 0.2)))
      s.wall(w, s.tall ? 46 : 52, ease(b, 0, 0.2), 0, s.tall); for (let i = 0; i < 3; i++) for (const k of [b, c]) { const g = ease(k, 0.2 + i * 0.22, 0.55 + i * 0.22), end: Spot = [w[0] - (s.tall ? 0 : 6), w[1] - (s.tall ? 6 : 0)]; if (k === c ? c > 0 : c === 0) { if (g > 0 && g < 1) s.pen.message(mix(p.te[0], end[0], g), mix(p.te[1], end[1], g), 0, s.now, 0.5, Math.min(1, (1 - g) * 4)) } }
      s.note('only contacts', s.at([w[0] - 0, 74], [22, w[1] + 7]), ease(c, 0.05, 0.3), 'ink')
    },
  },
]
