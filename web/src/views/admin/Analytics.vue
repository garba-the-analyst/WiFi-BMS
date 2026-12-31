<template>
  <div>
    <div class="head"><h1>Analytics</h1><div class="seg"><button v-for="r in ranges" :key="r" :class="{ on: range === r }" @click="range = r">{{ r }}</button></div></div>
    <Notice :text="error" kind="bad" />
    <div class="panel"><h2 style="margin-bottom:4px">Data used</h2>
      <p class="muted small" style="margin:0 0 10px">"Measured at router" is read from the router's internet port and is exact. "Counted per customer" is what sessions were charged for; it can be lower if the router lets some traffic skip the counters.</p>
      <Chart :labels="tr.labels" :series="data.series" :fmt="bytes" label="Data used per period" /></div>
    <div class="panel"><h2 style="margin-bottom:10px">By site</h2>
      <div class="tablewrap"><table><thead><tr><th>Site</th><th class="right">Revenue</th><th class="right">Orders paid</th><th class="right">New members*</th><th class="right">Online now</th><th class="right">Data (counted)</th></tr></thead>
        <tbody><tr v-for="s in sites" :key="s.site_slug"><td><span class="chip">{{ s.site }}</span></td><td class="right">{{ naira(+s.revenue_kobo || 0) }}</td><td class="right">{{ s.orders_paid }}</td><td class="right">{{ s.new_members }}</td><td class="right">{{ s.online_now }}</td><td class="right">{{ bytes(+s.bytes_total || 0) }}</td></tr><tr v-if="!sites.length"><td colspan="6" class="muted">No active sites.</td></tr></tbody></table></div>
      <p class="muted small" style="margin:6px 0 0">*Counted by the site the member registered at. Revenue, orders, online and data are by the site where the order/session happened.</p></div>
    <div class="cols2">
      <div class="panel"><h2 style="margin-bottom:10px">Plans sold</h2><Chart :labels="rev.labels" :series="[rev.series[2]]" label="Plans sold" /></div>
      <div class="panel"><h2 style="margin-bottom:10px">Active time used</h2><Chart :labels="tr.labels" :series="[tr.series[2]]" :fmt="(v) => duration(v)" label="Active seconds" /></div>
    </div>
    <div class="cols2">
      <div class="panel"><h2 style="margin-bottom:10px">Best-selling plans</h2>
        <div class="tablewrap"><table><thead><tr><th>Plan</th><th>Site</th><th class="right">Sold</th><th class="right">Revenue</th></tr></thead>
          <tbody><tr v-for="(p, i) in plans" :key="i"><td>{{ p.name }}</td><td><span v-if="p.site" class="chip">{{ p.site }}</span></td><td class="right">{{ p.sold }}</td><td class="right">{{ naira(p.revenue_kobo) }}</td></tr><tr v-if="!plans.length"><td colspan="4" class="muted">No sales in this period.</td></tr></tbody></table></div></div>
      <div class="panel"><h2 style="margin-bottom:10px">Devices seen</h2>
        <div class="tablewrap"><table><thead><tr><th>System</th><th>Type</th><th class="right">Devices</th></tr></thead>
          <tbody><tr v-for="(d, i) in devices" :key="i"><td>{{ d.os }}</td><td>{{ d.class }}</td><td class="right">{{ d.devices }}</td></tr><tr v-if="!devices.length"><td colspan="3" class="muted">No devices in this period.</td></tr></tbody></table></div></div>
    </div>
  </div>
</template>
<script setup>
import { ref, watch, onMounted } from 'vue'
import { admin, currentSite } from '../../api'
import { naira, day, duration, bytes } from '../../format'
import Chart from '../../components/Chart.vue'
import Notice from '../../components/Notice.vue'

const ranges = ['24h', '7d', '30d', '90d'], range = ref('30d'), error = ref('')
const rev = ref({ labels: [], series: [{}, {}, {}] }), tr = ref({ labels: [], series: [{}, {}, {}] }), plans = ref([]), devices = ref([]), sites = ref([]), data = ref({ series: [] })
const lab = (b, r) => (r === '24h' ? new Date(b).getHours() + ':00' : day(b))
async function load() {
  try {
    error.value = ''
    const [r, t, p, d, si] = await Promise.all([admin.analytics('revenue', range.value), admin.analytics('traffic', range.value), admin.analytics('plans', range.value), admin.analytics('devices', range.value), admin.analytics('sites', range.value)])
    rev.value = { labels: r.map((x) => lab(x.bucket, range.value)), series: [{}, {}, { name: 'Plans sold', color: 'var(--brand)', values: r.map((x) => +x.plans_sold || 0) }] }
    tr.value = { labels: t.map((x) => lab(x.bucket, range.value)), series: [{}, {}, { name: 'Active seconds', color: 'var(--brand)', values: t.map((x) => +x.active_seconds || 0) }] }
    const has = t.some((x) => x.wan_rx != null)
    data.value = { series: [
      { name: 'Download (counted per customer)', color: 'var(--brand)', values: t.map((x) => +x.bytes_out || 0) },
      { name: 'Upload (counted per customer)', color: 'var(--warn)', values: t.map((x) => +x.bytes_in || 0) },
      ...(has ? [{ name: 'Download (measured at router)', color: 'var(--ok)', values: t.map((x) => (x.wan_rx == null ? null : +x.wan_rx)) }, { name: 'Upload (measured at router)', color: 'var(--muted)', values: t.map((x) => (x.wan_tx == null ? null : +x.wan_tx)) }] : []),
    ] }
    plans.value = p; devices.value = d; sites.value = si
  } catch (e) { error.value = e.message }
}
watch(range, load); watch(currentSite, load); onMounted(load)
</script>
