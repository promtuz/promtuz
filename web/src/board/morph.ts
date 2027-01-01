import { mix, Pen, SIZE, stage, type Ink } from './dots'

type Bit = { x: number; y: number; ink: Ink; alpha: number; r: number }
/** A canvas whose picture is made of dots that travel to the next picture. */
export function morph(canvas: HTMLCanvasElement, cols: number, rows: number, secs = 0.8) {
  let from: Bit[] = [], to: Bit[] = [], seen: Bit[] = [], t = 1
  const board = stage(canvas, { shape: () => [cols, rows], draw(pen, gone) {
    if (!to.length) return false
    t = board?.calm.matches ? 1 : Math.min(1, t + gone / secs)
    seen = []
    for (let i = 0; i < Math.max(from.length, to.length); i++) {
      const b = to[i % to.length], a = from.length ? from[i % from.length] : b, u = 1 - (1 - Math.min(1, Math.max(0, t * 1.5 - b.x / cols * 0.5))) ** 3, puff = Math.sin(u * Math.PI) * 2.4, spare = i >= to.length
      if (spare && u > 0.98) continue
      const d = { x: mix(a.x, b.x, u) + Math.sin(i * 7.3) * puff, y: mix(a.y, b.y, u) + Math.cos(i * 4.1) * puff, ink: u < 0.5 ? a.ink : b.ink, alpha: mix(a.alpha, b.alpha, u) * (spare ? 1 - u : 1), r: mix(a.r, b.r, u) }
      seen.push(d); pen.dot(d.x, d.y, d.ink, d.alpha, d.r)
    }
    return t < 1
  } })
  return { show(draw: (pen: Pen) => void) {
    const bits: Bit[] = [], p = Object.create(board.pen) as Pen
    p.hand = { x: 0, y: 0, on: 0, vx: 0, vy: 0 }; p.dot = (x, y, ink, alpha = 1, r = SIZE) => { bits.push({ x, y, ink, alpha, r }) }
    draw(p); from = seen; to = bits; t = from.length ? 0 : 1; board.wake(); if (t === 1) board.paint()
  } }
}
/** Buttons that act as tabs, with arrow keys. */
export function tabs(list: HTMLButtonElement[], pick: (i: number) => void) {
  const show = (i: number, focus = false) => { list.forEach((tab, k) => { tab.ariaSelected = String(k === i); tab.tabIndex = k === i ? 0 : -1; document.getElementById(tab.getAttribute('aria-controls')!)!.hidden = k !== i }); if (focus) list[i].focus(); pick(i) }
  list.forEach((tab, i) => { tab.onclick = () => show(i); tab.onkeydown = e => { const d = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[e.key]; if (d) { e.preventDefault(); show((i + d + list.length) % list.length, true) } } })
  return show
}
export const iphone = () => /iPhone|iPad/i.test(navigator.userAgent) || /Mac/.test(navigator.userAgent) && navigator.maxTouchPoints > 1
export const system = () => { const me = navigator.userAgent; return /Android/.test(me) ? 0 : /Mac/.test(me) && navigator.maxTouchPoints < 2 ? 1 : /Windows/.test(me) ? 2 : /Linux|X11/.test(me) ? 3 : 0 }
export function copyButtons() { document.querySelectorAll<HTMLButtonElement>('[data-copy]').forEach(b => { b.onclick = async () => {
  try { await navigator.clipboard.writeText(b.dataset.copy!) } catch { prompt('Copy this', b.dataset.copy); return }
  const word = b.querySelector('em') ?? b, was = word.textContent; if (was === 'Copied') return; word.textContent = 'Copied'; setTimeout(() => { word.textContent = was }, 1600)
} }) }
