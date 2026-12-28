<template>
  <div class="shell">
    <header class="top">
      <span class="brand">{{ cfg.brand }}</span>
      <router-link to="/member" class="small">Member sign in</router-link>
    </header>

    <h1>Get online</h1>
    <p v-if="site?.name" class="small" style="margin:2px 0 0"><strong>{{ site.name }}</strong><span v-if="site.description" class="muted"> · {{ site.description }}</span></p>
    <p v-if="site?.welcome_message" class="notice" style="margin:10px 0 0">{{ site.welcome_message }}</p>
    <p class="muted" style="margin:6px 0 16px">You are connected to the Wi-Fi. Enter your access code, sign in, or buy a plan. Time only counts while you are using the internet.</p>

    <div class="card stack" style="margin-bottom:16px">
      <h2>Already have access?</h2>
      <router-link class="btn block" to="/connect">Enter my access code</router-link>
      <router-link class="btn ghost block" to="/member">Sign in to my account</router-link>
    </div>

    <router-link v-if="last" to="/usage" class="card row between" style="color:inherit;text-decoration:none;margin-bottom:16px">
      <span><strong>Check my usage</strong><br /><span class="muted small">See the time, data and voucher status</span></span>
      <span aria-hidden="true">›</span>
    </router-link>

    <h2 style="margin:20px 0 8px">Buy a plan</h2>

    <div v-if="loading" class="row" style="justify-content:center;padding:30px"><span class="spinner" aria-label="Loading plans"></span></div>
    <Notice :text="error" kind="bad" />

    <div class="stack" v-if="plans.length" role="radiogroup" aria-label="Plans">
      <button v-for="p in plans" :key="p.id" type="button" role="radio" :aria-checked="picked?.id === p.id" class="card plan" :class="{ picked: picked?.id === p.id }"
        style="width:100%;text-align:left;cursor:pointer;font:inherit;color:inherit" @click="picked = p">
        <span>
          <strong>{{ p.name }}</strong><br />
          <span class="muted small">{{ describe(p) }}</span>
        </span>
        <span class="price">{{ naira(p.price_kobo) }}</span>
      </button>
    </div>
    <p v-else-if="!loading && !error" class="muted">No plans are on sale right now.</p>

    <div v-if="noPaymentMethod" class="notice warn" style="margin:16px 0">
      No payment method is set up for this site yet. Please ask the owner to add one, or buy an access code from staff.
    </div>

    <form v-if="picked && !transfer && !noPaymentMethod" class="card stack" style="margin-top:16px" @submit.prevent>
      <h2>Pay for {{ picked.name }}</h2>
      <div>
        <label for="phone">Your phone number</label>
        <input id="phone" v-model="phone" type="tel" inputmode="tel" autocomplete="tel" placeholder="0801 234 5678" required />
        <p class="muted small" style="margin:4px 0 0">We send your receipt and access code to this number.</p>
      </div>
      <div>
        <label for="email">Email (optional)</label>
        <input id="email" v-model="email" type="email" autocomplete="email" placeholder="you@example.com" />
      </div>
      <Notice :text="payError" kind="bad" />
      <div class="stack" v-if="!transfer">
        <button v-if="canPayByTransfer" class="btn block" type="button" :disabled="!!paying" @click="pay('transfer')">{{ paying === 'transfer' ? 'Getting your account…' : 'Pay by bank transfer' }}</button>
        <button v-if="canPayByCard" class="btn ghost block" type="button" :disabled="!!paying" @click="pay('card')">{{ paying === 'card' ? 'Opening secure card form…' : 'Pay by card' }}</button>
        <p v-if="canPayByCard" class="muted small" style="margin:0;text-align:center">If the card page does not open on Wi-Fi, use bank transfer above, or switch on mobile data and try again.</p>
        <p class="muted small" style="margin:0;text-align:center">Transfer from any bank or wallet app. Your card details are handled by a secure payment box and never stored here.</p>
      </div>
    </form>
    <div v-if="picked && transfer" class="card" style="margin-top:16px">
      <TransferPay :reference="transferRef" :transfer="transfer" @paid="router.push('/order/' + transferRef)" @restart="transfer = null" />
    </div>
    <p class="muted small" style="margin-top:20px;text-align:center">Something wrong? <router-link to="/help">Report a problem</router-link><span v-if="site?.support_phone"> · Call {{ site.support_phone }}</span></p>
  </div>
</template>

<script setup>
import { ref, computed, onMounted } from 'vue'
import { portal, config } from '../api'
import { hotspot } from '../hotspot'
import { naira, duration, bytes, plausiblePhone } from '../format'
import Notice from '../components/Notice.vue'
import TransferPay from '../components/TransferPay.vue'
import { openCard } from '../pay'
import { useRouter } from 'vue-router'

const cfg = config()
const site = ref(null)
const plans = ref([]), picked = ref(null), loading = ref(true), error = ref('')
const router = useRouter()
const phone = ref(''), email = ref(''), paying = ref(''), payError = ref('')
const transfer = ref(null), transferRef = ref('')
const last = ref(null)
try { last.value = JSON.parse(localStorage.getItem('bms_last_session') || 'null') } catch { /* ignore */ }

function describe(p) {
  const parts = []
  if (p.kind !== 'data' && p.active_seconds) parts.push(duration(p.active_seconds) + ' of use')
  if (p.kind !== 'time' && p.data_bytes) parts.push(bytes(p.data_bytes))
  parts.push(p.device_limit === 1 ? '1 device' : p.device_limit + ' devices')
  parts.push('valid ' + duration(p.valid_seconds))
  return parts.join(' · ')
}

/// Which payment buttons to show, gated by what this site actually has configured.
const payments = computed(() => site.value?.payments ?? { card: false, transfer: false })
const canPayByCard = computed(() => payments.value.card === true)
const canPayByTransfer = computed(() => payments.value.transfer === true)
const noPaymentMethod = computed(() => !canPayByCard.value && !canPayByTransfer.value)

onMounted(async () => {
  const slug = hotspot()?.site || cfg.site
  portal.site(slug).then((s) => { site.value = s }).catch(() => { /* the plans below report a bad site */ })
  try { plans.value = await portal.plans(slug) } catch (e) { error.value = e.message } finally { loading.value = false }
})

async function pay(method) {
  payError.value = ''
  if (!plausiblePhone(phone.value)) { payError.value = 'Enter a valid phone number, like 0801 234 5678.'; return }
  paying.value = method
  try {
    const o = await portal.order({ site: hotspot()?.site || cfg.site, plan_id: picked.value.id, phone: phone.value, email: email.value || undefined, method })
    try { localStorage.setItem('bms_last_order', o.reference) } catch { /* ignore */ }
    if (o.transfer) { transferRef.value = o.reference; transfer.value = o.transfer; return }
    // Card: the secure box opens on this page. When the customer finishes, or closes it, go to the order page,
    // which confirms the payment (or shows "still waiting") either way.
    const r = await openCard(o.authorization_url)
    if (r !== 'redirected') router.push('/order/' + o.reference)
  } catch (e) { payError.value = e.message } finally { paying.value = '' }
}
</script>
