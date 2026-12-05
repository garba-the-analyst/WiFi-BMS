# Payment gateways

Paystack, Bachs, Flutterwave and Monnify can all be switched on at once. Customers are sent to the first healthy one;
if it is down, the next is tried at once, so a customer is not left without a way to pay. OPay and Moniepoint are not
integrated: pay through them via Paystack/Flutterwave checkout, or ask for a direct integration once you have their API
documentation and a merchant account.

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

## Before going live (do this once per provider, with sandbox keys)
1. Add the keys, press **Test keys** (must say "keys work").
2. Put the provider first, buy the cheapest plan from a phone, pay in the sandbox.
3. Confirm: order becomes provisioned, the customer gets the code, **Orders** shows the provider name.
4. Resend the same webhook from the dashboard: nothing more is granted (idempotent).
5. Turn the provider's switch off and on; confirm customers go to the next provider.

## Honest limits
- Provider endpoints were written from public documentation and fake-server tests; Bachs's "retrieve a payment" call could
  not be confirmed, so it fails **closed** (the payment stays pending, never granted wrongly). The sandbox run above
  is how you confirm each one. Report the exact error text if a step fails.
- Refunds from this system: Paystack, Bachs, Flutterwave. Monnify refunds are done in their dashboard.
