import { squircle } from './dots'
// Our two apps, drawn on canvases with their own colours, shapes and icons.
const themes = {
  dark: { page: '#101113', card: '#1A1C1F', high: '#232529', line: '#26282C', text: '#ECEDEF', muted: '#8E9196', accent: '#3CC8FF', fill: '#1C93F5', out: '#11384F', onOut: '#E3F6FF', in: '#1E2023' },
  light: { page: '#E8EBEE', card: '#FFFFFF', high: '#DCE0E4', line: '#E5E6E9', text: '#111214', muted: '#6B6F76', accent: '#0079C7', fill: '#0A86E0', out: '#D6F1FF', onOut: '#06324A', in: '#FFFFFF' },
}
let ink = themes.dark
const night = matchMedia('(prefers-color-scheme: dark)'), paintTheme = () => { ink = night.matches ? themes.dark : themes.light }
paintTheme(); night.addEventListener('change', paintTheme)
const FONT = 'system-ui, -apple-system, Inter, Roboto, sans-serif'
const icons = {
  back: 'M14.5 5.5L8.5 12L14.5 18.5',
  more: 'M12 6h.01M12 12h.01M12 18h.01',
  clip: 'M15.0886 6.70477L8.97302 12.8204C8.50932 13.2841 8.24882 13.913 8.24882 14.5688C8.24882 15.2245 8.50932 15.8534 8.97302 16.3171C9.43671 16.7808 10.0656 17.0413 10.7214 17.0413C11.3772 17.0413 12.0061 16.7808 12.4698 16.3171L19.0252 9.76166C19.8367 8.95019 20.2926 7.8496 20.2926 6.702C20.2926 5.55441 19.8367 4.45382 19.0252 3.64235C18.2138 2.83088 17.1132 2.375 15.9656 2.375C14.818 2.375 13.7174 2.83088 12.9059 3.64235L5.47568 11.0726C4.31685 12.2319 3.66596 13.8041 3.66614 15.4433C3.66632 17.0824 4.31756 18.6544 5.47664 19.8135C6.63572 20.9726 8.20771 21.6238 9.84689 21.624C11.4861 21.6242 13.0582 20.9733 14.2175 19.8145L20.3348 13.6972',
  mic: 'M8.75 5.875C8.75 4.08 10.205 2.625 12 2.625C13.795 2.625 15.25 4.08 15.25 5.875V11.375C15.25 13.17 13.795 14.625 12 14.625C10.205 14.625 8.75 13.17 8.75 11.375V5.875ZM5.75 10.75V11.625C5.75 15.077 8.548 17.875 12 17.875C15.452 17.875 18.25 15.077 18.25 11.625V10.75M12 17.875V21.375M8.875 21.375H15.125',
  sticker: 'M8.875 2.375H15.125C19.4583 2.375 21.625 4.54167 21.625 8.875V13C21.625 13.6667 21.3893 14.2357 20.9179 14.7071L14.7071 20.9179C14.2357 21.3893 13.6667 21.625 13 21.625H8.875C4.54167 21.625 2.375 19.4583 2.375 15.125V8.875C2.375 4.54167 4.54167 2.375 8.875 2.375ZM14 21.4163V17C14 15 15 14 17 14H21.4163M6.9 14.05C8.55 16.1 11.2 16.8 14.12 15.92M8.25 8.5h.01M14.5 8.5h.01',
}
const send = 'M3.29503 2.23348L21.6584 10.6875C22.1719 10.923 22.5 11.4364 22.5 12C22.5 12.5637 22.1719 13.077 21.6584 13.3125L3.29503 21.7666C3.12904 21.8437 2.94761 21.8823 2.76617 21.8823C2.06746 21.8823 1.5 21.3111 1.5 20.6084C1.5 20.4309 1.5386 20.2533 1.60809 20.0912L4.3875 13.8413C4.56892 13.4322 4.96268 13.1504 5.41048 13.1118L11.4596 12.5868C11.7645 12.5597 11.9961 12.3049 11.9961 12C11.9961 11.6951 11.7607 11.4403 11.4596 11.4132L5.41048 10.8883C4.96268 10.8497 4.56892 10.5717 4.3875 10.1587L1.60809 3.90885C1.5386 3.74672 1.5 3.56915 1.5 3.39157C1.5 2.689 2.06746 2.11768 2.76617 2.11768C2.94761 2.11768 3.12904 2.15628 3.29503 2.23348Z'

