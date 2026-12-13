<template>
  <div class="shell">
    <header class="top">
      <router-link to="/" class="brand">{{ cfg.brand }}</router-link>
      <span v-if="data" class="chip" :class="data.online ? 'ok' : 'warn'">{{ data.online ? 'Connected' : 'Not connected' }}</span>
    </header>

    <h1>Your Wi-Fi</h1>

    <div v-if="loading" class="row" style="justify-content:center;padding:30px">
      <span class="spinner" aria-label="Loading"></span><span>Checking your connection…</span>
    </div>
    <Notice v-else-if="error" :text="error" kind="bad" />

    <template v-else-if="data">
      <div class="card stack" style="margin-top:14px">
        <div class="row between">
          <div>
            <strong>{{ data.plan }}</strong><br />
            <span class="muted small">{{ kindText }} · {{ statusText }}</span>
          </div>
          <span class="chip" :class="data.online ? 'ok' : 'warn'">{{ data.online ? 'Online' : 'Offline' }}</span>
        </div>

        <div v-if="data.access_code" class="kv"><span>Voucher code</span><strong class="mono">{{ data.access_code }}</strong></div>
        <div class="kv"><span>{{ data.access_code ? 'Voucher status' : 'Plan status' }}</span><strong>{{ statusText }}</strong></div>

        <Notice v-if="['exhausted', 'expired', 'cancelled'].includes(data.status)" kind="warn"
          :text="(data.access_code ? 'This voucher' : 'This plan') + ' has no time or data left. Buy another plan to continue.'" />

        <div v-if="data.remaining_active_seconds != null">
          <span class="muted small">Time left</span>
          <div class="balance">{{ clock(timeLeft) }}</div>
          <span class="muted small">{{ duration(timeLeft) }} of online time left</span>
        </div>
        <div v-if="data.remaining_bytes != null">
          <span class="muted small">Data left</span>
          <div class="balance">{{ bytes(data.remaining_bytes) }}</div>
        </div>
      </div>

      <div class="card stack">
        <h2>This session</h2>
        <div class="kv"><span>Connected since</span><strong>{{ when(data.started_at) }}</strong></div>
        <div class="kv"><span>Time used this session</span><strong>{{ clock(sessionSeconds) }}</strong></div>
        <div class="kv"><span>Data used this session</span><strong>{{ bytes(data.session_bytes_in + data.session_bytes_out) }}</strong></div>
        <div class="kv"><span>Downloaded</span><strong>{{ bytes(data.session_bytes_out) }}</strong></div>
        <div class="kv"><span>Uploaded</span><strong>{{ bytes(data.session_bytes_in) }}</strong></div>
        <div class="kv"><span>Devices allowed</span><strong>{{ data.device_limit }}</strong></div>
        <div v-if="data.ip" class="kv"><span>IP address</span><strong class="mono">{{ data.ip }}</strong></div>
        <div v-if="data.ssid" class="kv"><span>Wi-Fi</span><strong>{{ data.ssid }}</strong></div>
        <div v-if="data.expires_at" class="kv"><span>Plan valid until</span><strong>{{ when(data.expires_at) }}</strong></div>
      </div>

      <div class="card stack">
        <h2>On this plan</h2>
        <div class="kv"><span>Total time used</span><strong>{{ duration(data.total_active_seconds) }}</strong></div>
        <div class="kv"><span>Total data used</span><strong>{{ bytes(data.total_bytes_in + data.total_bytes_out) }}</strong></div>
      </div>

      <Notice v-if="!data.online && data.status === 'active'" kind="warn" text="No active session right now. If you just connected, give it a few seconds and this page will update; otherwise reconnect to the Wi-Fi." />

      <div class="row" style="margin-top:14px">
        <router-link class="btn grow" to="/">Buy another plan</router-link>
        <a v-if="logout" class="btn ghost grow" :href="logout">Disconnect</a>
      </div>
      <a v-if="continueUrl" class="btn ghost block" :href="continueUrl" rel="noopener" style="margin-top:10px">Continue to the page you wanted</a>
      <p class="muted small" style="text-align:center;margin-top:14px">Live timer — the counters update every few seconds. Time only counts while you are using the internet.</p>
    </template>

    <template v-else>
      <Notice kind="warn" text="We could not find a session for this device. Connect to the Wi-Fi and open the portal again." />
      <router-link class="btn block" to="/" style="margin-top:14px">Back to plans</router-link>
    </template>
  </div>
