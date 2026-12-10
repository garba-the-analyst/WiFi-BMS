//! Creating an order and opening the Paystack payment for it.
//!
//! The order row exists BEFORE the customer pays. Its `reference` is what ties
//! a later webhook back to it, and its `amount_kobo` is what we compare the
//! gateway's amount against. We never trust an amount sent by the browser:
//! the price always comes from the plan row.

use serde::{Deserialize, Serialize};
use sqlx::Row;
use uuid::Uuid;

use crate::codes::new_order_reference;
use crate::db::{audit, load_plan_for_site, tenant_id_by_slug, tenant_tx};
use crate::error::{AppError, Result};
use crate::gateways::{open_payment, open_transfer, open_transfer_checkout, PaymentIntent};
use crate::AppState;

#[derive(Debug, Deserialize)]
pub struct CreateOrder {
    pub site: String,
    pub plan_id: Uuid,
    pub phone: String,
    #[serde(default)]
    pub email: Option<String>,
    /// `"transfer"`: show a bank account on our own page. Anything else (or nothing): the card / hosted page, as before.
    #[serde(default)]
    pub method: Option<String>,
}

/// The bank account shown on our own page. Never names the provider: the customer sees OUR business.
#[derive(Debug, Clone, Serialize)]
pub struct TransferView {
    pub bank_name: String,
    pub account_number: String,
    pub account_name: String,
    pub amount_kobo: i64,
    pub expires_in_secs: Option<i64>,
    pub expires_at: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct CreatedOrder {
    pub reference: String,
    /// Empty when `transfer` is present.
    pub authorization_url: String,
    pub amount_kobo: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transfer: Option<TransferView>,
}

/// What opening a payment produced, whichever way the customer will pay.
pub struct Opening {
    pub provider: String,
    pub gateway_ref: Option<String>,
    pub authorization_url: String,
    pub transfer: Option<TransferView>,
    pub pay_method: &'static str,
}

/// Open a payment for `intent`: a transfer account when `method == Some("transfer")`, otherwise the hosted page.
/// Provider fall-back and routing apply to both.
pub async fn open_for(
    state: &AppState,
    tenant: Uuid,
    active: &[crate::gateways::ActiveGateway],
    intent: &PaymentIntent<'_>,
    method: Option<&str>,
) -> Result<Opening> {
    if method == Some("transfer") {
        // First choice: a transfer account shown on our own page (Paystack, Flutterwave, Monnify, Korapay).
        match open_transfer(state, tenant, active, intent).await {
            Ok(t) => {
                let a = t.account;
                return Ok(Opening {
                    provider: t.provider,
                    gateway_ref: a.gateway_ref.clone(),
                    authorization_url: String::new(),
                    transfer: Some(TransferView {
                        bank_name: a.bank_name,
                        account_number: a.account_number,
                        account_name: a.account_name,
                        amount_kobo: a.amount_kobo,
                        expires_in_secs: a.expires_in_secs,
                        expires_at: a.expires_at,
                    }),
                    pay_method: "transfer",
                });
            }
            Err(AppError::BadRequest(_)) => {
                // No account-on-our-page provider is set up. Fall back to a hosted checkout restricted to
                // bank transfer (Bachs): the customer pays into a one-off account number on that page.
                // Its error (or the plain "not available" when nobody can do either) reaches the portal.
                let i = open_transfer_checkout(state, tenant, active, intent).await?;
                return Ok(Opening {
                    provider: i.provider,
                    gateway_ref: i.gateway_ref,
                    authorization_url: i.authorization_url,
                    transfer: None,
                    pay_method: "transfer",
                });
            }
            Err(e) => return Err(e),
        }
    } else {
        let i = open_payment(state, tenant, active, intent).await?;
        Ok(Opening { provider: i.provider, gateway_ref: i.gateway_ref, authorization_url: i.authorization_url, transfer: None, pay_method: "card" })
    }
}

/// `0801 234 5678` and `+234 801 234 5678` both become `+2348012345678`.
/// Returns `None` if the result is not 8 to 15 digits.
pub fn normalise_phone(input: &str) -> Option<String> {
    let digits: String = input.chars().filter(|c| c.is_ascii_digit()).collect();
    let had_plus = input.trim_start().starts_with('+');
    let full = if had_plus {
        digits
    } else if digits.len() == 11 && digits.starts_with('0') {
        format!("234{}", &digits[1..]) // Nigerian national format
    } else {
        digits
    };
    if (8..=15).contains(&full.len()) {
        Some(format!("+{full}"))
    } else {
        None
    }
}

/// Paystack needs an email. Members and guests who give one use it; others get
/// a stable placeholder on the operator's own domain so receipts can still be matched.
pub fn payer_email(given: Option<&str>, phone: &str, fallback_domain: &str) -> String {
    match given.map(str::trim) {
        Some(e) if e.contains('@') && e.len() <= 120 => e.to_string(),
        _ => format!("{}@{}", phone.trim_start_matches('+'), fallback_domain),
    }
}

pub async fn create_order(state: &AppState, tenant_slug: &str, req: CreateOrder) -> Result<CreatedOrder> {
    let phone = normalise_phone(&req.phone).ok_or_else(|| AppError::BadRequest("enter a valid phone number".into()))?;
    let tenant = tenant_id_by_slug(&state.pool, tenant_slug).await?;

    // 1. Create the order inside the tenant's transaction.
    let mut tx = tenant_tx(&state.pool, tenant).await?;
    let site_id: Uuid = sqlx::query("SELECT id FROM sites WHERE slug = $1 AND status = 'active'")
        .bind(&req.site)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::NotFound)?
        .try_get("id")?;

