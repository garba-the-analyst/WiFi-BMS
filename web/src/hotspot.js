// What the router tells us when it sends a customer here, kept for the whole visit.
// The router's login.html redirects to:
//   /?site=<site>&mac=$(mac)&link=$(link-login-only)&logout=$(link-logout)&dst=$(link-orig-esc)
import { config } from './api'
import { safeHotspotLink } from './format'

const KEY = 'bms_hotspot'

export function captureHotspotParams(search = window.location.search) {
  const p = new URLSearchParams(search)
  const mac = p.get('mac')
  if (!mac) return
  const info = {
    mac,
    link: p.get('link') || '',
    logout: p.get('logout') || '',
    dst: p.get('dst') || '',
    site: p.get('site') || '',
  }
  try { sessionStorage.setItem(KEY, JSON.stringify(info)) } catch { /* ignore */ }
}

export function hotspot() {
  try { return JSON.parse(sessionStorage.getItem(KEY) || 'null') } catch { return null }
}

/**
 * Log this device in at the router with a one-time ticket. Returns false if we
 * have nowhere safe to send it.
 *
 * After the router accepts the login it follows `dst`, so we point that at the
 * customer's usage page instead of the page they first tried to open. The same
 * flow is used by every site: the site slug and MAC came from the router.
 */
export function loginAtRouter(ticket) {
  const h = hotspot()
  const link = h && safeHotspotLink(h.link, config().hotspotHosts || [])
  if (!link) return false
  const u = new URL(link)
  u.searchParams.set('username', ticket.username)
  u.searchParams.set('password', ticket.password)

  let after = new URL('/', window.location.origin).toString()
  if (h.mac) {
    const back = new URL('/usage', window.location.origin)
    back.searchParams.set('username', ticket.username)
    back.searchParams.set('mac', h.mac)
    if (h.site) back.searchParams.set('site', h.site)
    after = back.toString()
    // Keep the ticket id so the usage page still works after a reload or a
    // return visit. It can only read usage; it cannot reconnect.
    try {
      localStorage.setItem('bms_last_session', JSON.stringify({
        username: ticket.username, mac: h.mac, site: h.site || '', dst: h.dst || '',
      }))
    } catch { /* private mode */ }
  }
  u.searchParams.set('dst', after)
  window.location.assign(u.toString())
  return true
}

/** The router's logout address for this visit, if it gave us one. */
export function logoutLink() {
  const h = hotspot()
  if (!h) return null
  const link = safeHotspotLink(h.logout, config().hotspotHosts || [])
  if (!link) return null
  const u = new URL(link)
  if (!u.searchParams.has('erase-cookie')) u.searchParams.set('erase-cookie', 'on')
  return u.toString()
}
