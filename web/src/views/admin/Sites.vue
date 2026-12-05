<template>
  <div>
    <div class="head"><h1>Sites</h1><button v-if="canWrite" class="btn" @click="edit(null)">New site</button></div>
    <p class="muted small" style="margin:-8px 0 16px">Each site is one place you run Wi-Fi. It has its own name, plans, prices, hardware and customers. Pick a site in the menu on the left to see only that site.</p>
    <Notice :text="error" kind="bad" /><Notice :text="info" kind="ok" />

    <form v-if="form" class="panel stack" @submit.prevent="save">
      <h2>{{ form.id ? 'Edit ' + form.name : 'New site' }}</h2>
      <div class="formgrid">
        <div><label for="sn">Name customers and staff see</label><input id="sn" v-model="form.name" required maxlength="80" placeholder="Neighbourhood" /></div>
        <div v-if="!form.id"><label for="ss">Short name (cannot be changed later)</label><input id="ss" v-model="form.slug" required pattern="[a-z0-9\-]{2,40}" maxlength="40" placeholder="neighbourhood" /><p class="muted small" style="margin:4px 0 0">Lowercase letters, digits and dashes. The router's login page uses it.</p></div>
        <div><label for="st">Status</label><select id="st" v-model="form.status"><option value="active">Active (selling)</option><option value="planned">Planned</option><option value="maintenance">Maintenance (not selling)</option><option value="retired">Retired</option></select></div>
        <div><label for="sz">Time zone</label><input id="sz" v-model="form.timezone" maxlength="64" /></div>
        <div><label for="sp">Support phone (this site)</label><input id="sp" v-model="form.support_phone" maxlength="30" placeholder="Uses the business number if empty" /></div>
        <div><label for="sa">Address / area</label><input id="sa" v-model="form.address" maxlength="200" /></div>
        <div><label for="la">Latitude</label><input id="la" v-model.number="form.latitude" type="number" step="any" min="-90" max="90" /></div>
        <div><label for="lo">Longitude</label><input id="lo" v-model.number="form.longitude" type="number" step="any" min="-180" max="180" /></div>
      </div>
      <div><label for="sd">Description</label><input id="sd" v-model="form.description" maxlength="200" /></div>
      <div><label for="sw">Welcome message on this site's portal</label><input id="sw" v-model="form.welcome_message" maxlength="400" placeholder="Welcome to the neighbourhood Wi-Fi" /></div>
      <Notice :text="formError" kind="bad" />
      <div class="row"><button class="btn" :disabled="busy">Save site</button><button type="button" class="btn ghost" @click="form = null">Cancel</button></div>
    </form>

    <div class="panel tablewrap"><table>
      <thead><tr><th>Site</th><th>Status</th><th class="right">Plans on sale</th><th class="right">Devices</th><th class="right">Online now</th><th>Site agent</th><th></th></tr></thead>
      <tbody>
        <tr v-for="s in sites" :key="s.id" :style="{ background: currentSite === s.slug ? 'var(--soft)' : '' }">
          <td><strong>{{ s.name }}</strong><div class="muted small"><span class="mono">{{ s.slug }}</span>{{ s.address ? ' · ' + s.address : '' }}</div>
            <div class="muted small">Customer link: <span class="mono">/?site={{ s.slug }}</span></div></td>
          <td><span :class="['chip', s.status === 'active' ? 'ok' : s.status === 'maintenance' ? 'warn' : '']">{{ s.status }}</span></td>
          <td class="right">{{ s.plans_on_sale }}</td><td class="right">{{ s.devices }}</td><td class="right">{{ s.online_now }}</td>
          <td class="small">{{ s.agent_last_seen ? ago(s.agent_last_seen) : 'never heard from' }}</td>
          <td class="nowrap"><button class="btn ghost small" @click="view(s, '/admin/devices')">Devices</button> <button class="btn ghost small" @click="view(s, '/admin/traffic')">Traffic</button> <button v-if="canWrite" class="btn ghost small" @click="edit(s)">Edit</button></td></tr>
        <tr v-if="!sites.length"><td colspan="7" class="muted">No sites yet.</td></tr>
      </tbody></table></div>
  </div>
</template>
<script setup>
import { ref, computed, onMounted } from 'vue'
import { useRouter } from 'vue-router'
import { admin, currentSite, setCurrentSite } from '../../api'
import { can } from '../../session'
import { ago } from '../../format'
import Notice from '../../components/Notice.vue'

const router = useRouter()
const canWrite = computed(() => can('sites_write'))
const sites = ref([]), form = ref(null), busy = ref(false), error = ref(''), info = ref(''), formError = ref('')
async function load() { try { sites.value = await admin.sites() } catch (e) { error.value = e.message } }
function edit(s) {
  formError.value = ''; info.value = ''
  form.value = s
    ? { id: s.id, name: s.name, status: s.status, timezone: s.timezone, support_phone: s.support_phone || '', address: s.address || '', latitude: s.latitude ?? null, longitude: s.longitude ?? null, description: s.description || '', welcome_message: s.welcome_message || '' }
    : { id: null, slug: '', name: '', status: 'active', timezone: 'Africa/Lagos', support_phone: '', address: '', latitude: null, longitude: null, description: '', welcome_message: '' }
}
function view(s, path) { setCurrentSite(s.slug); router.push(path) }
async function save() {
  const f = form.value; formError.value = ''; busy.value = true
  const body = { ...f, latitude: f.latitude === '' ? null : f.latitude, longitude: f.longitude === '' ? null : f.longitude }
  try {
    if (f.id) await admin.updateSite(f.id, body); else await admin.createSite(body)
    info.value = 'Site saved.'; form.value = null; await load()
  } catch (e) { formError.value = e.message } finally { busy.value = false }
}
onMounted(load)
</script>
