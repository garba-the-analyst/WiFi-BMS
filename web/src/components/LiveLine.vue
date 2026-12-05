<template>
  <figure class="liveline" style="margin:0">
    <div class="row between" style="gap:10px;margin-bottom:6px;flex-wrap:wrap">
      <div class="row" style="gap:18px;flex-wrap:wrap">
        <span><i class="sw" style="background:var(--brand)"></i><span class="muted small">Download</span> <strong class="mono">{{ bps(shown.rx) }}</strong></span>
        <span><i class="sw" style="background:var(--warn)"></i><span class="muted small">Upload</span> <strong class="mono">{{ bps(shown.tx) }}</strong></span>
        <span v-if="feed.online !== null" class="muted small">{{ feed.online }} online</span>
      </div>
      <span :class="['chip', badge.cls]" role="status" :title="badge.hint">{{ badge.text }}</span>
    </div>
    <svg ref="svg" :viewBox="`0 0 ${W} ${height}`" width="100%" role="img" :aria-label="`Live internet speed, last 60 seconds. ${badge.text}.`" @mousemove="hover" @mouseleave="cursor = null" @touchmove.passive="hover" @touchend="cursor = null" style="touch-action:pan-y">
      <g v-for="(t, i) in ticks" :key="i">
        <line :x1="PL" :x2="W" :y1="y(t)" :y2="y(t)" stroke="var(--soft)" />
        <text :x="PL - 6" :y="y(t) + 4" text-anchor="end" font-size="11" fill="var(--muted)">{{ bps(t) }}</text>
      </g>
      <text v-for="s in [0, 20, 40, 60]" :key="s" :x="PL + ((W - PL) * (60 - s)) / 60" :y="height - 6" :text-anchor="s === 60 ? 'start' : s === 0 ? 'end' : 'middle'" font-size="11" fill="var(--muted)">{{ s === 0 ? 'now' : '-' + s + ' s' }}</text>
      <path v-for="(d, i) in areas" :key="'a' + i" :d="d" fill="var(--brand)" opacity="0.10" />
      <path v-for="(d, i) in lines.rx" :key="'r' + i" :d="d" fill="none" stroke="var(--brand)" stroke-width="2" stroke-linejoin="round" stroke-linecap="round" />
      <path v-for="(d, i) in lines.tx" :key="'t' + i" :d="d" fill="none" stroke="var(--warn)" stroke-width="2" stroke-linejoin="round" stroke-linecap="round" />
      <g v-if="cursorPoint"><line :x1="cursorPoint.x" :x2="cursorPoint.x" :y1="PT" :y2="base" stroke="var(--muted)" stroke-dasharray="3 3" /><circle :cx="cursorPoint.x" :cy="y(cursorPoint.p[1])" r="3.5" fill="var(--brand)" /><circle :cx="cursorPoint.x" :cy="y(cursorPoint.p[2])" r="3.5" fill="var(--warn)" /></g>
    </svg>
    <figcaption class="muted small" style="margin-top:4px">
      <template v-if="cursorPoint">{{ clock(cursorPoint.p[0]) }}: download {{ bps(cursorPoint.p[1]) }}, upload {{ bps(cursorPoint.p[2]) }}</template>
      <template v-else>Updates twice a second · peak in the last minute: {{ bps(peak) }} down, {{ bps(peakTx) }} up · gaps mean the site sent nothing</template>
    </figcaption>
  </figure>
</template>
<script setup>
import { ref, reactive, computed, onMounted, onUnmounted, watch } from 'vue'
import { adminToken, config } from '../api'
import { bps } from '../format'
import { LiveFeed, wsUrl, runs, niceMax, smoothScale } from '../live'

// `site` is a site's short name, or '' for all sites together.
const props = defineProps({ site: { type: String, default: '' }, height: { type: Number, default: 220 } })
const W = 640, PL = 64, PB = 22, PT = 8
const base = computed(() => props.height - PB)
const WINDOW_MS = 60_000

const tick = ref(0) // bumped every 500 ms: the chart is redrawn on the clock, not only when data arrives
const cursor = ref(null)
const svg = ref(null)
const scale = ref(1000)
const feed = reactive({ online: null, status: 'connecting', health: 'connecting', points: [], offset: 0 })
let f = null, timer = null

