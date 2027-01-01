import './hero'
import { ease, type Pen } from './dots'
import { iphone, morph, system } from './morph'
import { code, eye, key, lock } from './shapes'

const name = ['Android', 'Mac', 'Windows', 'Linux'][system()], get = document.querySelector<HTMLAnchorElement>('#get')!
if (!iphone()) { get.textContent = `Get it for ${name}`; get.href = `/download/#${name.toLowerCase()}` }

const X = 36, Y = 28
const pictures: ((p: Pen) => void)[] = [
  p => p.shape('key', 62, 26, key, X, Y, 'blue'),
  p => { p.shape('lock', 30, 44, lock, X - 17, Y, 'ink', 0.9); p.shape('lock', 30, 44, lock, X + 17, Y, 'blue') },
  p => { const at = [...Array(9).keys()].map(i => [X + Math.cos(i / 9 * 6.283 - 1.57) * 21, Y + Math.sin(i / 9 * 6.283 - 1.57) * 21] as [number, number]); p.ring(X, Y, 21, 21, 'faint', 1, 0.2); at.forEach((s, i) => p.relay(s, [1, 2, 3].includes(i) ? 1 : 0, i === 6 ? 1 : 0, 1.15)); for (const i of [1, 2, 3]) p.line([X, Y], at[i], 'sky', 0.9); p.message(X, Y, 1, 2, 0.9) },
  p => { const late = new Map([[3, [9, -4]], [7, [13, 1]], [16, [-12, 5]], [11, [10, 6]]]); for (let i = 0; i < 20; i++) { const [dx, dy] = late.get(i) ?? [0, 0]; p.box(X + (i % 4 - 1.5) * 8.2 + dx, Y + (Math.floor(i / 4) - 2) * 8.2 + dy, 6.8, 6.8, 1.4, dx ? 'sky' : 'blue', dx ? 0.75 : 1, true) } },
  p => p.shape('eye', 64, 46, eye, X, Y, 'blue'),
  p => p.shape('code', 66, 40, code, X, Y, 'blue'),
]
const list = document.querySelector<HTMLElement>('.why ul')!, rows = [...list.children] as HTMLElement[], art = morph(document.querySelector('#why')!, 72, 56, 0.9), calm = matchMedia('(prefers-reduced-motion: reduce)')
const parts = rows.map((row, i) => ({ row, button: row.querySelector('button')!, box: row.querySelector<HTMLElement>('.more')!, text: row.querySelector<HTMLElement>('.more p')!, time: row.querySelector<HTMLElement>('.time')!, tall: 0, k: i ? 0 : 1, v: 0 }))
let stay = 7
let now = 0, spent = 0, last = 0, going = false, inView = false
/** The room, the words and the time line are all drawn from here, a frame at a time. */
function tick(t: number) {
  const gone = Math.min(0.05, (t - last) / 1000); last = t
  parts.forEach((p, i) => {
    const to = i === now ? 1 : 0, moving = p.k !== to
    if (moving) { const a = 64 * (to - p.k) - 16 * p.v; p.v += a * gone; p.k += p.v * gone; if (calm.matches || Math.abs(to - p.k) < 0.002 && Math.abs(p.v) < 0.02) { p.k = to; p.v = 0 } place(p) }
    p.time.style.width = to && !calm.matches ? `${Math.min(1, spent / stay) * 100}%` : '0'
  })
  if (!calm.matches && !list.querySelector(':focus-visible') && (spent += gone) >= stay) { stay = 7; show((now + 1) % rows.length) }
  if (inView && !document.hidden) requestAnimationFrame(tick); else going = false
}
const place = (p: typeof parts[0]) => { p.box.style.height = `${p.k * p.tall}px`; p.text.style.opacity = String(p.k); p.text.style.transform = `translateY(${(p.k - 1) * 16}px)` }
const run = () => { if (!going) { going = true; last = performance.now(); requestAnimationFrame(tick) } }
function show(i: number) { spent = 0; if (i === now) return; now = i; parts.forEach((p, k) => { p.row.classList.toggle('open', k === i); p.button.ariaExpanded = String(k === i); p.box.inert = k !== i }); art.show(pictures[i]); run() }
parts.forEach((p, i) => { p.button.onclick = () => { stay = 21; show(i) } }); art.show(pictures[0])
new IntersectionObserver(all => { inView = all.at(-1)!.isIntersecting; run() }, { threshold: 0.2 }).observe(list); document.addEventListener('visibilitychange', run)
const room = () => { for (const p of parts) { p.tall = p.text.offsetHeight; place(p) } list.style.minHeight = `${parts.reduce((n, p) => n + p.button.offsetHeight + 5, 0) + Math.max(...parts.map(p => p.tall))}px` }
addEventListener('resize', room); document.fonts.ready.then(room)

// The small chat you can touch.
const tap = document.querySelector<HTMLElement>('#tap')!, chip = tap.querySelector<HTMLButtonElement>('.chip')!, faces = ['❤️', '😂', '🔥', '👍', '😮']
let face = 0
chip.onclick = () => { face = (face + 1) % faces.length; chip.firstChild!.textContent = faces[face]; if (!matchMedia('(prefers-reduced-motion: reduce)').matches) chip.animate([{ scale: 0.6 }, { scale: 1.18, offset: 0.5 }, { scale: 1 }], { duration: 340, easing: 'ease-out' }) }
const wave = tap.querySelector<HTMLInputElement>('.wave input')!, bars = [...tap.querySelectorAll<HTMLElement>('.wave i')], clock = tap.querySelector<HTMLElement>('.wave time')!
const scrub = (v: number) => { bars.forEach((b, i) => { b.style.opacity = String(0.32 + 0.68 * ease(v * bars.length, i - 0.2, i + 0.8)) }); clock.textContent = `0:${String(Math.round(14 * (1 - v)) || 14).padStart(2, '0')}` }
wave.oninput = () => scrub(+wave.value / 100)
wave.parentElement!.onpointermove = e => { if (e.pointerType !== 'mouse') return; const r = wave.getBoundingClientRect(), v = Math.min(1, Math.max(0, (e.clientX - r.left) / r.width)); wave.value = String(v * 100); scrub(v) }
scrub(0.36)