type Who = 'Mira' | 'Noor'
export const lines: { from: Who; text?: string; at: string }[] = [
  { from: 'Mira', text: 'That song is still in my head', at: '23:40' },
  { from: 'Noor', text: 'Told you. Goodnight', at: '23:41' },
  { from: 'Noor', text: 'You awake?', at: '4:12' },
  { from: 'Mira', text: 'Always', at: '4:12' },
  { from: 'Noor', text: 'I keep thinking about the lake', at: '4:13' },
  { from: 'Noor', at: '4:13' },
  { from: 'Mira', text: 'If we leave now', at: '4:14' },
  { from: 'Mira', text: 'we get the sunrise', at: '4:14' },
  { from: 'Noor', text: 'Picking you up in ten', at: '4:15' },
  { from: 'Mira', text: 'On my way down', at: '4:15' },
]
const faces: Record<string, [string, string, string]> = { Noor: ['NH', '#B4703F', '#96501F'], Mira: ['MC', '#CF5F74', '#B5415A'] }

/** Sizes of a chat in one app: its text, bubbles and the room around them. */
type Look = { text: number; small: number; tall: number; padX: number; r: number; near: number; tail: number; gap: number; group: number; photo: [number, number] }

export type Rect = { x: number; y: number; w: number; h: number }
export abstract class App {
  canvas = document.createElement('canvas')
  shown = lines.map(() => 1)
  /** How much of a message is missing, because it is still on its way as dots. */
  gone = lines.map(() => 0)
  /** Messages that have left, but aren't there yet. */
  away = new Set<number>()
  typing = 0
  draft = ''
  spots: Rect[] = lines.map(() => ({ x: 0, y: 0, w: 0, h: 0 }))
  protected pen = this.canvas.getContext('2d')!
  private scale = 1
  constructor(readonly w: number, readonly h: number, private me: Who, private look: Look) {}
  size(px: number) { this.scale = px / this.w; this.canvas.width = px; this.canvas.height = this.h * this.scale }
  protected abstract around(clock: number): void
  draw(clock: number) {
    const p = this.pen
    p.setTransform(this.scale, 0, 0, this.scale, 0, 0); p.clearRect(0, 0, this.w, this.h)
    this.around(clock)
  }
  protected box(x: number, y: number, w: number, h: number, r: number | number[], fill: string) { const p = this.pen; p.fillStyle = fill; p.beginPath(); squircle(p, x, y, w, h, r); p.fill() }
  protected say(text: string, x: number, y: number, size: number, fill: string, weight = 400, align: CanvasTextAlign = 'left') { const p = this.pen; p.font = `${weight} ${size}px ${FONT}`; p.fillStyle = fill; p.textAlign = align; p.textBaseline = 'middle'; p.fillText(text, x, y) }
  protected icon(name: keyof typeof icons, x: number, y: number, size: number, tint: string, wide = 1.75) {
    const p = this.pen; p.save(); p.translate(x - size / 2, y - size / 2); p.scale(size / 24, size / 24)
    p.strokeStyle = tint; p.lineWidth = name === 'more' ? 4 : wide; p.lineCap = p.lineJoin = 'round'; p.stroke(new Path2D(icons[name])); p.restore()
  }
  protected send(x: number, y: number, size: number) { const p = this.pen; p.save(); p.translate(x - size / 2, y - size / 2); p.scale(size / 24, size / 24); p.fillStyle = '#fff'; p.fill(new Path2D(send)); p.restore() }
  protected face(name: string, x: number, y: number, side: number) {
    const p = this.pen, [letters, top, low] = faces[name], e = side * 0.49, c = e * 0.3, fill = p.createLinearGradient(0, y, 0, y + side)
    fill.addColorStop(0, top); fill.addColorStop(1, low); p.fillStyle = fill; p.beginPath()
    p.moveTo(x + e, y); p.lineTo(x + side - e, y); p.bezierCurveTo(x + side - c, y, x + side, y + c, x + side, y + e)
    p.lineTo(x + side, y + side - e); p.bezierCurveTo(x + side, y + side - c, x + side - c, y + side, x + side - e, y + side)
    p.lineTo(x + e, y + side); p.bezierCurveTo(x + c, y + side, x, y + side - c, x, y + side - e)
    p.lineTo(x, y + e); p.bezierCurveTo(x, y + c, x + c, y, x + e, y); p.fill()
    this.say(letters, x + side / 2, y + side * 0.52, side / 2.6, '#fff', 600, 'center')
  }
  protected ticks(x: number, y: number, s: number, tint: string, both: boolean) {
    const p = this.pen; p.strokeStyle = tint; p.lineWidth = s * 0.14; p.lineCap = p.lineJoin = 'round'; p.beginPath()
    p.moveTo(x, y + s * 0.1); p.lineTo(x + s * 0.3, y + s * 0.4); p.lineTo(x + s, y - s * 0.42); if (both) { p.moveTo(x + s * 0.68, y + s * 0.4); p.lineTo(x + s * 1.38, y - s * 0.42) } p.stroke()
  }
  private lake(x: number, y: number, w: number, h: number) {
    const p = this.pen, far = y + h * 0.56, glow = p.createLinearGradient(0, y, 0, far), water = p.createLinearGradient(0, far, 0, y + h), sun = x + w * 0.66
    glow.addColorStop(0, '#33518F'); glow.addColorStop(0.6, '#C58BA0'); glow.addColorStop(1, '#FFCF9A'); water.addColorStop(0, '#D99C96'); water.addColorStop(1, '#22365F')
    p.fillStyle = glow; p.fillRect(x, y, w, h); p.fillStyle = '#FFF3D6'; p.beginPath(); p.arc(sun, far - h * 0.04, h * 0.1, 0, 7); p.fill()
    for (const [tint, lift, k] of [['#6E6F9E', 0.2, 1.3], ['#3E4C7C', 0.1, 2.1]] as const) { p.fillStyle = tint; p.beginPath(); p.moveTo(x, far); for (let i = 0; i <= 40; i++) p.lineTo(x + i / 40 * w, far - h * lift * (0.45 + 0.55 * Math.abs(Math.sin(i * 0.11 * k + k * 2)))); p.lineTo(x + w, far); p.fill() }
    p.fillStyle = water; p.fillRect(x, far, w, h); p.fillStyle = '#FFE9C4'
    for (let i = 0; i < 9; i++) { const wide = w * (0.05 + 0.03 * Math.abs(Math.sin(i * 2.3))) * (1 + i * 0.14); p.globalAlpha *= 0.9; p.fillRect(sun - wide / 2 + Math.sin(i * 1.7) * 3, far + h * (0.03 + i * 0.045), wide, h * 0.012) }
  }
  private bubble(x: number, y: number, w: number, h: number, mine: boolean, joinedUp: boolean, joinedDown: boolean) {
    const { r, near, tail } = this.look, p = this.pen, free = Math.min(r, h / 2), up = joinedUp ? near : free, down = joinedDown ? near : free
    p.beginPath()
    if (!tail || joinedDown) { squircle(p, x, y, w, h, mine ? [free, up, down, free] : [up, free, free, down]); return }
    // the tail of the phone app, from its own outline
    const s = tail / 12.5234, k = 0.5522848
    p.save(); if (!mine) { p.translate(2 * x + w, 0); p.scale(-1, 1) }
    p.moveTo(x, y + free); p.quadraticCurveTo(x, y, x + free, y); p.lineTo(x + w - up, y); p.quadraticCurveTo(x + w, y, x + w, y + up)
    p.lineTo(x + w, y + h - tail); p.bezierCurveTo(x + w, y + h - tail + 5.89745 * s, x + w + 6.42368 * s, y + h - tail + 11.3541 * s, x + w + 12.2834 * s, y + h)
    p.lineTo(x + free, y + h); p.bezierCurveTo(x + free * (1 - k), y + h, x, y + h - free * (1 - k), x, y + h - free); p.closePath(); p.restore()
  }
  protected chat(left: number, right: number, bottom: number, clock: number) {
    const p = this.pen, l = this.look, stamp = l.small * 2.5
    let y = bottom
    for (let i = lines.length - 1; i >= 0; i--) {
      const line = lines[i], on = this.shown[i], mine = line.from === this.me, up = lines[i - 1]?.from === line.from && i !== 2, down = lines[i + 1]?.from === line.from && i !== 1
      p.font = `400 ${l.text}px ${FONT}`
      const meta = stamp + (mine ? l.small * 1.75 : 0), w = line.text ? p.measureText(line.text).width + l.padX * 2 + l.small * 0.8 + meta : l.photo[0], h = line.text ? l.tall : l.photo[1]
      y -= (h + (down ? l.gap : l.group)) * Math.min(1, on)
      const x = mine ? right - w : left, grow = 0.75 + 0.25 * on
      this.spots[i] = { x, y, w, h }
      if (on > 0.01 && y > -h) {
        p.save(); p.globalAlpha = Math.min(1, on * 1.6) * (1 - this.gone[i])
        const ax = mine ? right : left; p.translate(ax, y + h); p.scale(grow, grow); p.translate(-ax, -y - h)
        const my = y + h - l.small * 1.05
        if (line.text) {
          this.bubble(x, y, w, h, mine, up, down); p.fillStyle = mine ? ink.out : ink.in; p.fill()
          this.say(line.text, x + l.padX, y + h / 2 + l.text * 0.04, l.text, mine ? ink.onOut : ink.text)
        } else {
          p.save(); p.beginPath(); squircle(p, x, y, w, h, [l.near, l.r, l.r, l.r]); p.clip(); this.lake(x, y, w, h); p.restore()
          this.box(x + w - meta - l.small * 1.3, my - l.small * 0.95, meta + l.small * 0.8, l.small * 1.75, l.small, '#0007')
        }
        this.say(line.at, x + w - l.padX - (mine ? l.small * 1.75 : 0), my, l.small, line.text ? (mine ? ink.onOut + '99' : ink.muted) : '#fff', 400, 'right')
        if (mine) this.ticks(x + w - l.padX - l.small * 1.3, my, l.small * 0.95, this.away.has(i) ? ink.onOut + '99' : ink.accent, !this.away.has(i))
        p.restore()
      }
      if (i === 2) { y -= l.tall * 0.95; p.globalAlpha = Math.min(1, on); this.box((left + right) / 2 - l.small * 2.6, y + l.tall * 0.1, l.small * 5.2, l.small * 2, l.small, ink.high); this.say('Today', (left + right) / 2, y + l.tall * 0.1 + l.small * 1.05, l.small, ink.muted, 500, 'center'); p.globalAlpha = 1 }
    }
    if (this.typing > 0.01) {
      const tall = l.tall * 0.9, w = tall * 1.6, top = bottom + 1
      p.globalAlpha = this.typing; this.box(left, top, w, tall, tall / 2, ink.in)
      for (let i = 0; i < 3; i++) { p.fillStyle = ink.muted; p.beginPath(); p.arc(left + w * (0.28 + i * 0.22), top + tall / 2 - Math.max(0, Math.sin(clock * 7 - i * 0.8)) * tall * 0.12, tall * 0.09, 0, 7); p.fill() }
      p.globalAlpha = 1
    }
  }
}

