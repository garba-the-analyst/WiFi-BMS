<template>
  <div class="shell">
    <header class="top"><span class="brand">{{ cfg.brand }}</span><button class="btn ghost small" @click="signOut">Sign out</button></header>
    <div v-if="loading" class="row" style="justify-content:center;padding:30px"><span class="spinner"></span></div>
    <Notice :text="error" kind="bad" />
    <Notice :text="info" kind="ok" />

    <template v-if="me">
      <div class="card">
        <div class="muted small">Wallet balance</div>
        <div class="balance">{{ naira(me.balance_kobo) }}</div>
        <div class="muted small">{{ me.display_name || me.phone }}</div>
        <div class="pills" style="margin-top:12px" role="group" aria-label="Top up amount">
          <button v-for="a in amounts" :key="a" type="button" :class="{ on: amount === a }" @click="amount = a">{{ naira(a) }}</button>
        </div>
        <template v-if="!topTransfer">
          <div v-if="noPaymentMethod" class="notice warn" style="margin:12px 0">
            No payment method is set up for this site yet. Please ask the owner to add one.
          </div>
          <button v-if="canPayByTransfer" class="btn block" style="margin-top:12px" :disabled="busy" @click="topup('transfer')">Add {{ naira(amount) }} by bank transfer</button>
          <button v-if="canPayByCard" class="btn ghost block" style="margin-top:8px" :disabled="busy" @click="topup('card')">Add by card</button>
        </template>
      </div>
      <div class="card" v-if="topTransfer"><TransferPay :reference="topRef" :transfer="topTransfer" @paid="topDone" @restart="topTransfer = null" /></div>

      <div class="card stack" v-if="voucher">
        <h2>Your {{ voucher.plan }} voucher</h2>
        <p class="muted small" style="margin:0">Keep it safe: anyone with this code can use this plan. Connect this device with it, or add it to your account.</p>
        <div class="code" aria-label="Access code">{{ voucher.code }}</div>
        <div class="row">
          <router-link class="btn grow" :to="{ path: '/connect', query: { code: voucher.code } }">Connect this device</router-link>
          <button class="btn ghost grow" type="button" :disabled="busy" @click="claimVoucher">Add to my account</button>
        </div>
      </div>

      <div class="card stack" v-if="h">
        <h2>Connect this device</h2>
        <p class="muted small" style="margin:0">Uses a plan from your account on this phone.</p>
        <label class="check"><input type="checkbox" v-model="agree" /><span>I accept the <a href="/terms.html" target="_blank" rel="noopener">terms of use</a> and have read the <a href="/privacy.html" target="_blank" rel="noopener">privacy policy</a>.</span></label>
        <button class="btn block" :disabled="busy || !live" @click="connect">{{ live ? 'Connect now' : 'Buy a plan below first' }}</button>
      </div>

      <div class="card stack">
        <h2>My plans</h2>
        <p v-if="!me.entitlements.length" class="muted">No plans yet.</p>
        <div v-for="e in me.entitlements" :key="e.id" class="row between" style="border-top:1px solid var(--soft);padding-top:10px">
          <span><strong>{{ e.plan }}</strong><br /><span class="muted small">{{ left(e) }}</span></span>
          <span :class="['chip', e.status === 'active' || e.status === 'pending' ? 'ok' : '']">{{ e.status }}</span>
        </div>
      </div>

      <div class="card stack">
        <h2>Buy with wallet</h2>
        <div v-for="p in plans" :key="p.id" class="row between">
          <span><strong>{{ p.name }}</strong><br /><span class="muted small">{{ naira(p.price_kobo) }}</span></span>
          <button v-if="p.price_kobo <= me.balance_kobo" class="btn small" :disabled="busy" @click="buy(p)">Buy</button>
          <button v-else-if="!noPaymentMethod" class="btn small" :disabled="busy" @click="getIt(p)">Pay {{ naira(p.price_kobo - me.balance_kobo) }} &amp; get it</button>
          <span v-else class="muted small">Top up first</span>
        </div>
      </div>

      <div class="card stack">
        <h2>My devices</h2>
        <p v-if="!devices.length" class="muted">Devices appear here once they connect.</p>
        <div v-for="d in devices" :key="d.device_id" class="row between" style="border-top:1px solid var(--soft);padding-top:10px">
          <span><strong>{{ d.hostname || d.class || 'Device' }}</strong><br /><span class="muted small">{{ d.os || 'Unknown OS' }} · {{ d.mac }}</span></span>
          <button class="btn ghost small" @click="swapping = d">Replace</button>
        </div>
        <form v-if="swapping" class="stack" @submit.prevent="swap">
          <Notice kind="warn" text="Connect the new device to the Wi-Fi and sign in on it first. Then enter its address here. You can replace a device once per cooldown period." />
          <div><label for="nm">New device address (MAC)</label><input id="nm" v-model="newMac" class="mono" placeholder="AA:BB:CC:DD:EE:FF" required /></div>
          <div class="row"><button class="btn small" :disabled="busy">Replace device</button><button type="button" class="btn ghost small" @click="swapping = null">Cancel</button></div>
        </form>
      </div>

      <form class="card stack" @submit.prevent="claim">
        <h2>Add an access code</h2>
        <p class="muted small" style="margin:0">Bought a code earlier? Move it into your account.</p>
        <input v-model="claimCode" class="mono" placeholder="ABCD2345" aria-label="Access code" autocapitalize="characters" required />
        <button class="btn ghost block" :disabled="busy">Add to my account</button>
      </form>
    </template>
  </div>
</template>

<script setup>
import { ref, computed, onMounted } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { member, memberToken, portal, config } from '../api'
import { hotspot, loginAtRouter } from '../hotspot'
import { naira, duration, bytes, when } from '../format'
import Notice from '../components/Notice.vue'
import TransferPay from '../components/TransferPay.vue'
import { openCard } from '../pay'

