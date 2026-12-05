// Real-time link speed from the platform, over one WebSocket.
//
// Protocol (see api/src/live.rs for the server side):
//   client -> {"t":"auth","token":"at_..."}   first message, within 5 s (the token is never put in the URL)
//   client -> {"t":"sub","site":"<slug>"|null} one site, or all sites summed
//   server -> ready | snap{pts} | p{pts} | online{n} | hb | error{code}
//   a point is [server_ms, download_bps, upload_bps]
//
// Design rules (each one exists because the opposite looked fine in a demo and failed in real life):
//  * Time on the chart is SERVER time. The browser's clock may be minutes wrong; we keep an offset.
//  * Silence is not "zero". If points stop arriving the chart shows a gap, and the status says why.
//  * A heartbeat arrives every 5 s. No message at all for 15 s means the connection is dead even if the
//    browser has not noticed (phones, sleeping laptops, proxies), so we reconnect.
//  * Reconnects back off with jitter so a restart of the server is not followed by a stampede.
//  * "unauthorised" / "forbidden" stop everything: retrying with a dead token only hammers the server.

export const KEEP_MS = 130_000 // slightly more than the 2-minute window the server sends
export const SILENCE_MS = 15_000 // no message at all for this long: connection is dead
export const QUIET_MS = 6_000 // connection fine but the site has sent nothing for this long
export const GAP_MS = 2_500 // a hole bigger than this between two points is drawn as a break

export function wsUrl(loc, tenant) {
  const proto = loc.protocol === 'https:' ? 'wss:' : 'ws:'
  return `${proto}//${loc.host}/v1/t/${encodeURIComponent(tenant)}/admin/live`
}

/** Seconds to wait before reconnect attempt `n` (0-based): 1, 2, 4, 8, 16, 30 s, each randomised +-25%. */
export function backoffMs(n, rand = Math.random) {
  const base = Math.min(30_000, 1000 * 2 ** Math.min(n, 5))
  return Math.round(base * (0.75 + rand() * 0.5))
}

/** Merge new points into a series: ordered, no repeats, nothing older than KEEP_MS. Pure. */
export function mergePoints(have, add, serverNow) {
  const out = have.slice()
  let last = out.length ? out[out.length - 1][0] : -Infinity
  for (const p of add) {
    if (!Array.isArray(p) || p.length < 3 || !Number.isFinite(p[0]) || !Number.isFinite(p[1]) || !Number.isFinite(p[2])) continue
    if (p[0] <= last) continue
    out.push([p[0], Math.max(0, p[1]), Math.max(0, p[2])])
    last = p[0]
  }
  const cut = serverNow - KEEP_MS
  let i = 0
  while (i < out.length && out[i][0] < cut) i++
  return i ? out.slice(i) : out
}

/** Split points into runs with no hole bigger than GAP_MS, so a dead link is drawn as a break, not a slope. */
export function runs(points) {
  const out = []
  let cur = []
  for (const p of points) {
    if (cur.length && p[0] - cur[cur.length - 1][0] > GAP_MS) { out.push(cur); cur = [] }
    cur.push(p)
  }
  if (cur.length) out.push(cur)
  return out
}

/** A round upper limit above `v`: 1, 2, 5 x 10^n bits/s. */
export function niceMax(v) {
  if (!(v > 0)) return 1000
  const e = 10 ** Math.floor(Math.log10(v))
  for (const m of [1, 2, 5, 10]) if (m * e >= v) return m * e
  return 10 * e
}

/**
 * Autoscale that grows at once (a spike is never clipped) and shrinks slowly (the chart does not jump about).
 * `prev` is the previous scale; `want` is niceMax of what is visible now.
 */
export function smoothScale(prev, want) {
  if (!prev || want >= prev) return want
  return Math.max(want, prev * 0.92)
}

export class LiveFeed {
  /**
   * @param {object} o
   * @param {string} o.url
   * @param {() => string|null} o.token   current staff token
   * @param {() => string} o.site         '' for all sites
   * @param {Function} [o.WebSocketImpl]  for tests
   * @param {() => number} [o.now]        local clock, for tests
   * @param {(setTimeoutImpl) => void} [o.setTimer]
   * @param {() => void} [o.onChange]     something changed (points, status, online)
   */
  constructor(o) {
    this.o = o
    this.WS = o.WebSocketImpl || (typeof WebSocket !== 'undefined' ? WebSocket : null)
    this.now = o.now || (() => Date.now())
    this.points = []
    this.online = null
    this.status = 'connecting' // connecting | live | reconnecting | denied
    this.offset = 0 // serverNow - localNow
    this.lastMsg = 0
    this.attempt = 0
    this.ws = null
    this.stopped = true
    this.timers = new Set()
    this.reason = ''
  }