    let plan = load_plan_for_site(&mut tx, req.plan_id, site_id).await?;
    let is_active: bool = sqlx::query("SELECT is_active FROM plans WHERE id = $1").bind(req.plan_id).fetch_one(&mut *tx).await?.try_get("is_active")?;
    if !is_active {
        return Err(AppError::NotFound);
    }
    if plan.price_kobo <= 0 {
        return Err(AppError::BadRequest("this plan cannot be bought online".into()));
    }

    let reference = new_order_reference();
    let order_id: Uuid = sqlx::query(
        "INSERT INTO orders (tenant_id, site_id, plan_id, reference, amount_kobo, phone, status)
         VALUES ($1, $2, $3, $4, $5, $6, 'created') RETURNING id",
    )
    .bind(tenant)
    .bind(site_id)
    .bind(req.plan_id)
    .bind(&reference)
    .bind(plan.price_kobo)
    .bind(&phone)
    .fetch_one(&mut *tx)
    .await?
    .try_get("id")?;

    let t = sqlx::query("SELECT payment_mode, paystack_subaccount FROM tenants WHERE id = $1").bind(tenant).fetch_one(&mut *tx).await?;
    let mode: String = t.try_get("payment_mode")?;
    let subaccount: Option<String> = t.try_get("paystack_subaccount")?;
    let active = state.load_active_gateways(&mut tx, tenant).await?;

    audit(
        &mut tx,
        tenant,
        "guest",
        Some(&phone),
        "order.created",
        Some(("order", &order_id.to_string())),
        serde_json::json!({ "plan": plan.name, "amount_kobo": plan.price_kobo, "site": req.site }),
    )
    .await?;
    tx.commit().await?;

    // 2. Open the payment with the first provider that accepts it (priority order, automatic fall-back).
    //    No database transaction is held open during these network calls.
    let email = payer_email(req.email.as_deref(), &phone, &state.config.fallback_email_domain);
    let callback = format!("{}/order/{}", state.config.public_base_url, reference);
    let init = open_for(
        state,
        tenant,
        &active,
        &PaymentIntent {
            reference: &reference,
            amount_kobo: plan.price_kobo,
            currency: "NGN",
            email: &email,
            callback_url: Some(&callback),
            paystack_subaccount: if mode == "subaccount" { subaccount.as_deref() } else { None },
            metadata: serde_json::json!({ "order_id": order_id, "plan": plan.name, "site": req.site }),
        },
        req.method.as_deref(),
    )
    .await;

    let mut tx = tenant_tx(&state.pool, tenant).await?;
    match init {
        Ok(i) => {
            sqlx::query("UPDATE orders SET status = 'pending', gateway = $2, gateway_ref = $3, pay_method = $4 WHERE id = $1 AND status = 'created'")
                .bind(order_id)
                .bind(&i.provider)
                .bind(&i.gateway_ref)
                .bind(i.pay_method)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            let amount = i.transfer.as_ref().map(|t| t.amount_kobo).unwrap_or(plan.price_kobo);
            Ok(CreatedOrder { reference, authorization_url: i.authorization_url, amount_kobo: amount, transfer: i.transfer })
        }
        Err(e) => {
            sqlx::query("UPDATE orders SET status = 'failed' WHERE id = $1 AND status = 'created'").bind(order_id).execute(&mut *tx).await?;
            audit(
                &mut tx,
                tenant,
                "system",
                None,
                "order.gateway_failed",
                Some(("order", &order_id.to_string())),
                serde_json::json!({ "error": e.to_string() }),
            )
            .await?;
            tx.commit().await?;
            Err(e)
        }
    }
}

