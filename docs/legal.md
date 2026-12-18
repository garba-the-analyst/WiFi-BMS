# Terms of Use and Privacy Policy

One source, two outputs, so the Word document and the platform never disagree.

| File | What it is |
|---|---|
| `legal/content.mjs` | **The text.** Edit this file only. The `operator` block at the top holds the facts only the business knows. |
| `legal/build.mjs` | Generates the outputs below. |
| `web/public/terms.html`, `privacy.html`, `legal.css` | The pages customers see at `/terms.html` and `/privacy.html` (generated, committed). Static on purpose: they load before login and without JavaScript. The stylesheet is a file because the site's CSP forbids inline `<style>`. |
| `legal/out/Terms-and-Privacy.docx` | The Word document (generated, not committed). |

## Change the text
```
cd legal && npm install          # first time only
# edit content.mjs
node build.mjs                   # rebuilds the pages and the Word file; lists any field still empty
node build.mjs --strict          # same, but fails while any field is empty (use before a release)
```
Then rebuild the web image (`docker compose build caddy` or the web build you use) so the pages are served.

## Before it goes live (fill in `operator` in `legal/content.mjs`)
`legalName`, `registration`, `address`, `email`, `phone`, `dpo`, `ndpcStatus`. Until they are filled the Word file shows them as
yellow `[placeholders]` and the web pages show plain `[placeholders]`.

## Changing the version
When the text changes in a way customers must re-accept, update **both** `meta.version` in `legal/content.mjs` **and**
`TERMS_VERSION` in `api/src/radius.rs` (they must match). Every acceptance is recorded in `consents` with that version, the
time, the IP and the browser.

## Where customers see it
- A "Terms of use / Privacy policy" footer on every customer page.
- The acceptance checkbox on the connect page and the member page links to both.

## Statements in the text that the platform must keep true
- Network flow records are deleted after 14 days (`FLOW_DAYS`, `api/src/traffic.rs`); link totals after 400 days; device snapshots after 30 days.
- "We review and delete or anonymise records at least every 24 months" and "six years for payment records" are policy promises:
  the platform does not yet delete session, device or account records automatically. Either run that review by hand or ask for a retention sweep.
- The "away limit" in the voucher table matches the `abandon_after_s` plan setting (branch `feat/voucher-away-rule`).
- Payment providers listed in the policy: Paystack, Flutterwave, Monnify, Korapay, Bachs. Add any provider you switch on.

## Have a Nigerian lawyer check
This is a careful draft for a Nigerian operator (NDPA 2023, FCCPC Act 2018, Cybercrimes Act 2015), not legal advice. Points to settle with the lawyer:
NDPC registration duty; how long the law requires you to keep connection records (the Cybercrimes Act has a retention period for service providers that is longer than the 14-day flow retention); NCC licence conditions; the liability cap and governing-law wording; and whether you must appoint a Data Protection Officer.