function sync() {
  feed.online = f.online; feed.status = f.status; feed.health = f.health(); feed.points = f.points; feed.offset = f.offset
}
function start() {
  stop()
  f = new LiveFeed({ url: wsUrl(location, config().tenant), token: () => adminToken.get(), site: () => props.site, onChange: sync })
  f.start(); sync()
}
function stop() { if (f) f.stop(); f = null }

onMounted(() => {
  start()
  // Redraw every 500 ms against the server's clock. Skipped while the tab is hidden (nobody is looking).
  timer = setInterval(() => { if (!document.hidden && f) { tick.value++; feed.health = f.health(); feed.online = f.online } }, 500)
  document.addEventListener('visibilitychange', onVis)
  window.addEventListener('online', onVis)
})
onUnmounted(() => { clearInterval(timer); stop(); document.removeEventListener('visibilitychange', onVis); window.removeEventListener('online', onVis) })
function onVis() { if (!document.hidden && f) f.wake() }
watch(() => props.site, () => { if (f) f.setSite() })

const nowMs = computed(() => { tick.value; return Date.now() + feed.offset })
const visible = computed(() => feed.points.filter((p) => p[0] >= nowMs.value - WINDOW_MS - 1000))
const want = computed(() => niceMax(Math.max(0, ...visible.value.map((p) => Math.max(p[1], p[2]))) * 1.1))
watch(want, (w) => { scale.value = smoothScale(scale.value, w) }, { immediate: true })
watch(tick, () => { scale.value = smoothScale(scale.value, want.value) })

const x = (ms) => PL + ((ms - (nowMs.value - WINDOW_MS)) / WINDOW_MS) * (W - PL)
const y = (v) => base.value - (Math.min(v, scale.value) / scale.value) * (base.value - PT)
const ticks = computed(() => [0, 0.5, 1].map((k) => scale.value * k))
const path = (run, i) => run.map((p, n) => (n ? 'L' : 'M') + x(p[0]).toFixed(1) + ' ' + y(p[i]).toFixed(1)).join(' ')
const lines = computed(() => { const r = runs(visible.value); return { rx: r.map((u) => path(u, 1)), tx: r.map((u) => path(u, 2)) } })
const areas = computed(() => runs(visible.value).filter((u) => u.length > 1).map((u) => path(u, 1) + ` L${x(u[u.length - 1][0]).toFixed(1)} ${base.value} L${x(u[0][0]).toFixed(1)} ${base.value} Z`))
const latest = computed(() => { const p = feed.points[feed.points.length - 1]; return p && nowMs.value - p[0] <= 6000 ? p : null })
const shown = computed(() => (cursorPoint.value ? { rx: cursorPoint.value.p[1], tx: cursorPoint.value.p[2] } : { rx: latest.value ? latest.value[1] : 0, tx: latest.value ? latest.value[2] : 0 }))
const peak = computed(() => Math.max(0, ...visible.value.map((p) => p[1])))
const peakTx = computed(() => Math.max(0, ...visible.value.map((p) => p[2])))
const clock = (ms) => new Date(ms).toLocaleTimeString('en-NG', { hour12: false })

function hover(e) {
  const el = svg.value
  if (!el) return
  const r = el.getBoundingClientRect()
  const cx = (e.touches ? e.touches[0].clientX : e.clientX) - r.left
  const ms = nowMs.value - WINDOW_MS + ((cx / r.width) * W - PL) / (W - PL) * WINDOW_MS
  let best = null
  for (const p of visible.value) if (!best || Math.abs(p[0] - ms) < Math.abs(best[0] - ms)) best = p
  cursor.value = best && Math.abs(best[0] - ms) < 1500 ? best : null
}
const cursorPoint = computed(() => (cursor.value ? { p: cursor.value, x: x(cursor.value[0]) } : null))

const badge = computed(() => {
  switch (feed.health) {
    case 'live': return { text: 'Live', cls: 'ok', hint: 'Receiving readings from the site' }
    case 'quiet': return { text: 'No data from the site', cls: 'warn', hint: 'The connection works but the site has not sent a reading for a few seconds. Check the site PC and its agent.' }
    case 'reconnecting': return { text: 'Reconnecting…', cls: 'warn', hint: 'Connection lost; trying again automatically' }
    case 'denied': return { text: 'Signed out', cls: 'bad', hint: 'Sign in again to see the live view' }
    default: return { text: 'Connecting…', cls: '', hint: '' }
  }
})
</script>
<style scoped>
.sw { display: inline-block; width: 10px; height: 10px; border-radius: 3px; margin-right: 6px }
</style>
