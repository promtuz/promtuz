import { type Pen } from './dots'
import { copyButtons, morph, system, tabs } from './morph'

const COLS = 72, ROWS = 56, x = COLS / 2, y = ROWS / 2, art = morph(document.querySelector('#device')!, COLS, ROWS)
const shapes: Record<string, (p: Pen) => void> = {
  phone(p) { p.phone(x, y - 1); p.message(x + 2.5, y + 7, 0, 0) },
  laptop(p) { p.laptop(x, y); p.message(x + 12, y + 1, 0, 0, 0.8) },
  window(p) { screen(p); for (const [i, j] of [[-1, -1], [1, -1], [-1, 1], [1, 1]]) p.box(x - 13 + i * 4, y - 4 + j * 4, 7, 7, 0.6, 'sky', 0.75, true) },
  tower(p) { screen(p); p.box(x - 12, y - 14, 15, 1, 0.5, 'blue', 1, true); p.box(x - 16, y - 10, 7, 1, 0.5, 'soft', 0.8, true); p.box(x - 9, y - 6, 21, 1, 0.5, 'soft', 0.5, true); p.box(x - 18, y - 2, 3, 1, 0.5, 'blue', 1, true) },
}
function screen(p: Pen) { p.box(x, y - 4, 53, 33, 3, 'ink', 0.85); p.box(x, y + 15, 9, 5, 0, 'ink', 0.5, true); p.box(x, y + 18.5, 23, 1.6, 0.8, 'ink', 0.85, true); p.message(x + 14, y - 1, 0, 0) }
const list = [...document.querySelectorAll<HTMLButtonElement>('.systems button')]
const show = tabs(list, i => art.show(shapes[list[i].dataset.shape!]))
const asked = list.findIndex(b => b.id === `for-${location.hash.slice(1)}`); show(asked < 0 ? system() : asked); copyButtons()

// The 256 bits of a file's SHA-256, one dot each, from the middle outwards.
const check = document.querySelector<HTMLElement>('#check')!, known = JSON.parse(check.dataset.files!) as { sha: string; what: string }[], say = check.querySelector<HTMLElement>('.verdict')!, input = check.querySelector('input')!, flower = morph(check.querySelector('canvas')!, 44, 44, 1)
const bits = (sha: string) => [...sha].flatMap(c => [8, 4, 2, 1].map(b => !!(parseInt(c, 16) & b)))
const bloom = (on: (i: number) => 0 | 1 | 2) => flower.show(p => { for (let i = 0; i < 256; i++) { const r = Math.sqrt(i + 0.6) * 1.25, a = i * 2.39996, k = on(i); p.dot(22 + Math.cos(a) * r, 22 + Math.sin(a) * r, k === 2 ? 'blue' : k ? 'red' : 'soft', k ? 1 : 0.55, k ? 0.62 : 0.26) } })
const idle = () => bloom(() => 0); idle()
let turn = 0, noise = 0
const calm = matchMedia('(prefers-reduced-motion: reduce)')
async function test(file: File) {
  const mine = ++turn; clearInterval(noise); check.dataset.state = 'busy'; say.textContent = `Reading ${file.name}`
  if (!calm.matches) noise = window.setInterval(() => bloom(() => Math.random() > 0.5 ? 2 : 0), 420)
  try {
    const sum = [...new Uint8Array(await crypto.subtle.digest('SHA-256', await file.arrayBuffer()))].map(b => b.toString(16).padStart(2, '0')).join('')
    await new Promise(r => setTimeout(r, 700)); if (mine !== turn) return
    const hit = known.find(k => k.sha === sum), got = bits(sum)
    clearInterval(noise); bloom(i => got[i] ? (hit ? 2 : 1) : 0); check.dataset.state = hit ? 'good' : 'bad'
    say.innerHTML = '<b></b><span></span>'; say.firstElementChild!.textContent = hit ? 'It’s the real one' : 'This isn’t one of our current files'
    say.lastElementChild!.textContent = hit ? `${hit.what}, exactly as we released it.` : 'It may be an older version, or something changed on the way. To be safe, download it again from this page.'
  } catch { if (mine === turn) { check.dataset.state = 'bad'; say.textContent = 'Your browser couldn’t read that file. Try again, or compare the fingerprint by hand.'; idle() } } finally { if (mine === turn) clearInterval(noise) }
}
input.onchange = () => { if (input.files?.[0]) test(input.files[0]); input.value = '' }
const over = (on: boolean) => check.classList.toggle('over', on)
addEventListener('dragover', e => { if (e.dataTransfer?.types.includes('Files')) { e.preventDefault(); over(true) } }); addEventListener('dragleave', e => { if (!e.relatedTarget) over(false) })
addEventListener('drop', e => { if (!e.dataTransfer?.types.includes('Files')) return; e.preventDefault(); over(false); const f = e.dataTransfer.files[0]; if (f) { check.scrollIntoView({ block: 'center', behavior: calm.matches ? 'auto' : 'smooth' }); test(f) } })
