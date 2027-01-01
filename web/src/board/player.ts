import { stage as board } from './dots'
import { plans, Stage, type Case } from './kit'

const load = import.meta.glob<{ cases: Case[] }>('../topics/*.ts')
for (const root of document.querySelectorAll<HTMLElement>('[data-board]')) {
  const { cases } = await load[`../topics/${root.dataset.board}.ts`]()
  const canvas = root.querySelector('canvas')!, tall = () => canvas.clientWidth < 620
  const tabs = [...root.querySelectorAll<HTMLButtonElement>('[role=tab]')], lists = [...root.querySelectorAll<HTMLElement>('[role=tabpanel]')], play = root.querySelector<HTMLButtonElement>('.play')!, status = root.querySelector<HTMLElement>('.status'), touch = cases.find(c => c.touch)?.touch, switches = [...root.querySelectorAll<HTMLButtonElement>('.switch')]
  let now = 0, time = 0, playing = false
  const which = () => cases[now], total = () => which().steps.reduce((n, s) => n + s.secs, 0)
  const begin = (i: number) => which().steps.slice(0, i).reduce((n, s) => n + s.secs, 0)
  const step = () => { let i = 0; while (i < which().steps.length - 1 && time >= begin(i + 1) - 0.001) i++; return i }

  const { pen, wake: run, calm, paint } = board(canvas, {
    shape: () => { const p = tall() ? plans.tall : plans.wide; return [p.cols, p.rows] },
    draw(_, gone) {
      stage.plan = tall() ? plans.tall : plans.wide; stage.now += gone
      if (playing) { time = Math.min(which().touch && step() === 1 ? begin(2) - 0.02 : total(), time + gone); if (time >= total() || which().touch && time === begin(2) - 0.02) playing = false }
      draw(); return playing || !!which().touch || time < total()
    },
  })
  const stage: Stage = new Stage(pen, plans.wide)
  function draw() {
    which().draw(stage, which().steps.map((s, i) => Math.min(1, Math.max(0, (time - begin(i)) / s.secs))))
    const here = step(), ended = time >= total()
    lists[now].querySelectorAll<HTMLElement>('button').forEach((b, i) => { b.ariaCurrent = i === here ? 'step' : null; b.style.setProperty('--done', String(Math.min(1, Math.max(0, (time - begin(i)) / which().steps[i].secs)))) })
    const word = ended ? 'Play again' : playing ? 'Pause' : 'Play'
    if (play.ariaLabel !== word) { play.ariaLabel = word; play.dataset.state = ended ? 'again' : playing ? 'pause' : 'play' }
  }
  function tell() {
    switches.forEach((b, k) => { b.ariaPressed = String(stage.off.has(touch!.keys[k])) })
    if (status) status.textContent = which().touch ? touch!.status(stage.off.size) : ''
  }
  function show(i: number, focus = false) {
    now = i; time = calm.matches ? begin(1) - 0.01 : 0; stage.off.clear(); playing = !calm.matches
    tabs.forEach((tab, k) => { tab.ariaSelected = String(k === i); tab.tabIndex = k === i ? 0 : -1 }); lists.forEach((l, k) => { l.hidden = k !== i })
    if (focus) tabs[i].focus(); canvas.classList.toggle('touch', !!which().touch); canvas.ariaLabel = `${which().name}. ${which().steps.map(s => s.title).join(', ')}.`
    tell(); run()
  }
  const jump = (i: number) => { const end = begin(i) + which().steps[i].secs; time = calm.matches ? end - 0.01 : begin(i); playing = !calm.matches; run() }

  tabs.forEach((tab, i) => {
    tab.onclick = () => show(i)
    tab.onkeydown = e => { const d = { ArrowRight: 1, ArrowLeft: -1 }[e.key]; if (d) { e.preventDefault(); show((i + d + tabs.length) % tabs.length, true) } }
  })
  lists.forEach(l => l.querySelectorAll('button').forEach((b, i) => { b.onclick = () => jump(i) }))
  play.onclick = () => { if (calm.matches) return jump((step() + 1) % which().steps.length); if (time >= total()) { time = 0; playing = true } else if (which().touch && time === begin(2) - 0.02) { time = begin(2); playing = true } else playing = !playing; run() }
  if (touch) {
    const near = (e: MouseEvent) => { const r = canvas.getBoundingClientRect(), k = stage.plan.cols / r.width, x = (e.clientX - r.left) * k, y = (e.clientY - r.top) * k; return touch.keys.find(i => touch.at(stage, i).some(([a, b]) => Math.hypot(a - x, b - y) < 8)) }
    const flip = (i: number) => { stage.off.has(i) ? stage.off.delete(i) : stage.off.add(i); if (step() !== 1) { time = calm.matches ? begin(2) - 0.02 : begin(1); playing = !calm.matches } tell(); run(); if (calm.matches) paint() }
    root.querySelector<HTMLButtonElement>('.wake')!.onclick = () => jump(2)
    canvas.onmousemove = e => { canvas.style.cursor = which().touch && near(e) !== undefined ? 'pointer' : '' }
    canvas.onclick = e => { const i = near(e); if (which().touch && i !== undefined) flip(i) }
    switches.forEach((b, k) => { b.onclick = () => flip(touch.keys[k]) })
  }

  show(0); Object.assign(root, { board: { all: () => cases.map(c => c.steps.map((_, k) => c.steps.slice(0, k + 1).reduce((n, x) => n + x.secs, 0) - 0.12 * c.steps[k].secs)), go: (i: number, t: number) => { show(i); time = t; playing = false; paint() }, seek: (t: number) => { time = stage.now = t; playing = false; paint() } } })
}
