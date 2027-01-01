import { ease, mix, type Spot } from '../board/dots'
import { HOMES, MINE, type Case } from '../board/kit'

const NEW = 1
export const cases: Case[] = [
  {
    name: 'Who looks after you',
    steps: [
      { title: 'Everyone has a place', text: 'Relays and accounts all have long numbers. Together they make a circle, and your key has a place on it too.', secs: 3 },
      { title: 'The three closest', text: 'The three relays nearest to your key look after you. Anyone can work out which ones, so there’s no list to keep.', secs: 3 },
      { title: 'They keep what’s yours', text: 'Messages wait there, locked, until you collect them. The sender’s relay holds on to its own copy until two of the three have one.', secs: 3.4 },
    ],
    draw(s, [a, b, c]) {
      const near = (k: number) => ease(b, 0.15 + k * 0.15, 0.4 + k * 0.15), mine = s.node(MINE)
      s.net({ 10: near(2), 0: near(0), 1: near(1), [MINE]: ease(c, 0, 0.1) * (1 - ease(c, 0.5, 0.7)) }); s.key(ease(a, 0.3, 0.6), 'your key')
      const [x, y] = s.plan.ring; HOMES.forEach((h, k) => { if (near(k) > 0) s.pen.line([x, y], s.node(h), 'sky', 0.7 * near(k) * (1 - ease(c, 0, 0.1)), near(k)) })
      s.split(ease(c, 0.05, 0.6)); if (c > 0.45) s.copies(i => ease(c, 0.5 + HOMES.indexOf(i) * 0.06, 0.6 + HOMES.indexOf(i) * 0.06)); if (c > 0) s.note('a message for you', [mine[0], mine[1] + 8], ease(c, 0, 0.1) * (1 - ease(c, 0.5, 0.7)))
    },
  },
  {
    name: 'A new relay joins',
    steps: [
      { title: 'It asks for a place', text: 'A new relay makes its own key. We sign a certificate for it, and without one the others don’t talk to it.', secs: 3.2 },
      { title: 'It joins the circle', text: 'Its number says where it belongs. The relays around it notice.', secs: 2.4 },
      { title: 'It takes its share', text: 'If it’s now one of your three, the others hand it what’s waiting for you. They only delete a copy once it’s safely there.', secs: 3.6 },
    ],
    draw(s, [a, b, c]) {
      const from = s.at([150, 41], [46, 18]), to = s.node(NEW), ca = s.at([150, 66], [78, 18]), t = ease(b, 0, 0.8), at: Spot = [mix(from[0], to[0], t), mix(from[1], to[1], t)], left = 2
      s.net({ 10: 1, 0: 1, 2: 1 - ease(c, 0.6, 0.9) }, NEW); s.key(1, 'your key'); s.pen.relay(at, ease(c, 0.55, 0.8), 0, mix(1.5, 1, t))
      s.note('new relay', [at[0], at[1] - 8], 1 - ease(b, 0, 0.3)); s.server(ca, 'us', ease(a, 0.1, 0.25) * (1 - ease(b, 0, 0.3)), ease(a, 0.4, 0.5))
      s.knock(from, ca, ease(a, 0.2, 0.45)); s.knock(ca, from, ease(a, 0.55, 0.8)); if (a > 0.78) s.tick([from[0] + (s.tall ? 0 : 12), from[1] + (s.tall ? 9 : 0)], ease(a, 0.8, 0.95) * (1 - ease(b, 0, 0.15)))
      for (const i of [10, 0]) s.pen.message(...s.beside(i), 1, s.now, 0.5); s.pen.message(...s.beside(left), 1, s.now, 0.5, 1 - ease(c, 0.7, 0.9))
      s.fly(s.beside(left), s.beside(NEW), ease(c, 0.1, 0.55), 0.5); if (c > 0.5) s.pen.message(...s.beside(NEW), 1, s.now, 0.5, ease(c, 0.55, 0.65))
    },
  },
  {
    name: 'Yours goes silent',
    steps: [
      { title: 'One at a time', text: 'Your app stays connected to one relay, and prefers the ones that have been quick and reliable.', secs: 2.6 },
      { title: 'It stops answering', text: 'If a relay disappears without a word, noticing it can take up to 45 seconds.', secs: 2.8 },
      { title: 'Another takes over', text: 'Your app connects to a different one and sends whatever was still waiting on your phone.', secs: 3.4 },
    ],
    draw(s, [a, b, c]) {
      const you = s.plan.you, next = s.tall ? 4 : 6, edge: Spot = s.tall ? [you[0] + 8, you[1] - 19] : [you[0] + 11, you[1]]
      s.off.clear(); if (b > 0.25) s.off.add(MINE); s.net({ [MINE]: b > 0.25 ? 0 : ease(a, 0.5, 0.8), [next]: ease(c, 0.25, 0.45) * (1 - ease(c, 0.9, 1)) }); s.off.clear()
      s.who(you, 'You'); const old = ease(a, 0.1, 0.6) * (1 - ease(b, 0.5, 0.9)); s.pen.line(edge, s.node(MINE), b > 0.25 ? 'red' : 'sky', old, 1); s.pen.line(edge, s.node(next), 'sky', ease(c, 0, 0.3), ease(c, 0, 0.3))
      s.pen.message(...s.slot(you), ease(c, 0.25, 0.4), s.now, 1, ease(b, 0.4, 0.6) * (1 - ease(c, 0.4, 0.45))); s.fly(s.slot(you), s.node(next), ease(c, 0.42, 0.85), 0.62)
    },
  },
  {
    name: 'One turns bad',
    steps: [
      { title: 'It can look', text: 'It sees who a message is for, who sent it and when, like any relay. It can’t open it.', secs: 2.8 },
      { title: 'It can lose things', text: 'It might throw a message away. The other two still have theirs.', secs: 2.8 },
      { title: 'It can’t fake one', text: 'Messages are signed on your friend’s device. Change a single dot, and your phone refuses it.', secs: 3.6 },
    ],
    draw(s, [a, b, c]) {
      const bad = 0, [x, y] = s.node(bad), me = s.plan.them, [hx, hy] = s.slot(me), hit = ease(c, 0.05, 0.4)
      s.net({ 10: 1, 1: 1 }); s.who(me, 'You'); s.pen.ring(x, y, 5.2, 5.2, 'red', 1, 0.3, 0.9); s.icon('eye', s.tall ? [x, y - 9] : [x + 12, y], 'red', ease(a, 0.2, 0.5) * (1 - ease(b, 0, 0.2)), 0.16)
      for (const i of [10, 1]) s.pen.message(...s.beside(i), 1, s.now, 0.5); const [bx, by] = s.beside(bad), drop = ease(b, 0.2, 0.7); s.pen.message(bx, by + drop * 7, 1, s.now, 0.5, 1 - drop)
      const back = ease(c, 0.45, 0.75), edge: Spot = s.tall ? [me[0] - 17, me[1] + 15] : [me[0] - 14, hy]; if (c > 0 && back < 1) s.pen.message(mix(x, edge[0], hit) - back * 3, mix(y, edge[1], hit) + back * 6, 1, s.now, 0.6, (1 - back) * ease(c, 0, 0.1), 'red'); if (hit >= 1) s.cross([edge[0], edge[1]], ease(c, 0.4, 0.5) * (1 - ease(c, 0.8, 1)), 2.6)
      if (c > 0.6) { s.fly(s.beside(1), [hx, hy], ease(c, 0.6, 0.85), 0.5); s.arrive(ease(c, 0.85, 1)) }
    },
  },
]