</template>

<script setup>
import { ref, computed, onMounted, onUnmounted } from 'vue'
import { useRoute } from 'vue-router'
import { portal, config } from '../api'
import { hotspot, logoutLink } from '../hotspot'
import { duration, bytes, clock, when } from '../format'
import Notice from '../components/Notice.vue'

const cfg = config()
const route = useRoute()
const data = ref(null)
const loading = ref(true)
const error = ref('')
let timer = null
let ticker = null

// Live timer: the server is asked every few seconds, and between answers the
// clock ticks locally so the customer watches time/data move in real time.
// Each poll re-bases the ticking values, so drift can never accumulate.
const fetchedAt = ref(Date.now())
const nowTick = ref(Date.now())
const elapsed = computed(() => Math.max(0, Math.floor((nowTick.value - fetchedAt.value) / 1000)))
const timeLeft = computed(() => {
  const d = data.value
  if (!d || d.remaining_active_seconds == null) return 0
  return Math.max(0, d.remaining_active_seconds - (d.online ? elapsed.value : 0))
})
const sessionSeconds = computed(() => {
  const d = data.value
  if (!d) return 0
  return d.session_active_seconds + (d.online ? elapsed.value : 0)
})

// The router's post-login redirect carries the ticket id and MAC. A saved copy
// lets the customer come back to this page later without the hotspot URL.
function currentSession() {
  const q = route.query
  if (q.username && q.mac) return { username: String(q.username), mac: String(q.mac), site: String(q.site || '') }
  try {
    const saved = JSON.parse(localStorage.getItem('bms_last_session') || 'null')
    if (saved && saved.username && saved.mac) return saved
  } catch { /* ignore */ }
  return null
}

const s = currentSession()
const logout = logoutLink()

const kindText = computed(() => ({ time: 'Time plan', data: 'Data plan', hybrid: 'Time + data plan' }[data.value?.kind] || 'Plan'))
const statusText = computed(() => ({
  pending: 'Not started',
  active: 'Active',
  exhausted: 'Used up',
  expired: 'Expired',
  cancelled: 'Cancelled',
}[data.value?.status] || data.value?.status || ''))

const continueUrl = computed(() => {
  let dst = ''
  try { dst = (JSON.parse(localStorage.getItem('bms_last_session') || 'null') || {}).dst || '' } catch { /* ignore */ }
  if (!dst) dst = hotspot()?.dst || ''
  try {
    const u = new URL(dst)
    if (u.protocol !== 'http:' && u.protocol !== 'https:') return ''
    // Do not offer to "continue" to the operating system's captive-portal probe.
    if (['connectivitycheck.gstatic.com', 'captive.apple.com', 'www.msftconnecttest.com', 'msftconnecttest.com'].includes(u.hostname)) return ''
    return u.toString()
  } catch { return '' }
})

async function load() {
  if (!s) { loading.value = false; return }
  try {
    data.value = await portal.usage(s.site || cfg.site, s.username, s.mac)
    fetchedAt.value = Date.now()
    error.value = ''
  } catch (e) {
    if (e.status === 404) error.value = 'We could not find an active session for this device. If you just connected, wait a moment and reload.'
    else error.value = e.message
  } finally {
    loading.value = false
  }
}

onMounted(() => {
  load()
  ticker = setInterval(() => { nowTick.value = Date.now() }, 250)
  timer = setInterval(load, 5000)
})
onUnmounted(() => { clearInterval(timer); clearInterval(ticker) })
</script>
