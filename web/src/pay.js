// Paying on OUR page.
//
// * Bank transfer: the platform asks the payment provider for a one-off account number and we show it
//   (components/TransferPay.vue). Nothing leaves our page.
// * Card: card numbers are never typed into our own server (that would make us responsible for full PCI-DSS
//   compliance). Instead the provider's secure box opens ON TOP of our page. Paystack supports that; for other
//   providers the hosted page opens, as before.

export const PAYSTACK_POPUP = 'https://js.paystack.co/v2/inline.js'

/** `https://checkout.paystack.com/abc123` -> `abc123`; anything else -> null. */
export function paystackAccessCode(url) {
  try {
    const u = new URL(url)
    if (u.protocol !== 'https:' || u.hostname !== 'checkout.paystack.com') return null
    const code = u.pathname.replace(/^\/+|\/+$/g, '')
    return /^[A-Za-z0-9]{6,64}$/.test(code) ? code : null
  } catch { return null }
}

/** 90 -> "1:30", 3725 -> "1:02:05", <=0 -> "0:00". */
export function clock(secs) {
  const s = Math.max(0, Math.floor(secs))
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), r = s % 60
  const two = (n) => String(n).padStart(2, '0')
  return h ? `${h}:${two(m)}:${two(r)}` : `${m}:${two(r)}`
}

/** Naira with kobo only when needed, plain digits for pasting into a bank app: 50050 -> "500.50", 50000 -> "500". */
export function plainNaira(kobo) {
  const k = Math.round(Number(kobo) || 0)
  const n = Math.floor(k / 100), r = k % 100
  return r ? `${n}.${String(r).padStart(2, '0')}` : String(n)
}

let loading = null
function loadPopup() {
  if (window.PaystackPop) return Promise.resolve()
  if (loading) return loading
  loading = new Promise((resolve, reject) => {
    const s = document.createElement('script')
    s.src = PAYSTACK_POPUP
    s.async = true
    s.onload = () => (window.PaystackPop ? resolve() : reject(new Error('popup missing')))
    s.onerror = () => { loading = null; reject(new Error('popup blocked')) }
    document.head.appendChild(s)
  })
  return loading
}

/**
 * Open the card payment for `authorizationUrl` without leaving the page when possible.
 * Resolves 'done' (the customer finished in the box), 'closed' (they closed it), or 'redirected'.
 */
export async function openCard(authorizationUrl, { onRedirect = (u) => window.location.assign(u) } = {}) {
  const code = paystackAccessCode(authorizationUrl)
  if (code) {
    try {
      await loadPopup()
      return await new Promise((resolve) => {
        const pop = new window.PaystackPop()
        pop.resumeTransaction(code, { onSuccess: () => resolve('done'), onCancel: () => resolve('closed'), onError: () => { onRedirect(authorizationUrl); resolve('redirected') } })
      })
    } catch { /* script blocked or offline: use the hosted page */ }
  }
  onRedirect(authorizationUrl)
  return 'redirected'
}
