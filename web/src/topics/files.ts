import { ease, mix, rand, type Spot } from '../board/dots'
import { type Case, type Stage } from '../board/kit'

const ends = (s: Stage): [Spot, Spot, number] => s.tall ? [[46, 30], [46, 126], 6.6] : [[30, 41], [142, 41], 7.6]
const pieces = [...Array(16).keys()]
const inside = (s: Stage, a: Spot, b: Spot, size: number, i: number, t: number, bend = 0) => { const p = s.move(s.piece(a, i, size), s.piece(b, i, size), t, bend + rand(i * 3.7) * 14 - 7); if (p) s.pen.box(...p, size * 0.66, size * 0.66, size * 0.2, 'sky', 1, true) }

export const cases: Case[] = [
  {
    name: 'A big file',
    steps: [
      { title: 'Cut into pieces', text: 'The file is split into pieces of 256 KB, and each one gets a fingerprint.', secs: 2.6 },
      { title: 'Device to device', text: 'Your device sends it to your friend’s over a locked line. Nothing is left on a server.', secs: 4 },
      { title: 'Checked one by one', text: 'Each piece has to match its fingerprint. Only then does it count.', secs: 2.8 },
    ],
    draw(s, [a, b, c]) {
      const [l, r, z] = ends(s), cut = ease(a, 0.2, 0.7); s.note('Your device', [l[0], l[1] + 22]); s.note('Your friend’s', [r[0], r[1] + 22])
      pieces.forEach(i => { const [x, y] = s.piece(l, i, z * mix(0.82, 1, cut)); s.pen.box(x, y, z * 0.8, z * 0.8, mix(0.3, z * 0.2, cut), 'blue', 1, true) })
      const t = (i: number) => ease(b, rand(i + 2) * 0.55, rand(i + 2) * 0.55 + 0.42); pieces.forEach(i => inside(s, l, r, z, i, t(i))); s.file(r, i => t(i) >= 1 ? 1 : 0, z)
      if (c > 0) pieces.forEach(i => { const k = ease(c, i * 0.045, i * 0.045 + 0.12) * (1 - ease(c, i * 0.045 + 0.12, i * 0.045 + 0.35)); if (k > 0) { const [x, y] = s.piece(r, i, z); s.pen.box(x, y, z, z, z * 0.3, 'ink', k) } }); s.tick([r[0] + (s.tall ? 24 : 0), r[1] - (s.tall ? 0 : 22)], ease(c, 0.78, 0.95))
    },
  },
  {
    name: 'The connection drops',
    steps: [
      { title: 'Halfway there', text: 'You walk into a lift, or close the lid of your laptop, and the line is gone.', secs: 3 },
      { title: 'Nothing is lost', text: 'The pieces that arrived stay where they are, even if you restart the app.', secs: 2.6 },
      { title: 'Only the rest', text: 'Once both of you are back, the devices find each other and send just what’s missing.', secs: 3.4 },
    ],
    draw(s, [a, b, c]) {
      const [l, r, z] = ends(s), half = (i: number) => rand(i + 9) < 0.55; s.note('Your device', [l[0], l[1] + 22]); s.note('Your friend’s', [r[0], r[1] + 22]); s.file(l, () => 1, z)
      const t = (i: number) => half(i) ? ease(a, rand(i + 1) * 0.35, rand(i + 1) * 0.35 + 0.4) : ease(c, 0.2 + rand(i + 1) * 0.35, 0.55 + rand(i + 1) * 0.35); pieces.forEach(i => inside(s, l, r, z, i, t(i))); s.file(r, i => t(i) >= 1 ? 1 : 0, z)
      const cut = ease(a, 0.85, 1) * (1 - ease(c, 0, 0.2)), m: Spot = [(l[0] + r[0]) / 2, (l[1] + r[1]) / 2]; s.cross(m, cut, 4); s.note('no connection', [m[0], m[1] + 10], cut)
    },
  },
  {
    name: 'You’ve gone offline',
    steps: [
      { title: 'It’s in a group', text: 'You sent a video to a group, Maya already has it, and now your device is off.', secs: 2.8 },
      { title: 'Maya can help', text: 'Leo’s phone can ask hers, if she has the whole file, her app is open and she’s on Wi-Fi.', secs: 3.2 },
      { title: 'The same file', text: 'The fingerprints came from you, so Maya’s device can’t slip in something else.', secs: 3.2 },
    ],
    draw(s, [a, b, c]) {
      const [you, maya, leo, z] = (s.tall ? [[22, 40], [70, 40], [46, 120], 5.4] : [[28, 36], [86, 36], [144, 36], 6.4]) as [Spot, Spot, Spot, number], off = ease(a, 0.5, 0.8), low = s.tall ? 17 : 19
      s.file(you, () => 1 - off * 0.85, z, 'blue'); s.note(off > 0.5 ? 'You, offline' : 'You', [you[0], you[1] + low]); s.file(maya, () => 1, z); s.note('Maya', [maya[0], maya[1] + low])
      const t = (i: number) => i < 8 ? ease(b, 0.35 + rand(i + 4) * 0.2, 0.75 + rand(i + 4) * 0.25) : ease(c, rand(i + 4) * 0.15, 0.4 + rand(i + 4) * 0.2); pieces.forEach(i => inside(s, maya, leo, z, i, t(i))); s.file(leo, i => t(i) >= 1 ? 1 : 0, z); s.note('Leo', [leo[0], leo[1] + low])
      s.knock(leo, maya, ease(b, 0.02, 0.35)); s.tick([leo[0] + (s.tall ? 20 : 0), leo[1] - (s.tall ? 0 : 19)], ease(c, 0.72, 0.9))
    },
  },
]
