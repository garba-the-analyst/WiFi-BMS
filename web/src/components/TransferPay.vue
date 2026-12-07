<template>
  <div class="stack" role="region" aria-label="Pay by bank transfer">
    <div class="row between"><h2 style="margin:0">Send {{ naira(transfer.amount_kobo) }}</h2>
      <span v-if="left !== null && left > 0" class="chip warn" :title="'This account works for ' + clock(transfer.expires_in_secs)">Valid for {{ clock(left) }}</span></div>
    <p class="muted small" style="margin:0">Open any bank or wallet app (your bank, OPay, PalmPay, Kuda, Moniepoint…) and send <strong>exactly</strong> this amount to this account. Your plan is activated here as soon as the money arrives.</p>

    <div v-if="expired" class="stack">
      <Notice text="This account has expired. Do not send money to it. Start again to get a new one." kind="warn" />
      <button class="btn block" type="button" @click="$emit('restart')">Get a new account</button>
    </div>
    <template v-else>
      <dl class="acct">
        <div><dt>Bank</dt><dd>{{ transfer.bank_name }}</dd></div>
        <div><dt>Account number</dt><dd class="mono big">{{ transfer.account_number }}</dd><button type="button" class="btn ghost small" @click="copy('acct', transfer.account_number)">{{ copied === 'acct' ? 'Copied' : 'Copy' }}</button></div>
        <div v-if="transfer.account_name"><dt>Account name</dt><dd>{{ transfer.account_name }}</dd></div>
        <div><dt>Amount</dt><dd class="mono big">{{ naira(transfer.amount_kobo) }}</dd><button type="button" class="btn ghost small" @click="copy('amt', plainNaira(transfer.amount_kobo))">{{ copied === 'amt' ? 'Copied' : 'Copy' }}</button></div>
      </dl>
      <div class="row" role="status" aria-live="polite"><span class="spinner" aria-hidden="true"></span><span>{{ message }}</span></div>
      <button class="btn block" type="button" :disabled="checking" @click="check(true)">{{ checking ? 'Checking…' : 'I have sent the money' }}</button>
      <p class="muted small" style="margin:0">Send only this amount, once. A different amount cannot be matched automatically; keep your bank receipt and reference <span class="mono">{{ reference }}</span> if you need help.</p>
    </template>
  </div>
</template>
<script setup>
import { ref, computed, onMounted, onUnmounted } from 'vue'
import { portal } from '../api'
import { naira } from '../format'
import { clock, plainNaira } from '../pay'
import Notice from './Notice.vue'

const props = defineProps({ reference: { type: String, required: true }, transfer: { type: Object, required: true } })
const emit = defineEmits(['paid', 'restart'])
const started = Date.now()
const now = ref(Date.now())
const checking = ref(false), message = ref('Waiting for your transfer…'), copied = ref('')
let poll = null, tick = null

const left = computed(() => (props.transfer.expires_in_secs ? Math.max(0, props.transfer.expires_in_secs - Math.floor((now.value - started) / 1000)) : null))
const expired = computed(() => left.value === 0)

async function check(manual) {
  if (checking.value) return
  checking.value = true
  try {
    const s = await portal.orderCheck(props.reference)
    if (['provisioned', 'paid', 'refund_flagged'].includes(s.status)) { message.value = 'Payment received.'; stop(); emit('paid'); return }
    if (s.status === 'failed' || s.status === 'expired') { message.value = 'This payment expired.'; stop(); return }
    message.value = manual ? 'Not received yet. Banks can take a minute; we keep checking.' : 'Waiting for your transfer…'
  } catch (e) {
    // A busy provider or a rate limit must not look like a failed payment.
    message.value = manual ? 'Could not check just now. We keep trying.' : message.value
  } finally { checking.value = false }
}
function stop() { clearInterval(poll); clearInterval(tick); poll = tick = null }
async function copy(what, text) { try { await navigator.clipboard.writeText(text); copied.value = what; setTimeout(() => { copied.value = '' }, 1500) } catch { /* the number is selectable */ } }
onMounted(() => { poll = setInterval(() => check(false), 5000); tick = setInterval(() => { now.value = Date.now() }, 1000) })
onUnmounted(stop)
</script>
<style scoped>
.acct { margin: 0; display: grid; gap: 8px }
.acct > div { display: flex; align-items: center; gap: 10px; border: 1px solid var(--line, #e3e8ee); border-radius: 12px; padding: 10px 12px }
.acct dt { font-size: 12px; color: var(--muted); width: 108px; flex: none }
.acct dd { margin: 0; flex: 1; word-break: break-all }
.big { font-size: 20px; font-weight: 700; letter-spacing: .5px }
</style>
