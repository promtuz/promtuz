import { ease, mix, type Spot } from '../board/dots'
import { HOMES, MINE, type Case, type Stage } from '../board/kit'

const label = (s: Stage, text: string, alpha: number) => { const [x, y] = s.node(MINE); s.pen.say(text, x + 2, y + (s.plan.turn ? 7.5 : 7), 'soft', alpha) }

export const cases: Case[] = [
  {
    name: 'You’re both online',
    steps: [
      { title: 'Locked on your phone', text: 'The message is turned into noise before it leaves. Only your friend’s devices can turn it back.', secs: 3 },
      { title: 'Over to your relay', text: 'Your phone is connected to one relay. It can pass the noise on, but it can’t read it.', secs: 2.6 },
      { title: 'To the three nearest', text: 'Every relay has a place on the circle, and so does your friend’s key. The three closest relays look after their messages.', secs: 3.4 },
      { title: 'Opened by your friend', text: 'The relays pass it on. Their phone opens the first copy and ignores the others.', secs: 3.2 },
    ],
    draw(s, [a, b, c, d]) {
      s.base(1, { [MINE]: ease(b, 0.7, 1) * (1 - ease(c, 0.6, 1)), 0: ease(c, 0.8, 1), 1: ease(c, 0.8, 1), 10: ease(c, 0.8, 1) })
      s.key(ease(c, 0, 0.2)); label(s, 'your relay', ease(b, 0.1, 0.4))
      s.leave(ease(a, 0.35, 0.95), ease(b, 0, 0.85)); s.split(c)
      if (c >= 1) { s.copies(() => 1 - ease(d, 0, 0.08)); HOMES.forEach((i, k) => s.fly(s.beside(i), s.slot(s.plan.them), ease(d, k * 0.1, 0.45 + k * 0.1), 0.5)); s.arrive(ease(d, 0.45, 0.8)) }
    },
  },
  {
    name: 'They’re asleep',
    steps: [
      { title: 'Three copies wait', text: 'Your friend’s phone is off. Each of their three relays keeps a locked copy, for up to 30 days.', secs: 3.6 },
      { title: 'A quiet knock', text: 'A gateway asks their phone to wake up. It isn’t told who wrote, or which account it’s for.', secs: 3 },
      { title: 'Collected', text: 'The phone wakes up, connects and takes what was waiting. One copy is enough.', secs: 3.2 },
      { title: 'Nothing stays behind', text: 'Once the phone confirms that it has the message, the relays delete their copies.', secs: 2.6 },
    ],
    draw(s, [a, b, c, d]) {
      const up = ease(b, 0.75, 1), w = s.plan.wake, them = s.plan.them
      s.base(up, { [MINE]: ease(a, 0.3, 0.4) * (1 - ease(a, 0.75, 0.9)), 0: ease(a, 0.85, 1) * (1 - d), 1: ease(a, 0.85, 1) * (1 - d), 10: ease(a, 0.85, 1) * (1 - d) })
      s.leave(1, ease(a, 0, 0.35)); s.split(ease(a, 0.4, 0.95))
      if (a >= 1) s.copies(() => 1 - ease(d, 0.45, 0.85))
      const g = ease(b, 0, 0.2) * (1 - ease(c, 0.1, 0.4)); s.pen.box(w[0], w[1], 7, 7, 2, 'ink', g * 0.85); s.pen.dot(w[0], w[1], 'blue', g, 0.9); s.pen.say('gateway', w[0], w[1] + 7.5, 'soft', g)
      const k = ease(b, 0.25, 0.75), top: Spot = [them[0] + (s.plan.turn ? -11 : -4), them[1] - (s.plan.turn ? 0 : 20)]
      if (k > 0 && k < 1) for (let i = 0; i < 5; i++) { const t = k - i * 0.05; if (t > 0) s.pen.dot(mix(w[0] + 4, top[0], t), mix(w[1], top[1], t), 'blue', 1 - i * 0.18, 0.6 - i * 0.08) }
      if (up >= 1) { s.fly(s.beside(0), s.slot(them), ease(c, 0.15, 0.6), 0.5); s.arrive(ease(c, 0.6, 0.95)) }
      for (const i of HOMES) { const t = ease(d, 0, 0.45); if (t > 0 && t < 1) { const [x, y] = s.slot(them), [bx, by] = s.beside(i); s.pen.dot(mix(x, bx, t), mix(y, by, t), 'sky', 1, 0.8) } }
    },
  },
  {
    name: 'Relays go down',
    touch: { keys: HOMES, names: ['Relay 1', 'Relay 2', 'Relay 3'], go: 'Wake their phone', at: (s, i) => [s.node(i), s.beside(i)], status: off => ['Three copies are waiting.', 'One relay is off. Two copies are still waiting.', 'Two are off. One copy is still enough.', 'All three are off. The message waits until one comes back.'][off] },
    steps: [
      { title: 'Three copies wait', text: 'Same as before: your friend is asleep, and three relays each hold a copy.', secs: 2 },
      { title: 'Turn some off', text: 'Press any of the three relays to switch it off, or on again.', secs: 2.6 },
      { title: 'Your friend wakes up', text: 'One copy is enough. If every copy is on a relay that’s off, it waits there until one is back.', secs: 3.4 },
    ],
    draw(s, [a, b, c]) {
      const up = ease(c, 0, 0.2), alive = HOMES.find(i => !s.off.has(i))
      s.base(up, { 0: 1, 1: 1, 10: 1 }); s.pen.message(...s.slot(s.plan.you), 0, s.now); s.copies(() => ease(a, 0, 0.5))
      if (b > 0 && c <= 0) for (const i of HOMES) { const r = 5 + (s.now * 0.8 % 1) * 2.5, [x, y] = s.node(i); if (!s.off.has(i)) s.pen.ring(x, y, r, r, 'sky', 1 - (s.now * 0.8 % 1), 0.18, 1) }
      if (alive !== undefined) { s.fly(s.beside(alive), s.slot(s.plan.them), ease(c, 0.25, 0.65), 0.5); s.arrive(ease(c, 0.65, 0.95)) }
    },
  },
  {
    name: 'You have no signal',
    steps: [
      { title: 'It waits with you', text: 'Write as usual. The message stays on your phone, marked with a clock.', secs: 3 },
      { title: 'It leaves by itself', text: 'When you’re back online, your phone sends it. You don’t have to do anything.', secs: 3 },
      { title: 'And arrives', text: 'From here it’s like any other message.', secs: 3.6 },
    ],
    draw(s, [a, b, c]) {
      const { pen, plan } = s, [x, y] = plan.you, on = ease(b, 0, 0.25), bars: Spot = [x + (plan.turn ? 17 : 15.5), y - 14]
      s.base(1, { [MINE]: ease(b, 0.85, 1) * (1 - ease(c, 0.2, 0.4)), 0: ease(c, 0.4, 0.5), 1: ease(c, 0.4, 0.5), 10: ease(c, 0.4, 0.5) })
      for (let i = 0; i < 3; i++) pen.box(bars[0] + i * 1.6, bars[1] - i * 0.5, 1, i + 1, 0, on > i / 3 + 0.1 ? 'blue' : 'faint', 1, true)
      s.leave(ease(b, 0.25, 0.5), ease(b, 0.5, 0.95))
      if (on < 1) { const [cx, cy] = [s.slot(plan.you)[0] - 8.2, s.slot(plan.you)[1] + 2.5], turn = s.now * 1.6; pen.ring(cx, cy, 2, 2, 'soft', ease(a, 0.3, 0.5) * (1 - on), 0.2, 0.6); pen.dot(cx + Math.cos(turn) * 0.9, cy + Math.sin(turn) * 0.9, 'soft', ease(a, 0.3, 0.5) * (1 - on), 0.35) }
      s.split(ease(c, 0, 0.42)); HOMES.forEach((i, k) => s.fly(s.beside(i), s.slot(plan.them), ease(c, 0.44 + k * 0.05, 0.68 + k * 0.05), 0.5)); s.arrive(ease(c, 0.7, 0.95))
    },
  },
  {
    name: 'The network blocks you',
    steps: [
      { title: 'The usual way is shut', text: 'Promtuz talks to relays over QUIC, which is quick to connect. Some offices and hotels block it.', secs: 3.4 },
      { title: 'Another door', text: 'Your phone tries an ordinary TCP connection instead. It’s slower, but it’s let through more often.', secs: 3.2 },
      { title: 'Just as private', text: 'The locks are the same either way. If that door is shut too, the message waits on your phone.', secs: 3.6 },
    ],
    draw(s, [a, b, c]) {
      const { pen, plan } = s, me = s.slot(plan.you), relay = s.node(MINE), tall = plan.turn !== 0
      s.base(1, { [MINE]: ease(b, 0.85, 1) * (1 - ease(c, 0.2, 0.4)), 0: ease(c, 0.4, 0.5), 1: ease(c, 0.4, 0.5), 10: ease(c, 0.4, 0.5) })
      const gap = ease(b, 0, 0.3), mid: Spot = tall ? [35, 120] : [39, 48], span = tall ? 26 : 34
      for (let k = -span / 2; k <= span / 2; k += 0.6) { const open = Math.abs(k) < 6 * gap; for (const q of [0, 0.6, 1.2]) if (!open) pen.dot(mid[0] + q, mid[1] + k, 'red', 0.85 * ease(a, 0, 0.15)) }
      const hit = a < 1 ? (a * 2.2) % 1.1 : 0, out = Math.sin(Math.min(1, hit) * Math.PI)
      pen.message(...me, 0, s.now, 1)
      if (a > 0.1 && a < 1) pen.message(mix(me[0], mid[0], out * 0.62), mix(me[1], mid[1], out * 0.62), 1, s.now, 0.6, out > 0.05 ? 1 : 0)
      const g = ease(b, 0.35, 0.9); if (g > 0 && g < 1) { const h = g < 0.5; h ? s.fly(me, mid, g * 2 * 0.999, 0.6) : s.fly(mid, relay, (g - 0.5) * 2, 0.6) }
      s.split(ease(c, 0, 0.42)); HOMES.forEach((i, k) => s.fly(s.beside(i), s.slot(plan.them), ease(c, 0.44 + k * 0.05, 0.68 + k * 0.05), 0.5)); s.arrive(ease(c, 0.7, 0.95))
    },
  },
]
