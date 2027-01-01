type Inside = (x: number, y: number) => boolean
/** How far a spot is from a line. */
export const off = (x: number, y: number, ax: number, ay: number, bx: number, by: number) => { const dx = bx - ax, dy = by - ay, k = Math.min(1, Math.max(0, ((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy))); return Math.hypot(x - ax - dx * k, y - ay - dy * k) }
export const key: Inside = (x, y) => { const d = Math.hypot(x + 18, y); return d < 12 && Math.hypot(x + 21, y) > 4 || Math.abs(y) < 2.3 && x > -8 && x < 29 || y > 0 && (x > 15 && x < 19.5 && y < 9 || x > 24 && x < 29 && y < 7) }
export const lock: Inside = (i, j) => j > -5 ? Math.hypot(Math.max(0, Math.abs(i) - 11), Math.max(0, Math.abs(j - 7.5) - 8.5)) <= 4 && Math.hypot(i, j - 5) > 2.6 && !(Math.abs(i) < 1.1 && j > 5 && j < 12) : (j > -10 ? Math.abs(Math.abs(i) - 8.2) < 1.9 : Math.abs(Math.hypot(i, j + 10) - 8.2) < 1.9)
export const eye: Inside = (x, y) => { const lid = 15 * Math.cos(x / 27 * 1.5708), cut = (y * 27 - x * 20) / 33.6; if (Math.abs(x) < 27 && off(x, y, -21, -18, 21, 18) < 1.7) return true; if (Math.abs(x) > 27 || cut > -3.6 && cut < 3.6) return false; return Math.abs(Math.abs(y) - lid) < 1.7 || Math.hypot(x, y) < 6.4 }
export const code: Inside = (x, y) => off(x, y, -17, -13, -30, 0) < 2.1 || off(x, y, -30, 0, -17, 13) < 2.1 || off(x, y, 17, -13, 30, 0) < 2.1 || off(x, y, 30, 0, 17, 13) < 2.1 || off(x, y, 5, -16, -5, 16) < 2.1
/** An open eye, drawn heavier because it's only used small. */
export const watch: Inside = (x, y) => Math.abs(x) < 29 && (Math.abs(Math.abs(y) - 16 * Math.cos(x / 29 * 1.5708)) < 2.6 || Math.hypot(x, y) < 7)
