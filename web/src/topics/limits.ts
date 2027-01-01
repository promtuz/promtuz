import { ease, type Spot } from '../board/dots'
import { type Case } from '../board/kit'

export const cases: Case[] = [
  {
    name: 'A message',
    steps: [
      { title: 'What you send', text: 'The words are locked, and padded so that “ok” and “not today” look equally long.', secs: 2.8 },
      { title: 'What a relay reads', text: 'The outside of the envelope: which account it’s from, which one it’s for, when, and roughly how big.', secs: 3.4 },
      { title: 'What stays shut', text: 'The words, the pictures, your name, and everyone else’s. A relay has no key for any of it.', secs: 2.8 },
    ],
    draw(s, [a, b, c]) {
      const you = s.at([20, 41], [22, 126]), relay = s.at([78, 41], [46, 70]), card = s.at([136, 41], [46, 32]), from = s.slot(you), t = ease(a, 0.6, 1)
      s.who(you, 'You'); s.pen.relay(relay, 0.0, 0, 2.6); s.note('a relay', [relay[0] + (s.tall ? 22 : 0), relay[1] + (s.tall ? 0 : 14)])
      if (t <= 0) s.pen.message(...from, ease(a, 0.15, 0.5), s.now); else { s.pen.message(...from, 0, s.now); if (t < 1) s.fly(from, relay, t, 0.8); else s.pen.message(...relay, 1, s.now, 0.8) }
      if (b > 0) { s.pen.line([relay[0] + (s.tall ? 0 : 9), relay[1] - (s.tall ? 9 : 0)], [card[0] - (s.tall ? 0 : 24), card[1] + (s.tall ? 20 : 0)], 'sky', 0.8 * ease(b, 0, 0.2), ease(b, 0, 0.2)); s.card(card, ['On the outside', 'from 9c41…', 'for e07b…', '16:20, small', 'chat 5d2f…'], ease(b, 0.15, 0.4), 48) }
      s.icon('lock', [relay[0], relay[1] - (s.tall ? 0 : 17) + 0], 'ink', s.tall ? 0 : ease(c, 0.1, 0.4), 0.28); if (s.tall) s.icon('lock', [relay[0] - 20, relay[1]], 'ink', ease(c, 0.1, 0.4), 0.28)
    },
  },
  {
    name: 'A group',
    steps: [
      { title: 'One envelope', text: 'You send a group message once. The relays take it to everyone.', secs: 2.6 },
      { title: 'Everyone’s on it', text: 'To do that, they need the list of accounts it’s for. So they can tell who is in a group together.', secs: 3.4 },
      { title: 'Not what it is', text: 'The group’s name, picture and messages are locked. To a relay it’s a number with some accounts on it.', secs: 3 },
    ],
    draw(s, [a, b, c]) {
      const you = s.at([20, 41], [18, 130]), relay = s.at([76, 41], [46, 82]), from = s.slot(you), t = ease(a, 0.2, 0.9), all: Spot[] = s.tall ? [[14, 26], [35, 26], [57, 26], [78, 26]] : [[134, 11], [134, 31], [134, 51], [134, 71]]
      s.who(you, 'You'); s.pen.relay(relay, 0, 0, 2.4); s.pen.message(...from, 0, s.now); if (t < 1) s.fly(from, relay, t, 0.8); else s.pen.message(...relay, 1, s.now, 0.75)
      all.forEach(([x, y], i) => { const k = ease(b, 0.1 + i * 0.1, 0.3 + i * 0.1); s.pen.box(x, y, 9, 9, 3, 'ink', 0.85); s.pen.box(x, y - 1.3, 2.8, 2.8, 1.4, 'sky', 0.4 + 0.6 * k, true); s.pen.box(x, y + 2, 4.6, 1.8, 0.9, 'sky', 0.4 + 0.6 * k, true); s.note(['e07b…', '31aa…', 'c5d0…', '84fe…'][i], s.tall ? [x, y + 8.5] : [x + 14, y], k); s.pen.line(relay, s.tall ? [x, y + 12] : [x - 6, y], 'sky', 0.7 * k, k) })
      s.note('group 5d2f…', [relay[0] + (s.tall ? 24 : 0), relay[1] + (s.tall ? 2 : 14)], ease(c, 0.1, 0.4), 'ink')
    },
  },
  {
    name: 'Being online',
    steps: [
      { title: 'Your address', text: 'Whatever you connect to sees your IP address, like every website does. It gives a rough idea of where you are.', secs: 3 },
      { title: 'When you were here', text: 'Relays keep the time you were last online, so that they can tell the people you allow.', secs: 2.8 },
      { title: 'That you’re typing', text: 'Not what, only that you are, and in which chat. Relays pass this on without storing it, but they can read it.', secs: 3.4 },
    ],
    draw(s, [a, b, c]) {
      const you = s.at([22, 41], [22, 124]), relay = s.at([82, 41], [46, 74]), card = s.at([138, 41], [46, 32]), edge: Spot = s.tall ? [30, 104] : [33, 41]
      s.who(you, 'You'); s.pen.relay(relay, 0.9, 0, 2.2); s.pen.line(edge, relay, 'sky', 0.9, ease(a, 0, 0.3)); s.card(card, ['A relay knows', 'your IP address', 'last here 16:20', 'typing…'], ease(a, 0.35, 0.55), 50, i => [1, 1, ease(b, 0.15, 0.35), ease(c, 0.35, 0.5)][i])
      if (c > 0) { const k = ease(c, 0, 0.35), x = edge[0] + (relay[0] - edge[0]) * k, y = edge[1] + (relay[1] - edge[1]) * k; if (k < 1) { s.pen.box(x, y - 1, 13, 7, 3, 'blue', 1, true); } ; for (let i = 0; i < 3; i++) s.pen.box(you[0] - 2 + i * 2.6, you[1] + 15.4 - Math.max(0, Math.sin(s.now * 7 - i * 0.8)) * 1.2, 1.2, 1.2, 0.6, 'blue', 1, true) }
    },
  },
]
