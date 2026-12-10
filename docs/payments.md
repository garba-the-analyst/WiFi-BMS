# Payment gateways

Paystack, Bachs, Flutterwave, Monnify (Moniepoint) and Korapay can all be switched on at once. Customers are sent to the first healthy one;
if it is down, the next is tried at once, so a customer is not left without a way to pay. Moniepoint's collections product is
Monnify. **OPay, PalmPay and Kuda are not integrated**: no public pay-in (collections) API could be confirmed for them.
Customers can still pay *from* their OPay, PalmPay or Kuda app, because the transfer screen shows an ordinary bank account.
Add a provider when you have its merchant API documentation and a sandbox account.

## Who can change this
Only the **system admin** and the **CEO** (the `secrets` permission). Admins and customer reps get "forbidden" on every
gateway and key endpoint (covered by a test). Keys are pasted in **Admin → Payment gateways**, stored encrypted with the
platform master key, never shown again, and never in code or `.env` files. Each change is in the audit log (which fields
changed, never their values).

## Paying on our own page
Customers never see a provider's page for bank transfer, and see our own branding throughout:
- **Bank transfer (default button).** The platform asks the provider for a one-off account number for exactly this
  amount (Paystack Charge API, Flutterwave `bank_transfer`, Monnify `init-payment`, Korapay `charges/bank-transfer`) and the
  portal shows bank, account, name and amount with Copy buttons and a countdown. It checks for the payment every 5 s and
  also confirms through the provider's webhook. "I have sent the money" asks the provider immediately. The provider's name is
  never sent to the browser. Bachs cannot show an account on our page, so when no other provider can,
  the transfer button falls back to a Bachs hosted checkout restricted to bank transfer: the customer
  sees a one-off account number (valid 30 minutes) on Bachs' page, tied to the order, and confirmation
  arrives by the same webhook. Bachs' permanent virtual account is deliberately not used: one shared
  number with no order tied to it.
- **Card.** Card numbers are **not** typed into our own server: that would make you responsible for full PCI-DSS compliance
  (annual audit, network scans, liability for a breach). With Paystack the secure card box opens on top of our page (no redirect).
  Other providers' card pages open as before (their hosts need to be in the hotspot walled garden: see `deploy/routeros-hotspot.rsc`).
- Fall-back and smart routing apply to both. For transfers only providers that can show an account are tried.

Money safety is unchanged: a payment is granted only after the provider's own API confirms reference, status, currency and the
exact amount. Overpaying is fine only if the provider reports exactly the plan price; a short payment is flagged for review,
not granted.


Everything is controlled in **Admin → Payment gateways** (needs the `secrets` permission, i.e. owner/system admin):
switch on/off, order (1 = first), keys, a **Test keys** button, health and last-24-hours sales per provider, and the
routing mode.

## Routing modes
- **Smart** (default): your order, except a provider that has failed 3 or more times in 15 minutes (and failed more than it
  succeeded) goes to the back until it recovers. A short in-memory breaker also skips a provider that has just failed.
- **Strict order**: always your order. A provider that fails for one payment is still skipped for that payment.

## How a payment is confirmed (all providers)
1. The provider sends a webhook to `https://<host>/v1/t/<tenant>/webhooks/<provider>`.
2. The **signature is checked over the raw body** (HMAC; Flutterwave uses its secret-hash header). Forged or stale (> 5 min,
   where the provider signs a time) notifications are rejected with 401 and logged.
3. The webhook alone is never trusted: the platform asks the provider's API for the transaction and compares
   reference, status, currency and the exact amount (integer kobo; no floating point).
4. A confirmation from a provider other than the one the order was opened with is refused (`wrong_gateway`) and logged.
5. A wrong amount puts the order on **Payments needing review** (refund), never provisions it.

## Webhook setup per provider
| Provider | Where | What to enter |
|---|---|---|
| Paystack | Settings → API Keys & Webhooks | webhook URL from the admin page |
| Bachs | Developers → Webhooks | URL from the admin page; copy the signing secret into the gateway form |
| Flutterwave | Settings → Webhooks | URL; "Secret hash" = the value you typed in the gateway form |
| Monnify | Settings → Webhooks (transaction completion) | URL; the secret key signs the call |
| Korapay | Settings → API Configuration → Webhook URL | URL; the secret key signs the `data` object (`x-korapay-signature`) |

## Before going live (do this once per provider, with sandbox keys)
1. Add the keys, press **Test keys** (must say "keys work").
2. Put the provider first, buy the cheapest plan from a phone, pay in the sandbox.
3. Confirm: order becomes provisioned, the customer gets the code, **Orders** shows the provider name.
4. Resend the same webhook from the dashboard: nothing more is granted (idempotent).
5. Turn the provider's switch off and on; confirm customers go to the next provider.

## Testing transfers in the sandbox
Paystack/Flutterwave/Korapay mark sandbox transfers paid automatically after a short wait; Monnify has a "simulate transfer" tool.
Check: account appears, countdown runs, paying the exact amount flips the page to "Paid" within a minute, paying a different
amount is **not** granted (it shows under Orders needing review), and resending the webhook grants nothing twice.

## Honest limits
- Confirmed from the providers' own pages: Paystack and Flutterwave transfer requests and answers, Monnify init-payment, Korapay's transfer request and answer and webhook signing, and Bachs's checkout creation, retrieve-payment (`GET /v1/payments/{charge_id}`) and refund shapes. NOT confirmed (fail closed): Korapay's verify and key-test URLs, Monnify's `bankCode` for init-payment.
- Bachs verification follows the documented payment object (`payment_id`, `amount_paid`, `fees{amount,currency}`,
  lowercase status); a notification may carry `checkout_id` without our `reference`, or arrive as
  `checkout.completed`, and both are matched to the order and then re-verified with Bachs before anything is granted.
  The sandbox run above is still how you confirm a live account end to end. Report the exact error text if a step fails.
- Refunds from this system: Paystack, Bachs, Flutterwave. Monnify refunds are done in their dashboard.
