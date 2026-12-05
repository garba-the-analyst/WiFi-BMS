<template>
  <div>
    <div class="head"><h1>Overview</h1><div class="seg"><button v-for="r in ranges" :key="r" :class="{ on: range === r }" @click="range = r">{{ r }}</button></div></div>
    <Notice :text="error" kind="bad" />
    <div class="panel"><div class="row between"><h2 style="margin-bottom:10px">Live internet speed</h2><router-link to="/admin/live" class="small">Full screen</router-link></div><LiveLine :site="currentSite" :height="180" /></div>
    <div v-if="undercount" class="panel" style="border-color:var(--warn)" role="alert">
      <strong>Customer usage looks too low.</strong>
      <p class="small" style="margin:6px 0 0">The router's internet port carried <strong>{{ bytes(wanTotal) }}</strong> in this period, but only <strong>{{ bytes(attributed) }}</strong> ({{ coverage }}%) was counted against customers. Usually this means the router's FastTrack rule lets traffic skip the counters. The figure measured at the router is exact; see "Analytics shows far less data than customers used" in docs/troubleshooting.md.</p>
    </div>
    <div class="kpis" v-if="o">
      <div class="panel kpi"><div class="l">Plan sales</div><div class="v">{{ naira(o.plan_sales_kobo) }}</div></div>
      <div class="panel kpi"><div class="l">Cash in (online payments)</div><div class="v">{{ naira(o.cash_in_kobo) }}</div></div>
      <div class="panel kpi"><div class="l">Online now</div><div class="v">{{ o.online_now }}</div></div>
      <div class="panel kpi"><div class="l">Orders paid</div><div class="v">{{ o.orders_paid }}</div></div>
      <div class="panel kpi"><div class="l">New members</div><div class="v">{{ o.new_members }}</div></div>
      <div class="panel kpi" v-if="wanTotal"><div class="l">Internet used (measured at the router, exact)</div><div class="v">{{ bytes(wanTotal) }}</div><div class="muted small">↓ {{ bytes(o.wan_rx_bytes) }} · ↑ {{ bytes(o.wan_tx_bytes) }}</div></div>
      <div class="panel kpi"><div class="l">{{ wanTotal ? 'Counted per customer' : 'Traffic (counted per customer)' }}</div><div class="v">{{ bytes(attributed) }}</div><div class="muted small" v-if="wanTotal">{{ coverage }}% of the exact total</div></div>
      <div class="panel kpi"><div class="l">Wallet float (owed to members)</div><div class="v">{{ naira(o.wallet_float_kobo) }}</div></div>
      <router-link to="/admin/security" class="panel kpi" style="color:inherit;text-decoration:none"><div class="l">Sharing flags</div><div class="v">{{ o.tether_flags }}</div></router-link>
      <router-link v-if="o.orders_refund_flagged" to="/admin/orders" class="panel kpi" style="color:var(--bad);text-decoration:none"><div class="l">Payments needing review</div><div class="v">{{ o.orders_refund_flagged }}</div></router-link>
    </div>
    <div class="cols2">
      <div class="panel"><h2 style="margin-bottom:10px">Sales</h2><Chart :labels="rev.labels" :series="rev.series" :fmt="(v) => naira(v)" label="Sales per period" /></div>
      <div class="panel"><h2 style="margin-bottom:10px">Traffic</h2><Chart :labels="tr.labels" :series="tr.series" :fmt="bytes" label="Traffic per period" /></div>
    </div>
  </div>
</template>
<script setup>
import { ref, computed, watch, onMounted, onUnmounted } from 'vue'
import { admin, currentSite } from '../../api'
import { naira, bytes, day } from '../../format'
import Chart from '../../components/Chart.vue'
import LiveLine from '../../components/LiveLine.vue'
import Notice from '../../components/Notice.vue'

const ranges = ['24h', '7d', '30d', '90d'], range = ref('7d'), error = ref('')
const o = ref(null), rev = ref({ labels: [], series: [] }), tr = ref({ labels: [], series: [] })
// Per customer: bytes_out is what customers DOWNLOADED, bytes_in what they UPLOADED (the router's point of view reversed).
const attributed = computed(() => (o.value ? +o.value.bytes_in + +o.value.bytes_out : 0))
const wanTotal = computed(() => (o.value ? +o.value.wan_rx_bytes + +o.value.wan_tx_bytes : 0))
const coverage = computed(() => (wanTotal.value ? Math.min(100, Math.round((attributed.value / wanTotal.value) * 100)) : 100))
// Only worth shouting about when there is enough data to be sure (5 MB) and customers are clearly missing.
const undercount = computed(() => wanTotal.value > 5 * 1024 * 1024 && attributed.value < wanTotal.value * 0.6)
const lab = (b, r) => (r === '24h' ? new Date(b).getHours() + ':00' : day(b))
async function load() {
  try {
    error.value = ''
    const [ov, r, t] = await Promise.all([admin.overview(range.value), admin.analytics('revenue', range.value), admin.analytics('traffic', range.value)])
    o.value = ov
    rev.value = { labels: r.map((x) => lab(x.bucket, range.value)), series: [{ name: 'Plans', color: 'var(--brand)', values: r.map((x) => +x.plan_sales_kobo || 0) }, { name: 'Top-ups', color: 'var(--warn)', values: r.map((x) => +x.topups_kobo || 0) }] }
    tr.value = { labels: t.map((x) => lab(x.bucket, range.value)), series: [{ name: 'Download', color: 'var(--brand)', values: t.map((x) => +x.bytes_out || 0) }, { name: 'Upload', color: 'var(--warn)', values: t.map((x) => +x.bytes_in || 0) }, ...(t.some((x) => x.wan_rx != null) ? [{ name: 'Measured at router (down)', color: 'var(--ok)', values: t.map((x) => (x.wan_rx == null ? null : +x.wan_rx)) }] : [])] }
  } catch (e) { error.value = e.message }
}
let timer
watch(range, load); watch(currentSite, load)
onMounted(() => { load(); timer = setInterval(load, 30000) }) // refreshes itself; "online now" stays current
onUnmounted(() => clearInterval(timer))
</script>
