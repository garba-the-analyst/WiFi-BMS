//! Central API for the Starlink Wi-Fi platform.
//!
//! This crate is the money path: a customer picks a plan, pays on Paystack,
//! and a verified payment becomes an entitlement the network can enforce.
//!
//! ```text
//! portal ──POST /orders──▶ create order ──▶ Paystack initialise ──▶ customer pays
//!                                                                        │
//! Paystack ──POST /webhooks/paystack──▶ check signature ──▶ Verify Transaction
//!                                            │
//!                                            ▼
//!                       lock order ─▶ compare amount ─▶ record payment
//!                                  ─▶ grant entitlement ─▶ audit entry
//! ```
//!
//! Every request runs inside a tenant-scoped transaction, so the database's
//! row-level security keeps one operator's customers invisible to another.

pub mod admin;
pub mod auth;
pub mod codes;
pub mod complaints;
pub mod db;
pub mod entitlements_db;
pub mod errapi;
pub mod errlog;
pub mod error;
pub mod fingerprint;
pub mod fulfil;
pub mod gateways;
pub mod harden;
pub mod http;
pub mod live;
pub mod mail;
pub mod member;
pub mod netmon;
pub mod orders;
pub mod paystack;
pub mod radius;
pub mod refunds;
pub mod secrets;
pub mod sites;
pub mod sms;
pub mod staff;
pub mod tenants;
pub mod tether;
pub mod totp;
pub mod traffic;
pub mod usage;
pub mod vouchers;

use std::sync::Arc;

use sqlx::{PgConnection, PgPool, Row};
use uuid::Uuid;

use error::{AppError, Result};
use paystack::Gateway;
use secrets::MasterKey;

/// Settings that come from the environment.
#[derive(Debug, Clone)]
pub struct Config {
    /// Where customers return after paying, e.g. `https://wifi.example.com`.
    pub public_base_url: String,
    /// The hotspot login page on each site's router. DHCP option 114 points
    /// phones here so the router can add the MAC and login link to the URL.
    /// Every site in this platform uses the same hotspot gateway by default.
    pub hotspot_login_url: String,
    /// Domain for placeholder payer emails when a customer gives none.
    pub fallback_email_domain: String,
    /// Believe `X-Forwarded-For`. Turn on ONLY when the API sits behind your own reverse proxy.
    pub trust_proxy: bool,
    /// Staff must set up 2-step verification before they can use the back office. Leave on in production.
    pub require_2fa: bool,
}

/// Shared by every request handler.
#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub gateway: Arc<dyn Gateway>,
    pub master_key: MasterKey,
    pub config: Config,
    pub limiter: Arc<auth::RateLimiter>,
    pub sms: Arc<dyn sms::SmsSender>,
    pub mailer: Arc<dyn mail::Mailer>,
}

impl AppState {
    /// Read and decrypt a tenant's Paystack secret key. Must run inside that
    /// tenant's transaction (row-level security hides everyone else's).
    pub async fn load_paystack_secret(&self, conn: &mut PgConnection, tenant: Uuid) -> Result<String> {
        let row = sqlx::query("SELECT paystack_secret_enc FROM tenant_secrets WHERE tenant_id = $1")
            .bind(tenant)
            .fetch_optional(conn)
            .await?
            .ok_or_else(|| AppError::Internal("tenant has no Paystack key configured".into()))?;
        let enc: String = row.try_get("paystack_secret_enc")?;
        self.master_key.decrypt(&enc)
    }
}
