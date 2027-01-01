import { ease, type Spot } from '../board/dots'
import { type Case, type Stage } from '../board/kit'

const row = (s: Stage): Spot[] => s.tall ? [[18, 24], [18, 68], [18, 112], [68, 112]] : [[22, 41], [66, 41], [106, 41], [150, 41]]
const edge = (s: Stage): Spot => s.tall ? [56, 112] : [138, 41]
export const cases: Case[] = [
  {
    name: 'Waking a phone',
    steps: [
      { title: 'Something is waiting', text: 'You’re offline, and a locked message arrives at one of your relays.', secs: 2.4 },
      { title: 'A random code', text: 'The relay gives our gateway a code your phone made up, and nothing else about you.', secs: 2.6 },
      { title: 'An empty knock', text: 'The gateway asks Google to wake that phone. The note inside is empty.', secs: 2.8 },
      { title: 'Your phone does the rest', text: 'It connects, collects the message, unlocks it and writes the notification itself.', secs: 3.6 },
    ],
    draw(s, [a, b, c, d]) {
      const [relay, gate, google, phone] = row(s), up = ease(c, 0.8, 1)
      s.pen.relay(relay, 1, 0, 1.6); s.note('your relay', [relay[0], relay[1] + 10]); s.server(gate, 'gateway', 1, ease(b, 0.6, 0.8) * (1 - ease(c, 0.3, 0.5))); s.server(google, 'Google', 1, ease(c, 0.4, 0.5) * (1 - ease(c, 0.8, 1))); s.who(phone, 'You', up)
      const wait: Spot = s.tall ? [relay[0] + 22, relay[1]] : [relay[0], relay[1] - 15]
      if (a < 0.5) s.fly([wait[0] + (s.tall ? 30 : 0), wait[1] - (s.tall ? 0 : 20)], wait, Math.max(0.001, ease(a, 0, 0.5)), 0.7); else s.pen.message(...wait, 1, s.now, 0.7, 1 - ease(d, 0.15, 0.2))
      s.knock(relay, gate, ease(b, 0.1, 0.7)); s.note('7f3a…', s.tall ? [relay[0] + 12, 46] : [44, 35], ease(b, 0.15, 0.35) * (1 - ease(c, 0, 0.3)), 'blue')
      s.knock(gate, google, ease(c, 0.05, 0.45)); s.knock(google, edge(s), ease(c, 0.5, 0.85)); s.note('empty', s.tall ? [30, 90] : [86, 35], ease(c, 0.05, 0.2) * (1 - ease(d, 0, 0.3)), 'blue')
      const to = s.slot(phone); if (d > 0) { s.fly(wait, to, ease(d, 0.15, 0.55), 0.7); s.pen.message(...to, 1 - ease(d, 0.58, 0.8), s.now, 1, ease(d, 0.55, 0.6)) }
    },
  },
  {
    name: 'Who knows what',
    steps: [
      { title: 'The relay', text: 'Knows your account and the random code. It doesn’t know which phone that is.', secs: 2.6 },
      { title: 'The gateway', text: 'Knows the code and the address Google gave your phone. It doesn’t know your account.', secs: 2.6 },
      { title: 'Google', text: 'Knows your phone, and that Promtuz woke it just now. It doesn’t learn why.', secs: 2.6 },
    ],
    draw(s, [a, b, c]) {
      const at: Spot[] = s.tall ? [[46, 30], [46, 78], [46, 126]] : [[32, 44], [86, 44], [140, 44]], w = s.tall ? 62 : 44
      ;[['Relay', 'your account', 'the code'], ['Gateway', 'the code', 'push address'], ['Google', 'push address', 'when it knocked']].forEach((lines, i) => s.card(at[i], lines, ease([a, b, c][i], 0, 0.35), w))
      const link = (i: number, t: number, name: string) => { if (t <= 0) return; const p: Spot = s.tall ? [46, at[i][1] + 24] : [at[i][0] + 27, 24]; s.icon('key', p, 'blue', t, 0.16); s.note(name, [p[0], p[1] - 5], t, 'blue') }
      link(0, ease(b, 0.4, 0.7), 'same code'); link(1, ease(c, 0.4, 0.7), 'same address')
    },
  },
  {
    name: 'On a computer',
    steps: [
      { title: 'It stays connected', text: 'While Promtuz is running, a computer needs no knock. It keeps its line to a relay open.', secs: 2.6 },
      { title: 'Straight to you', text: 'A message comes down that line, is unlocked, and your computer shows it.', secs: 3 },
      { title: 'Closed means quiet', text: 'Quit the app, and nothing arrives until you open it again. The messages wait on the relays.', secs: 3 },
    ],
    draw(s, [a, b, c]) {
      const relay = s.at([38, 41], [46, 32]), desk = s.at([122, 41], [46, 104]), side: Spot = s.at([92, 41], [46, 84]), shut = ease(c, 0, 0.25)
      s.pen.relay(relay, 1 - shut * 0.5, 0, 1.6); s.note('your relay', [relay[0], relay[1] + (s.tall ? -11 : 11)]); s.desk(desk, shut > 0.5 ? 'Promtuz is closed' : 'Your computer', 1 - shut * 0.6); s.pen.line(relay, side, 'sky', 1 - shut, ease(a, 0.1, 0.7))
      s.fly(relay, side, ease(b, 0.05, 0.5), 0.7); const pop = ease(b, 0.55, 0.7) * (1 - shut); if (pop > 0) { const [x, y]: Spot = [desk[0] + 10, desk[1] - 23]; s.pen.box(x, y, 30, 8, 2.6, 'ink', pop * 0.85); s.pen.box(x - 10.5, y, 4, 4, 1.3, 'blue', pop, true); s.note('On my way', [x + 2.5, y], pop, 'ink') }
      if (c > 0.35) for (let i = 0; i < 2; i++) s.pen.message(relay[0] + (i - 0.5) * 12, relay[1] + (s.tall ? 14 : -15), 1, s.now + i, 0.62, ease(c, 0.4 + i * 0.25, 0.55 + i * 0.25))
    },
  },
]
