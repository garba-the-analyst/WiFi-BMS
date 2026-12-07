<template>
  <div>
    <div class="head"><h1>Payment gateways</h1></div>
    <Notice :text="error" kind="bad" /><Notice :text="info" kind="ok" />
    <div class="panel stack">
      <h2>How customers are routed</h2>
      <div class="seg" role="group" aria-label="Routing mode">
        <button :class="{ on: routing === 'smart' }" :disabled="busy" @click="setRouting('smart')">Smart</button>
        <button :class="{ on: routing === 'priority' }" :disabled="busy" @click="setRouting('priority')">Strict order</button>
      </div>
      <p class="muted small" style="margin:0"><template v-if="routing === 'smart'"><strong>Smart:</strong> providers are tried in your order, but one that has been failing lately (3 or more failures in 15 minutes, and more failures than successes) is moved to the back until it recovers. A customer is never stuck: if the first choice fails, the next is tried straight away.</template><template v-else><strong>Strict order:</strong> always your order, first to last. A provider that fails for a payment is still skipped for that payment.</template></p>
    </div>

    <div v-for="g in list" :key="g.provider" class="panel stack">
      <div class="row between"><h2 style="margin:0">{{ g.label }}</h2>
        <span class="row" style="gap:8px"><span :class="['chip', healthClass(g)]" :title="g.health.last_error || ''">{{ healthText(g) }}</span><span v-if="g.transfer" class="chip" title="Customers see a bank account on your own page">Bank transfer on your page</span><span v-if="g.enabled" class="chip ok">On</span><span v-else class="chip">Off</span></span></div>
      <p class="muted small" style="margin:0">{{ g.note }}</p>
      <div class="row" style="gap:18px;flex-wrap:wrap">
        <span class="small"><span class="muted">Last 24 h:</span> {{ g.last_24h.paid }} paid of {{ g.last_24h.orders }} started · {{ naira(g.last_24h.paid_kobo) }}</span>
        <span class="small" v-if="g.health.ok_15m || g.health.failed_15m"><span class="muted">Last 15 min:</span> {{ g.health.ok_15m }} ok, {{ g.health.failed_15m }} failed</span>
        <span class="small" v-if="g.last_test"><span class="muted">Last test:</span> {{ g.last_test.ok ? 'passed' : 'failed' }} · {{ when(g.last_test.at) }}<span v-if="!g.last_test.ok && g.last_test.detail"> ({{ g.last_test.detail }})</span></span>
      </div>
      <div v-if="g.health.last_error && g.health.status === 'degraded'" class="notice warn small">Latest problem: {{ g.health.last_error }}</div>

      <div class="row" style="gap:14px;flex-wrap:wrap;align-items:end">
        <div><label :for="'pr-' + g.provider">Order (1 = tried first)</label><input :id="'pr-' + g.provider" type="number" min="1" max="99" v-model.number="draft[g.provider].priority" style="max-width:90px" /></div>
        <label class="row small" style="gap:6px;cursor:pointer"><input type="checkbox" v-model="draft[g.provider].enabled" :disabled="!g.configured" /> Use this provider</label>
        <button class="btn" :disabled="busy" @click="saveSwitch(g)">Save</button>
        <button class="btn ghost" :disabled="busy || !g.configured" @click="test(g)">Test keys</button>
      </div>

      <div v-if="g.provider !== 'paystack'">
        <button v-if="!open[g.provider]" class="btn ghost small" @click="open[g.provider] = true">{{ g.configured ? 'Replace keys' : 'Add keys' }}</button>
        <form v-else class="stack" @submit.prevent="saveKeys(g)">
          <div v-for="f in g.fields" :key="f.key"><label :for="g.provider + f.key">{{ f.label }}</label>
            <input :id="g.provider + f.key" v-model="keys[g.provider][f.key]" :type="f.secret ? 'password' : 'text'" autocomplete="off" required /></div>
          <p class="muted small" style="margin:0">Keys are stored encrypted and never shown again. Use sandbox or test keys until a full payment has worked.</p>
          <div class="row"><button class="btn" :disabled="busy">Save keys</button><button type="button" class="btn ghost" @click="open[g.provider] = false">Cancel</button></div>
        </form>
      </div>
      <p v-else class="muted small" style="margin:0">The Paystack key is changed in <router-link to="/admin/settings">Settings</router-link>.</p>

      <div><label :for="'wh-' + g.provider">Webhook address to give {{ g.label }}</label>
        <div class="row" style="flex-wrap:nowrap"><input :id="'wh-' + g.provider" :value="g.webhook_url" readonly class="mono small" @focus="$event.target.select()" /><button class="btn ghost small" @click="copy(g.webhook_url)">Copy</button></div></div>
    </div>
    <div class="panel small muted"><strong>OPay, PalmPay, Kuda.</strong> No public pay-in (collections) API could be confirmed for these, so they are not listed. Customers can still pay <em>from</em> their OPay, PalmPay or Kuda app: the transfer screen shows a normal bank account that every bank and wallet app can send to. Moniepoint collections run through Monnify, listed above.</div>
  </div>
</template>
<script setup>
import { ref, reactive, onMounted } from 'vue'
import { admin } from '../../api'
import { naira, when } from '../../format'
import Notice from '../../components/Notice.vue'

const list = ref([]), routing = ref('smart'), error = ref(''), info = ref(''), busy = ref(false)
const draft = reactive({}), keys = reactive({}), open = reactive({})
const healthText = (g) => ({ healthy: 'Healthy', degraded: 'Having trouble', idle: 'No recent activity', not_set_up: 'Not set up' })[g.health.status] || g.health.status
const healthClass = (g) => ({ healthy: 'ok', degraded: 'bad', idle: '', not_set_up: '' })[g.health.status] || ''
async function run(fn, ok) { error.value = ''; info.value = ''; busy.value = true; try { await fn(); if (ok) info.value = ok } catch (e) { error.value = e.message } finally { busy.value = false } }
async function load() {
  const r = await admin.gateways()
  routing.value = r.routing
  list.value = r.gateways
  for (const g of r.gateways) {
    draft[g.provider] = { enabled: g.enabled, priority: g.priority }
    keys[g.provider] = Object.fromEntries(g.fields.map((f) => [f.key, '']))
    open[g.provider] = false
  }
}
const setRouting = (m) => run(async () => { await admin.setGatewayRouting(m); routing.value = m }, 'Routing updated.')
const saveSwitch = (g) => run(async () => { await admin.setGateway(g.provider, { enabled: !!draft[g.provider].enabled, priority: draft[g.provider].priority }); await load() }, g.label + ' updated.')
const saveKeys = (g) => run(async () => { await admin.setGateway(g.provider, { credentials: { ...keys[g.provider] } }); await load() }, g.label + ' keys saved. Press "Test keys" to check them.')
const test = (g) => run(async () => { const r = await admin.testGateway(g.provider); await load(); if (!r.ok) throw new Error(g.label + ' test failed: ' + (r.detail || 'no detail')) }, g.label + ' keys work.')
const copy = (v) => { try { navigator.clipboard.writeText(v); info.value = 'Copied.' } catch { info.value = 'Select the address and copy it.' } }
onMounted(() => run(load))
</script>