#[derive(Debug, Serialize)]
pub struct OrderStatus {
    pub status: String,
    /// Shown once the order is provisioned, and only to someone who knows the
    /// unguessable order reference.
    pub access_code: Option<String>,
    pub plan: String,
}

pub async fn order_status(state: &AppState, tenant_slug: &str, reference: &str) -> Result<OrderStatus> {
    let tenant = tenant_id_by_slug(&state.pool, tenant_slug).await?;
    let mut tx = tenant_tx(&state.pool, tenant).await?;
    let row = sqlx::query(
        "SELECT o.status::text AS status, COALESCE(p.name, 'Wallet top-up') AS plan, c.code AS code
           FROM orders o
           LEFT JOIN plans p ON p.id = o.plan_id
           LEFT JOIN access_codes c ON c.id = o.access_code_id
          WHERE o.reference = $1",
    )
    .bind(reference)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    tx.commit().await?;
    Ok(OrderStatus { status: row.try_get("status")?, access_code: row.try_get("code")?, plan: row.try_get("plan")? })
}

/// "I have paid": ask the provider whether this order's payment arrived, and grant access if so.
/// Webhooks normally do this within seconds; this is the safety net when one is late or lost, and what the
/// payment page calls while it waits. The provider is the judge (never the browser), the answer is rate limited,
/// and fulfilment is idempotent, so calling it repeatedly can neither double-grant nor grant early.
pub async fn check_order(state: &AppState, tenant_slug: &str, reference: &str, ip: Option<&str>) -> Result<OrderStatus> {
    state.limiter.hit(&format!("order-check:{tenant_slug}:{reference}"), 20, std::time::Duration::from_secs(60))?;
    if let Some(ip) = ip {
        state.limiter.hit(&format!("order-check-ip:{ip}"), 120, std::time::Duration::from_secs(60))?;
    }
    let tenant = tenant_id_by_slug(&state.pool, tenant_slug).await?;
    let mut tx = tenant_tx(&state.pool, tenant).await?;
    let row: Option<(String, Option<String>, Option<String>)> =
        sqlx::query_as("SELECT status::text, gateway, gateway_ref FROM orders WHERE reference = $1").bind(reference).fetch_optional(&mut *tx).await?;
    let (status, gateway, gateway_ref) = row.ok_or(AppError::NotFound)?;
    if status != "pending" {
        tx.commit().await?;
        return order_status(state, tenant_slug, reference).await;
    }
    let provider = gateway.unwrap_or_else(|| "paystack".into());
    let creds = state.load_gateway_creds(&mut tx, tenant, &provider).await?;
    tx.commit().await?;
    let hint = crate::paystack::VerifyHint { charge_id: None, session_id: gateway_ref };
    match state.gateway.verify_with(&creds, reference, &hint).await {
        Ok(v) if v.reference == reference => {
            crate::fulfil::fulfil_payment_from(&state.pool, tenant, &provider, &v).await?;
        }
        Ok(_) => {}
        // Not paid yet, or the provider is busy: say "still waiting", not an error. The webhook will arrive too.
        Err(e) => tracing::debug!(provider = %provider, error = %e, "payment not confirmed yet"),
    }
    order_status(state, tenant_slug, reference).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phones_are_normalised() {
        assert_eq!(normalise_phone("0801 234 5678").as_deref(), Some("+2348012345678"));
        assert_eq!(normalise_phone("+234 801-234-5678").as_deref(), Some("+2348012345678"));
        assert_eq!(normalise_phone("2348012345678").as_deref(), Some("+2348012345678"));
        assert_eq!(normalise_phone("12345"), None);
        assert_eq!(normalise_phone("not a number"), None);
        assert_eq!(normalise_phone("+1 415 555 0100").as_deref(), Some("+14155550100"));
    }

    #[test]
    fn payer_email_uses_given_or_placeholder() {
        assert_eq!(payer_email(Some("a@b.com"), "+2348012345678", "wifi.example"), "a@b.com");
        assert_eq!(payer_email(Some("nope"), "+2348012345678", "wifi.example"), "2348012345678@wifi.example");
        assert_eq!(payer_email(None, "+2348012345678", "wifi.example"), "2348012345678@wifi.example");
    }
}
