import { describe, it, expect, vi } from 'vitest'
import { LiveFeed, mergePoints, runs, niceMax, smoothScale, backoffMs, wsUrl, KEEP_MS, GAP_MS, SILENCE_MS } from './live'

class FakeWS {
  static all = []
  constructor(url) { this.url = url; this.readyState = 0; this.sent = []; FakeWS.all.push(this) }
  send(s) { this.sent.push(JSON.parse(s)) }
  close() { this.readyState = 3 }
  open() { this.readyState = 1; this.onopen && this.onopen() }
  say(v) { this.onmessage && this.onmessage({ data: JSON.stringify(v) }) }
  drop() { this.readyState = 3; this.onclose && this.onclose() }
}

function make(extra = {}) {
  FakeWS.all = []
  let clock = 1_000_000
  const o = { url: 'wss://x/v1/t/a/admin/live', token: () => 'at_tok', site: () => '', WebSocketImpl: FakeWS, now: () => clock, ...extra }
  const f = new LiveFeed(o)
  return { f, adv: (ms) => { clock += ms }, ws: () => FakeWS.all[FakeWS.all.length - 1], clockNow: () => clock }
}

describe('pure helpers', () => {
  it('builds the socket address from the page address', () => {
    expect(wsUrl({ protocol: 'https:', host: 'wifi.example.com' }, 'my shop')).toBe('wss://wifi.example.com/v1/t/my%20shop/admin/live')
    expect(wsUrl({ protocol: 'http:', host: 'localhost:5173' }, 'a')).toBe('ws://localhost:5173/v1/t/a/admin/live')
  })
  it('keeps points ordered, unique, finite and recent', () => {
    const now = 1_000_000
    let s = mergePoints([], [[now - 3000, 5, 6], [now - 2000, 7, 8]], now)
    s = mergePoints(s, [[now - 2000, 99, 99], [now - 1000, NaN, 1], [now - 500, -4, 2], ['x'], null], now)
    expect(s.map((p) => p[0])).toEqual([now - 3000, now - 2000, now - 500])
    expect(s[2]).toEqual([now - 500, 0, 2]) // negatives are clamped, never drawn below the axis
    expect(mergePoints(s, [], now + KEEP_MS + 2500).length).toBe(0) // old points age out
  })
  it('draws a hole as a break, not a slope', () => {
    const r = runs([[0, 1, 1], [500, 1, 1], [500 + GAP_MS + 1, 1, 1], [4000, 1, 1]])
    expect(r.map((u) => u.length)).toEqual([2, 2])
    expect(runs([])).toEqual([])
  })
  it('scales to round numbers, grows at once and shrinks slowly', () => {
    expect(niceMax(0)).toBe(1000)
    expect(niceMax(1)).toBe(1)
    expect(niceMax(3_300_000)).toBe(5_000_000)
    expect(niceMax(10_000_000)).toBe(10_000_000)
    expect(smoothScale(1000, 5000)).toBe(5000)
    expect(smoothScale(10_000, 1000)).toBeCloseTo(9200)
    expect(smoothScale(1050, 1000)).toBe(1000)
  })
  it('backs off with jitter up to 30 s', () => {
    expect(backoffMs(0, () => 0.5)).toBe(1000)
    expect(backoffMs(3, () => 0.5)).toBe(8000)
    expect(backoffMs(20, () => 0.5)).toBe(30000)
    expect(backoffMs(2, () => 0)).toBe(3000)
    expect(backoffMs(2, () => 1)).toBe(5000)
  })
})

describe('LiveFeed', () => {
  it('authenticates with its first message and never puts the token in the address', () => {
    const { f, ws } = make()
    f.start()
    expect(ws().url).not.toContain('at_tok')
    ws().open()
    expect(ws().sent[0]).toEqual({ t: 'auth', token: 'at_tok' })
    ws().say({ t: 'ready', now: 5_000_000 })
    expect(f.status).toBe('live')
    expect(ws().sent[1]).toEqual({ t: 'sub', site: null })
    f.stop()
  })
  it('uses the server clock, whatever the browser clock says', () => {
    const { f, ws, clockNow } = make()
    f.start(); ws().open()
    ws().say({ t: 'ready', now: 5_000_000 })
    expect(f.serverNow()).toBe(5_000_000)
    ws().say({ t: 'snap', site: '', pts: [[4_999_000, 10, 20]] })
    expect(f.points).toEqual([[4_999_000, 10, 20]])
    expect(f.serverNow() - clockNow()).toBe(4_000_000)
    f.stop()
  })
  it('tells quiet from live, and silence is not zero', () => {
    const { f, ws, adv } = make()
    f.start(); ws().open()
    ws().say({ t: 'ready', now: 1_000_000 })
    ws().say({ t: 'p', pts: [[1_000_000, 1000, 100]] })
    expect(f.health()).toBe('live')
    adv(7000)
    ws().say({ t: 'hb', now: 1_007_000 })
    expect(f.health()).toBe('quiet') // heartbeats flow but the site sent nothing
    expect(f.points.length).toBe(1) // and nothing was invented
    f.stop()
  })
  it('ignores a snapshot for a site it is no longer watching', () => {
    let site = 'a'
    const { f, ws } = make({ site: () => site })
    f.start(); ws().open(); ws().say({ t: 'ready', now: 1_000_000 })
    site = 'b'; f.setSite()
    expect(ws().sent.at(-1)).toEqual({ t: 'sub', site: 'b' })
    ws().say({ t: 'snap', site: 'a', pts: [[999_000, 1, 1]] })
    expect(f.points).toEqual([])
    ws().say({ t: 'snap', site: 'b', pts: [[999_500, 2, 2]] })
    expect(f.points.length).toBe(1)
    f.stop()
  })
  it('reconnects after a drop, and after silence, with backoff', () => {
    vi.useFakeTimers()
    const { f, ws, adv } = make()
    f.start(); ws().open(); ws().say({ t: 'ready', now: 1_000_000 })
    const first = ws()
    first.drop()
    expect(f.status).toBe('reconnecting')
    vi.advanceTimersByTime(2000)
    expect(FakeWS.all.length).toBe(2)
    ws().open(); ws().say({ t: 'ready', now: 1_000_000 })
    expect(f.status).toBe('live')
    // a connection that looks open but is dead is replaced
    adv(SILENCE_MS + 1000)
    vi.advanceTimersByTime(2000)
    vi.advanceTimersByTime(2000)
    expect(FakeWS.all.length).toBe(3)
    f.stop(); vi.useRealTimers()
  })
  it('stops retrying when the session is no longer valid', () => {
    vi.useFakeTimers()
    const { f, ws } = make()
    f.start(); ws().open()
    ws().say({ t: 'error', code: 'unauthorised' })
    expect(f.status).toBe('denied')
    vi.advanceTimersByTime(120_000)
    expect(FakeWS.all.length).toBe(1)
    f.stop(); vi.useRealTimers()
  })
  it('does not even try without a token', () => {
    const { f } = make({ token: () => null })
    f.start()
    expect(FakeWS.all.length).toBe(0)
    expect(f.status).toBe('denied')
    f.stop()
  })
  it('survives garbage from the network', () => {
    const { f, ws } = make()
    f.start(); ws().open(); ws().say({ t: 'ready', now: 1_000_000 })
    ws().onmessage({ data: 'not json' })
    ws().onmessage({ data: '[1,2]' })
    ws().say({ t: 'p', pts: 'nope' })
    ws().say({ t: 'online', n: 'many' })
    expect(f.status).toBe('live')
    expect(f.points).toEqual([])
    expect(f.online).toBeNull()
    f.stop()
  })
})