  serverNow() { return this.now() + this.offset }

  /** 'live' = data is flowing; 'quiet' = connected but the site sent nothing lately; others as `status`. */
  health() {
    if (this.status !== 'live') return this.status
    const last = this.points.length ? this.points[this.points.length - 1][0] : 0
    return this.serverNow() - last > QUIET_MS ? 'quiet' : 'live'
  }

  start() {
    if (!this.stopped) return
    this.stopped = false
    this.attempt = 0
    this.#connect()
    this.#every(2000, () => this.#watchdog())
  }

  stop() {
    this.stopped = true
    for (const t of this.timers) { clearTimeout(t); clearInterval(t) }
    this.timers.clear()
    this.#close()
  }

  setSite() {
    // Changing site: forget the old picture at once (never show one site's line under another's name).
    this.points = []
    this.online = null
    this.#send({ t: 'sub', site: this.o.site() || null })
    this.#changed()
  }

  /** Resume after the tab was hidden or the machine slept. */
  wake() {
    if (this.stopped) return
    if (!this.ws || this.ws.readyState > 1 || this.now() - this.lastMsg > SILENCE_MS) this.#reconnectSoon(0)
  }

  #every(ms, fn) { const t = setInterval(fn, ms); this.timers.add(t) }
  #later(ms, fn) { const t = setTimeout(() => { this.timers.delete(t); fn() }, ms); this.timers.add(t); return t }
  #changed() { try { this.o.onChange && this.o.onChange() } catch { /* a bad listener must not break the feed */ } }
  #send(v) { if (this.ws && this.ws.readyState === 1) { try { this.ws.send(JSON.stringify(v)) } catch { /* closes on its own */ } } }
  #close() { const w = this.ws; this.ws = null; if (w) { w.onopen = w.onmessage = w.onclose = w.onerror = null; try { w.close() } catch { /* already closed */ } } }

  #connect() {
    if (this.stopped || !this.WS) return
    const token = this.o.token()
    if (!token) { this.status = 'denied'; this.reason = 'unauthorised'; this.#changed(); return }
    this.status = this.attempt ? 'reconnecting' : 'connecting'
    this.#changed()
    let ws
    try { ws = new this.WS(this.o.url) } catch { this.#reconnectSoon(); return }
    this.ws = ws
    this.lastMsg = this.now()
    ws.onopen = () => { this.lastMsg = this.now(); this.#send({ t: 'auth', token }) }
    ws.onmessage = (ev) => this.#onMessage(ev && ev.data)
    ws.onclose = () => { if (this.ws === ws) { this.ws = null; this.#reconnectSoon() } }
    ws.onerror = () => { /* followed by onclose */ }
  }

  #reconnectSoon(delay) {
    if (this.stopped) return
    this.#close()
    if (this.status !== 'denied') this.status = 'reconnecting'
    this.#changed()
    if (this.status === 'denied') return
    const wait = delay ?? backoffMs(this.attempt++)
    this.#later(wait, () => this.#connect())
  }

  #watchdog() {
    if (this.stopped || !this.ws) return
    if (this.now() - this.lastMsg > SILENCE_MS) this.#reconnectSoon(0)
    else this.#changed() // lets the page notice "quiet" without a message
  }

  #onMessage(raw) {
    this.lastMsg = this.now()
    let m
    try { m = JSON.parse(raw) } catch { return }
    if (!m || typeof m.t !== 'string') return
    if (Number.isFinite(m.now)) this.offset = m.now - this.now()
    switch (m.t) {
      case 'ready':
        this.status = 'live'
        this.attempt = 0
        this.#send({ t: 'sub', site: this.o.site() || null })
        break
      case 'snap':
        // A snapshot for the site we are no longer looking at is stale: ignore it.
        if ((m.site || '') !== (this.o.site() || '')) return
        this.points = mergePoints([], Array.isArray(m.pts) ? m.pts : [], this.serverNow())
        break
      case 'p':
        this.points = mergePoints(this.points, Array.isArray(m.pts) ? m.pts : [], this.serverNow())
        break
      case 'online':
        if (Number.isFinite(m.n)) this.online = m.n
        break
      case 'error':
        this.reason = String(m.code || '')
        if (this.reason === 'unauthorised' || this.reason === 'forbidden') { this.status = 'denied'; this.#close() }
        else if (this.reason === 'unknown_site') { this.points = [] }
        break
      default: // hb and anything newer: only the arrival time matters
    }
    this.#changed()
  }
}
