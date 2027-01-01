import { encode } from 'uqr'
import { mix, rand, SIZE, stage, type Spot } from './dots'
import { copyButtons, iphone as apple } from './morph'

const $ = (id: string) => document.getElementById(id)!
const root = $('link'), kind = root.dataset.kind!, pair = kind === 'pair', code = location.hash.slice(1) || (pair && new URLSearchParams(location.search).get('i')) || ''
type Card = { name: string; until: number }
/** The public parts of a link: a key, a name, and for an invite when it ends. Only the app can check the signature. */
function read(): Card | null {
  try {
    const bytes = Uint8Array.from(atob(code.replace(/-/g, '+').replace(/_/g, '/')), c => c.charCodeAt(0))
    let at = 0
    const take = (n: number) => { if (at + n > bytes.length) throw 0; return bytes.slice(at, at += n) }
    const number = () => { let n = 0, by = 1, b; do { b = take(1)[0]; n += (b & 127) * by; by *= 128 } while (b > 127); return n }
    take(32); const name = new TextDecoder('utf-8', { fatal: true }).decode(take(number())).trim()
    if (!name || [...name].length > 32) return null
    if (!pair) return bytes.length - at > 150 && bytes.length <= 512 ? { name, until: Infinity } : null
    take(number()); const until = number()
    return take(number()).length === 64 && at === bytes.length ? { name, until } : null
  } catch { return null }
}
const card = read(), ua = navigator.userAgent, android = /android/i.test(ua), iphone = apple(), sound = /^[\w-]{1,1400}$/.test(code), mac = /Mac/.test(ua)
const WHOLE = 10 * 60e3, left = () => card ? Math.max(0, card.until - Date.now()) : 0
let letters: Spot[] = [], now = 0, state = ''
function tell() {
  const was = state, ms = left(), good = ms > 0, lead = $('lead'); state = !card ? 'broken' : good ? 'good' : 'over'
  if (good) {
    const s = Math.ceil(ms / 1000), far = `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`
    lead.textContent = pair ? `Invites don’t last long. This one works for another ${ms > WHOLE ? 'while' : far}.` : 'Add them as a contact and say hello. They choose whether to answer.'
  }
  if (state === was) return
  lead.ariaLive = pair && good ? 'off' : 'polite'
  $('title').textContent = !card ? sound ? 'We can’t read this link' : 'This link is incomplete' : good ? (pair ? `${card.name} wants to chat with you` : `${card.name} is on Promtuz`) : 'This invite has run out'
  if (!card) lead.textContent = sound ? 'This page can’t read it, but the app might. If that doesn’t work either, ask for the link again and copy all of it.' : 'Part of it went missing on the way. Ask for it again, and copy all of it.'
  else if (!good) lead.textContent = `Ask ${card.name} for a new one. If your clock is wrong, the app can still try this one.`
  $('ways').hidden = !sound || iphone; $('fresh').hidden = !good || iphone; $('iphone').hidden = !good || !iphone; $('scan').hidden = !good || android || iphone
}
const open = $('open') as HTMLAnchorElement, whole = `https://promtuz.dev/${kind}#${code}`
if (sound) {
  const safe = encodeURIComponent(code), { data, size } = encode(whole, { ecc: 'M', border: 0 })
  open.href = android && pair ? `intent://pair?i=${safe}#Intent;scheme=promtuz;end` : `promtuz://${kind}#${safe}`
  $('qr').innerHTML = `<svg viewBox="-2 -2 ${size + 4} ${size + 4}" role="img" aria-label="Code to scan"><path d="${data.flatMap((row, y) => row.map((on, x) => on ? `M${x} ${y}h1v1h-1z` : '')).join('')}"/></svg>`
  open.hidden = !android && !mac
  $('stuck').innerHTML = android ? 'Nothing happened? Promtuz may not be installed here yet.' : `${mac ? 'Nothing happened? ' : ''}<button>Copy the link</button> and paste it in the app, under Add contact.`
  const copy = $('stuck').querySelector('button'); if (copy) copy.dataset.copy = whole
}
copyButtons()
if (code && !location.hash) history.replaceState(null, '', `/${kind}/#${code}`)
addEventListener('hashchange', () => location.reload())

// Their initials in the middle, and around them one dot for every five seconds the invite has left.
const COLS = 64, N = 120
function spell() {
  const sheet = document.createElement('canvas'), side = 66, pen = sheet.getContext('2d', { willReadFrequently: true })!; sheet.width = sheet.height = side
  const text = card ? card.name.split(/\s+/).slice(0, 2).map(w => [...w][0].toUpperCase()).join('') : '?'
  pen.font = `700 ${text.length > 1 ? 30 : 38}px Commons, system-ui, sans-serif`; pen.textAlign = 'center'; pen.textBaseline = 'middle'; pen.fillText(text, side / 2, side / 2 + 2)
  const { data } = pen.getImageData(0, 0, side, side); letters = []
  for (let y = 0; y < side; y++) for (let x = 0; x < side; x++) { const u = (x + 0.5) / side * 2 - 1, v = (y + 0.5) / side * 2 - 1; if (Math.abs(u) ** 4.4 + Math.abs(v) ** 4.4 < 1 && data[(y * side + x) * 4 + 3] < 128) letters.push([u * 19, v * 19]) }
}
const art = stage(root.querySelector('canvas')!, { shape: () => [COLS, COLS], draw(pen, gone) {
  now += gone; const t = art?.calm.matches ? 1 : Math.min(1, now / 1.3), on = state === 'good', share = Math.min(1, left() / WHOLE)
  letters.forEach(([x, y], i) => {
    const u = 1 - (1 - Math.min(1, Math.max(0, t * 1.5 - rand(i) * 0.5))) ** 3, a = rand(i + 9) * 6.283, far = 27 + rand(i + 5) * 5
    pen.dot(32 + mix(Math.cos(a) * far, x, u), 32 + mix(Math.sin(a) * far, y, u), on ? 'blue' : 'soft', on ? u : u * 0.6, SIZE * 1.08)
  })
  for (let i = 0; i < N; i++) { const a = i / N * 6.283 - 1.5708, lit = on && i < share * N; pen.dot(32 + Math.cos(a) * 29.5, 32 + Math.sin(a) * 29.5, lit ? 'blue' : 'faint', t, lit ? 0.42 : 0.24) }
  return t < 1
} })
spell(); tell(); document.fonts.load('700 30px Commons').then(() => { spell(); art.paint(); art.wake() })
if (pair && state === 'good') {
  const beat = setInterval(() => { tell(); art.calm.matches ? art.paint() : art.wake(); if (state !== 'good') clearInterval(beat) }, 1000)
}
if (android && pair && sound) location.replace(open.href)