export class Phone extends App {
  constructor(w: number, h: number) { super(w, h, 'Mira', { text: 16, small: 11.5, tall: 35, padX: 12, r: 18, near: 6, tail: 8, gap: 2, group: 8, photo: [Math.min(272, w - 90), 168] }) }
  protected around(clock: number) {
    const p = this.pen, { w, h, draft } = this
    this.box(0, 0, w, h, 0, ink.page); this.chat(12, w - 12, h - 92 - 38 * this.typing, clock)
    const shade = p.createLinearGradient(0, 78, 0, 124); shade.addColorStop(0, ink.page); shade.addColorStop(1, ink.page + '00')
    p.fillStyle = ink.page; p.fillRect(0, 0, w, 78); p.fillStyle = shade; p.fillRect(0, 78, w, 46)
    this.say('4:15', 34, 29, 14.5, ink.text, 600)
    p.strokeStyle = ink.text; p.globalAlpha = 0.5; p.lineWidth = 1.2; p.beginPath(); squircle(p, w - 56, 23, 23, 12, 4); p.stroke(); p.globalAlpha = 1; this.box(w - 54, 25, 13, 8, 2.2, ink.text)
    this.icon('back', 24, 78, 24, ink.text, 2); this.face('Noor', 44, 58, 40)
    this.say('Noor Haddad', 95, 69, 17, ink.text, 600); this.say(this.typing > 0.4 ? 'typing…' : 'Online', 95, 89, 13, ink.accent); this.icon('more', w - 28, 78, 24, ink.text)
    const y = h - 82
    this.box(12, y, w - 24, 50, 25, ink.card); p.strokeStyle = '#7F8A9926'; p.lineWidth = 1; p.beginPath(); squircle(p, 12, y, w - 24, 50, 25); p.stroke()
    this.icon(draft ? 'clip' : 'sticker', 39, y + 25, 21, ink.muted); this.say(draft || 'Message', 64, y + 26, 16, draft ? ink.text : ink.muted)
    if (draft) { const end = p.measureText(draft).width; this.box(66 + end, y + 16, 1.8, 19, 1, ink.accent); this.box(w - 56, y + 6, 38, 38, 19, ink.fill); this.send(w - 36, y + 25, 18) }
    else { this.icon('clip', w - 80, y + 25, 20, ink.muted); this.icon('mic', w - 38, y + 25, 19, ink.muted) }
    this.box(w / 2 - 50, h - 16, 100, 4, 2, ink.text + '77')
  }
}
export class Desktop extends App {
  constructor(w: number, h: number) { super(w, h, 'Noor', { text: 15, small: 11.5, tall: 36, padX: 13, r: 18, near: 6, tail: 0, gap: 3, group: 12, photo: [300, 176] }) }
  protected around(clock: number) {
    const p = this.pen, { w, h, draft } = this, edge = w > 700 ? 36 : 20
    this.box(0, 0, w, h, 0, ink.page); this.chat(edge, w - edge, h - 72 - 40 * this.typing, clock)
    this.box(0, 0, w, 54, 0, ink.card); this.box(0, 53, w, 1, 0, ink.line)
    ;['#FF5F57', '#FEBC2E', '#28C840'].forEach((c, i) => { p.fillStyle = c; p.beginPath(); p.arc(22 + i * 21, 27, 6.4, 0, 7); p.fill() })
    this.face('Mira', 86, 10, 34); this.say('Mira Costa', 130, 20, 15.5, ink.text, 550); this.say(this.typing > 0.4 ? 'typing…' : 'Online', 130, 38, 11.5, ink.accent); this.icon('more', w - 26, 27, 19, ink.text)
    const y = h - 56
    this.box(edge, y, w - edge * 2, 42, 21, ink.card); p.strokeStyle = ink.line; p.lineWidth = 1.4; p.beginPath(); squircle(p, edge, y, w - edge * 2, 42, 21); p.stroke()
    this.icon('clip', edge + 22, y + 21, 19, ink.muted); this.say(draft || 'Message', edge + 46, y + 22, 15, draft ? ink.text : ink.muted)
    if (draft) this.box(edge + 48 + p.measureText(draft).width, y + 13, 1.6, 17, 1, ink.accent)
    this.icon('sticker', w - edge - 56, y + 21, 19, ink.muted); this.icon('mic', w - edge - 24, y + 21, 19, ink.muted)
  }
}
