<template>
  <div>
    <div class="head"><h1>Traffic <span class="muted small" style="font-weight:400">{{ siteName }}</span></h1>
      <div class="row"><select v-model="range" aria-label="Period" style="max-width:150px"><option value="1h">Last hour</option><option value="24h">Last 24 hours</option><option value="7d">Last 7 days</option></select><button class="btn ghost small" @click="load">Refresh</button></div></div>
    <Notice :text="error" kind="bad" />
    <p class="muted small" style="margin:-8px 0 16px">Who talked to what, when, and how many bytes. Only the summary of each connection is kept (never page contents), for {{ data?.retention_days || 14 }} days.</p>

    <div v-if="data" class="kpis">
      <div class="panel kpi"><div class="l">Data moved</div><div class="v">{{ bytes(data.totals.bytes) }}</div></div>
      <div class="panel kpi"><div class="l">Connections seen</div><div class="v">{{ data.totals.flows }}</div></div>
      <div class="panel kpi"><div class="l">Devices talking</div><div class="v">{{ data.totals.talkers }}</div></div>
      <div class="panel kpi"><div class="l">Packets</div><div class="v">{{ data.totals.packets }}</div></div>
    </div>

    <div v-if="data && !data.totals.flows" class="panel muted">
      <p style="margin:0 0 6px"><strong>No traffic recorded yet.</strong></p>
      <p class="small" style="margin:0">The site agent records it from the MikroTik router once the router is listed under <span class="mono">routeros</span> in <span class="mono">devices.json</span> (turn it off there with <span class="mono">"no_flows": true</span>).</p>
    </div>

    <template v-if="data && data.totals.flows">
      <div class="panel" style="margin-bottom:16px"><h2>Data over time</h2>
        <Chart :labels="data.series.map((s) => stamp(s.ts))" :series="[{ name: 'Data', color: 'var(--brand)', values: data.series.map((s) => s.bytes) }]" :fmt="bytes" label="Data moved over time" /></div>
      <div class="cols2">
        <div class="panel tablewrap"><h2>Top talkers</h2><table><thead><tr><th>Device</th><th class="right">Data</th><th class="right">Conns</th></tr></thead><tbody>
          <tr v-for="t in data.top_talkers" :key="t.src_ip"><td><strong>{{ t.hostname || t.src_ip }}</strong><div class="muted small mono">{{ t.src_ip }}{{ t.mac ? ' · ' + t.mac : '' }}</div></td><td class="right">{{ bytes(t.bytes) }}</td><td class="right">{{ t.flows }}</td></tr></tbody></table></div>
        <div class="panel tablewrap"><h2>Top destinations</h2><table><thead><tr><th>Destination</th><th class="right">Data</th><th class="right">Devices</th></tr></thead><tbody>
          <tr v-for="d in data.top_destinations" :key="d.dst_ip + d.dst_port + d.proto"><td><span class="mono">{{ d.dst_ip }}{{ d.dst_port ? ':' + d.dst_port : '' }}</span><div class="muted small">{{ d.proto }}{{ service(d.dst_port) ? ' · ' + service(d.dst_port) : '' }}</div></td><td class="right">{{ bytes(d.bytes) }}</td><td class="right">{{ d.talkers }}</td></tr></tbody></table></div>
      </div>
      <div class="panel tablewrap" style="margin-top:16px"><h2>Latest conversations</h2><table><thead><tr><th>When</th><th v-if="!currentSite">Site</th><th>From</th><th>To</th><th>Protocol</th><th class="right">Data</th><th class="right">Packets</th></tr></thead><tbody>
        <tr v-for="(r, i) in data.recent" :key="i"><td class="nowrap small">{{ when(r.ts) }}</td><td v-if="!currentSite" class="small">{{ r.site }}</td><td class="mono small">{{ r.src_ip }}</td><td class="mono small">{{ r.dst_ip }}{{ r.dst_port ? ':' + r.dst_port : '' }}</td><td class="small">{{ r.proto }}</td><td class="right">{{ bytes(r.bytes) }}</td><td class="right">{{ r.packets }}</td></tr></tbody></table></div>
    </template>
  </div>
</template>
<script setup>
import { ref, computed, watch, onMounted, onUnmounted } from 'vue'
import { admin, currentSite } from '../../api'
import { bytes, when } from '../../format'
import Chart from '../../components/Chart.vue'
import Notice from '../../components/Notice.vue'

const range = ref('24h'), data = ref(null), error = ref(''), names = ref({})
const siteName = computed(() => (currentSite.value ? names.value[currentSite.value] || currentSite.value : 'All sites'))
const SERVICES = { 443: 'HTTPS', 80: 'HTTP', 53: 'DNS', 853: 'DNS over TLS', 22: 'SSH', 25: 'Mail', 587: 'Mail', 993: 'Mail', 123: 'Time', 5228: 'Google services', 3478: 'Calls / video' }
const service = (p) => SERVICES[p]
const stamp = (ts) => { const d = new Date(ts); return range.value === '7d' ? d.toLocaleDateString([], { day: 'numeric', month: 'short' }) : d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }) }
async function load() { try { error.value = ''; data.value = await admin.traffic(range.value) } catch (e) { error.value = e.message } }
let poll
watch([range, currentSite], load)
onMounted(async () => { load(); poll = setInterval(load, 30000); try { names.value = Object.fromEntries((await admin.sites()).map((s) => [s.slug, s.name])) } catch { /* names are cosmetic */ } })
onUnmounted(() => clearInterval(poll))
</script>