const cfg = config(), route = useRoute(), router = useRouter(), h = hotspot()
const me = ref(null), plans = ref([]), devices = ref([])
const site = ref(null)
const loading = ref(true), busy = ref(false), error = ref(''), info = ref('')
const amounts = [20000, 50000, 100000, 200000], amount = ref(50000)
const agree = ref(false), swapping = ref(null), newMac = ref(''), claimCode = ref('')
const voucher = ref(null)
// The site this device actually came through (from the hotspot redirect), not the portal default:
// wallet purchases and connect tickets are bound to it, and the router rejects tickets for another site.
const siteSlug = h?.site || cfg.site

const payments = computed(() => site.value?.payments ?? { card: false, transfer: false })
const canPayByCard = computed(() => payments.value.card === true)
const canPayByTransfer = computed(() => payments.value.transfer === true)
const noPaymentMethod = computed(() => !canPayByCard.value && !canPayByTransfer.value)
const live = computed(() => me.value?.entitlements.some((e) => e.status === 'active' || e.status === 'pending'))

function left(e) {
  const p = []
  if (e.remaining_active_seconds != null) p.push(duration(e.remaining_active_seconds) + ' left')
  if (e.remaining_bytes != null) p.push(bytes(e.remaining_bytes) + ' left')
  p.push('expires ' + when(e.expires_at))
  return p.join(' · ')
}
function fail(e) { error.value = e.message; if (e.status === 401) { memberToken.clear(); router.replace('/member') } }
async function refresh() {
  [me.value, devices.value] = await Promise.all([member.me(), member.devices().then((d) => d.devices)])
}
async function load() {
  try {
    if (!memberToken.get()) return router.replace('/member')
    await refresh()
    const slug = siteSlug
    plans.value = (await portal.plans(slug)).filter((p) => p.price_kobo > 0)
    site.value = await portal.site(slug).catch(() => null)
    const ref = route.query.ref
    if (ref) await settleTopup(String(ref))
  } catch (e) { fail(e) } finally { loading.value = false }
}
async function settleTopup(ref) {
  info.value = 'Confirming your top-up…'
  for (let i = 0; i < 20; i++) {
    const s = await portal.orderStatus(ref)
    if (s.status === 'provisioned' || s.status === 'paid') {
      if (s.access_code) { voucher.value = { code: s.access_code, plan: s.plan }; info.value = 'Plan bought. Your voucher is below.'; await refresh(); return router.replace('/member/home') }
      await refresh(); info.value = live.value ? 'Payment received. Your plan is ready: tap Connect now.' : 'Top-up received.'; return router.replace('/member/home')
    }
    if (s.status === 'failed' || s.status === 'expired') { info.value = ''; error.value = 'The top-up did not go through. You have not been charged.'; return }
    await new Promise((r) => setTimeout(r, 3000))
  }
  info.value = 'Your top-up is still being confirmed. Your balance will update shortly.'
}
async function act(fn, ok) {
  error.value = ''; info.value = ''; busy.value = true
  try { await fn(); if (ok) info.value = ok; await refresh() } catch (e) { fail(e) } finally { busy.value = false }
}
const topTransfer = ref(null), topRef = ref('')
async function topDone() {
  topTransfer.value = null
  try { const s = await portal.orderStatus(topRef.value); if (s.access_code) voucher.value = { code: s.access_code, plan: s.plan } } catch { /* optional */ }
  await refresh(); info.value = voucher.value ? 'Plan bought. Your voucher is below.' : live.value ? 'Payment received. Your plan is ready: tap Connect now.' : 'Top-up received.'
}
const claimVoucher = () => act(async () => { await member.claim(voucher.value.code); voucher.value = null }, 'Voucher added to your account.')
const topup = (method) => act(async () => {
  const r = await member.topup(amount.value, method, undefined, siteSlug)
  if (r.transfer) { topRef.value = r.reference; topTransfer.value = r.transfer; return }
  const done = await openCard(r.authorization_url)
  if (done !== 'redirected') await settleTopup(r.reference)
})
/// "Pay and get it": pay only what the plan is short of; the plan is bought the moment the money arrives.
const getIt = (p) => act(async () => {
  const r = await member.topup(0, canPayByTransfer.value ? 'transfer' : 'card', p.id, siteSlug)
  if (r.transfer) { topRef.value = r.reference; topTransfer.value = r.transfer; return }
  const done = await openCard(r.authorization_url)
  if (done !== 'redirected') await settleTopup(r.reference)
})
const buy = (p) => act(async () => { const r = await member.buy(p.id, siteSlug); if (r.access_code) voucher.value = { code: r.access_code, plan: p.name } }, p.name + ' bought.')
const claim = () => act(async () => { const r = await member.claim(claimCode.value); claimCode.value = ''; info.value = r.moved + ' plan(s) added.' })
const swap = () => act(async () => { await member.swap({ entitlement_id: swapping.value.entitlement_id, old_device_id: swapping.value.device_id, new_mac: newMac.value }); swapping.value = null; newMac.value = '' }, 'Device replaced.')
async function connect() {
  error.value = ''
  if (!agree.value) { error.value = 'Please accept the terms to continue.'; return }
  busy.value = true
  try {
    const t = await member.connect({ site: siteSlug, mac: h.mac, accept_terms: true })
    if (!loginAtRouter(t)) error.value = 'We could not reach the Wi-Fi router from here. Reconnect to the Wi-Fi and try again.'
  } catch (e) { fail(e) } finally { busy.value = false }
}
async function signOut() { try { await member.logout() } catch { /* already gone */ } memberToken.clear(); router.replace('/member') }
onMounted(load)
</script>
