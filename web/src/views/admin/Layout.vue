<template>
  <div class="admin">
    <nav class="side" aria-label="Main">
      <div class="brand">{{ cfg.brand }}</div>
      <div v-if="sites.length > 1" style="padding:0 10px">
        <label for="siteswitch" class="small muted">Looking at</label>
        <select id="siteswitch" :value="currentSite" @change="setCurrentSite($event.target.value)"><option value="">All sites</option><option v-for="s in sites" :key="s.slug" :value="s.slug">{{ s.name }}</option></select>
      </div>
      <router-link v-for="l in links" :key="l.to" :to="l.to" :exact="l.to === '/admin'">{{ l.label }}</router-link>
      <div style="flex:1"></div>
      <div class="small muted" style="padding:0 10px" v-if="session.me">{{ session.me.display_name || session.me.email }}<br />{{ roleLabel(session.me.role) }}</div>
      <button class="btn ghost small" @click="signOut">Sign out</button>
    </nav>
    <main class="main"><router-view /></main>
  </div>
</template>
<script setup>
import { computed, ref, onMounted } from 'vue'
import { useRouter } from 'vue-router'
import { admin, adminToken, config, currentSite, setCurrentSite, setAdminExpiredHandler, setMfaRequiredHandler } from '../../api'
import { session, can, clearSession } from '../../session'
import { roleLabel } from '../../format'

const cfg = config(), router = useRouter()
const sites = ref([])
onMounted(async () => {
  try {
    sites.value = await admin.sites()
    // A remembered site that no longer exists falls back to all sites.
    if (currentSite.value && !sites.value.some((s) => s.slug === currentSite.value)) setCurrentSite('')
  } catch { /* the menu still works without the switcher */ }
})
// Every entry names the permission the server checks; people only see what they may open.
const all = [
  { to: '/admin', label: 'Overview', perm: 'dashboard' }, { to: '/admin/analytics', label: 'Analytics', perm: 'dashboard' },
  { to: '/admin/customers', label: 'Customers', perm: 'customers' }, { to: '/admin/orders', label: 'Orders & refunds', perm: 'orders' },
  { to: '/admin/vouchers', label: 'Vouchers', perm: 'manual_sale' }, { to: '/admin/complaints', label: 'Complaints', perm: 'complaints' },
  { to: '/admin/plans', label: 'Plans', perm: 'plans_read' }, { to: '/admin/live', label: 'Live', perm: 'dashboard' }, { to: '/admin/network', label: 'Network', perm: 'dashboard' }, { to: '/admin/devices', label: 'Devices', perm: 'devices' },
  { to: '/admin/traffic', label: 'Traffic', perm: 'dashboard' }, { to: '/admin/sites', label: 'Sites', perm: 'devices' },
  { to: '/admin/errors', label: 'Error log', perm: 'errors_view' }, { to: '/admin/security', label: 'Security', perm: 'dashboard' },
  { to: '/admin/gateways', label: 'Payment gateways', perm: 'secrets' }, { to: '/admin/staff', label: 'Staff', perm: 'users' }, { to: '/admin/audit', label: 'Activity log', perm: 'activity' },
  { to: '/admin/settings', label: 'Settings', perm: null },
]
const links = computed(() => all.filter((l) => !l.perm || can(l.perm)))
const toLogin = () => { clearSession(); router.replace({ path: '/admin/login', query: { next: router.currentRoute.value.fullPath } }) }
setAdminExpiredHandler(toLogin)
setMfaRequiredHandler(() => router.replace('/admin/setup'))
async function signOut() { try { await admin.logout() } catch { /* ignore */ } adminToken.clear(); clearSession(); router.replace('/admin/login') }
</script>
