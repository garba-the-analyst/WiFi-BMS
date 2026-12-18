//! Sites: each place the business runs Wi-Fi (the neighbourhood, the workspace, ...) has its own identity,
//! its own plans and prices, and its own labelled hardware. Staff manage all of it remotely from the admin.
//!
//! How a site is recognised at run time: the MikroTik hotspot sends customers to the portal with
//! `?site=<slug>`, and the site agent authenticates with a token that belongs to one site. The slug is
//! therefore fixed once created (changing it would break every router's login page); everything else can
//! be edited at any time.

use axum::http::HeaderMap;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::HashMap;
use uuid::Uuid;

use crate::admin::{authenticate, Perm};
use crate::db::{audit, tenant_id_by_slug, tenant_tx};
use crate::error::{AppError, Result};
use crate::gateways::{label, supports_transfer, PROVIDERS};
use crate::AppState;

const STATUSES: &[&str] = &["planned", "active", "maintenance", "retired"];

fn clean(v: &Option<String>, max: usize) -> Option<String> {
    v.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(|s| s.chars().take(max).collect())
}

/// What a customer's portal shows about the site they are standing in. Public.
pub async fn public_info(st: &AppState, tenant_slug: &str, site: &str) -> Result<Value> {
    let tenant = tenant_id_by_slug(&st.pool, tenant_slug).await?;
    let mut tx = tenant_tx(&st.pool, tenant).await?;
    let v: Option<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('slug', slug, 'name', name, 'description', description, 'address', address,
                                   'support_phone', support_phone, 'welcome_message', welcome_message, 'timezone', timezone)
           FROM sites WHERE slug = $1 AND status = 'active'",
    )
    .bind(site)
    .fetch_optional(&mut *tx)
    .await?;
    // Which payment methods this site can actually offer right now. The portal uses this to show
    // only the buttons that will work; a provider with no key is never offered, whatever its switch says.
    let rows = sqlx::query("SELECT provider, enabled, priority, (creds_enc <> '') AS has_creds FROM tenant_gateways WHERE tenant_id = $1")
        .bind(tenant)
        .fetch_all(&mut *tx)
        .await?;
    let paystack_set: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM tenant_secrets WHERE tenant_id = $1)").bind(tenant).fetch_one(&mut *tx).await?;
    tx.commit().await?;

    let mut by_provider: HashMap<String, (bool, bool, i32)> = HashMap::new();
    for r in &rows {
        let provider: String = r.try_get("provider")?;
        by_provider.insert(provider, (r.try_get("has_creds")?, r.try_get("enabled")?, r.try_get("priority")?));
    }
    let mut active: Vec<(&str, i32)> = Vec::new();
    for p in PROVIDERS {
        let (configured, enabled, priority) = match by_provider.get(p) {
            Some((has_creds, enabled, priority)) => (*has_creds, *enabled, *priority),
            None if p == "paystack" => (paystack_set, true, 1),
            None => (false, true, 10),
        };
        if configured && enabled {
            active.push((p, priority));
        }
    }
    active.sort_by_key(|(_, priority)| *priority);
    let card_provider = active.first().map(|(p, _)| label(p));
    let transfer_provider = active.iter().find(|(p, _)| supports_transfer(p)).map(|(p, _)| label(p));

    let Some(mut v) = v else { return Err(AppError::NotFound) };
    if let Some(obj) = v.as_object_mut() {
        obj.insert(
            "payments".into(),
            json!({
                "card": card_provider.is_some(),
                "transfer": transfer_provider.is_some(),
                "card_provider": card_provider,
                "transfer_provider": transfer_provider,
            }),
        );
    }
    Ok(v)
}

/// Every site with its details and how it is doing. Every staff role may look (it feeds the site switcher).
pub async fn list(st: &AppState, tenant: &str, h: &HeaderMap) -> Result<Value> {
    let a = authenticate(st, tenant, h, Perm::Devices).await?;
    let mut tx = tenant_tx(&st.pool, a.tenant).await?;
    let v: Value = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_agg(to_jsonb(t) ORDER BY t.name), '[]'::jsonb) FROM (
           SELECT s.id, s.slug, s.name, s.status, s.timezone, s.description, s.address, s.support_phone, s.welcome_message,
                  s.latitude, s.longitude, s.created_at, s.updated_at,
                  (SELECT count(*) FROM plans p WHERE p.is_active AND NOT p.is_special
                      AND (NOT EXISTS (SELECT 1 FROM plan_sites x WHERE x.plan_id = p.id)
                           OR EXISTS (SELECT 1 FROM plan_sites x WHERE x.plan_id = p.id AND x.site_id = s.id))) AS plans_on_sale,
                  (SELECT count(*) FROM net_devices d WHERE d.site_id = s.id) AS devices,
                  (SELECT count(*) FROM sessions x WHERE x.site_id = s.id AND x.ended_at IS NULL AND x.last_update_at > now() - interval '5 minutes') AS online_now,
                  (SELECT max(m.ts) FROM metrics m WHERE m.site_id = s.id AND m.metric = 'agent_up') AS agent_last_seen
             FROM sites s) t",
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(v)
}

#[derive(Debug, Deserialize)]
pub struct SiteIn {
    /// Only used when creating: lowercase letters, digits and dashes. Cannot be changed afterwards.
    #[serde(default)]
    pub slug: Option<String>,
    pub name: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub timezone: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub address: Option<String>,
    #[serde(default)]
    pub support_phone: Option<String>,
    #[serde(default)]
    pub welcome_message: Option<String>,
    #[serde(default)]
    pub latitude: Option<f64>,
    #[serde(default)]
    pub longitude: Option<f64>,
}

fn validate(s: &SiteIn) -> Result<(String, String, String)> {
    let name = s.name.trim().to_string();
    if name.is_empty() || name.chars().count() > 80 {
        return Err(AppError::BadRequest("give the site a name (up to 80 characters)".into()));
    }
    let status = s.status.clone().unwrap_or_else(|| "active".into());
    if !STATUSES.contains(&status.as_str()) {
        return Err(AppError::BadRequest("status must be planned, active, maintenance or retired".into()));
    }
    let tz = s.timezone.as_deref().map(str::trim).filter(|t| !t.is_empty()).unwrap_or("Africa/Lagos").to_string();
    if tz.len() > 64 || !tz.chars().all(|c| c.is_ascii_alphanumeric() || "/_+-".contains(c)) {
        return Err(AppError::BadRequest("that time zone name is not valid (for example Africa/Lagos)".into()));
    }
    if s.latitude.is_some_and(|v| !(-90.0..=90.0).contains(&v)) || s.longitude.is_some_and(|v| !(-180.0..=180.0).contains(&v)) {
        return Err(AppError::BadRequest("latitude must be -90 to 90 and longitude -180 to 180".into()));
    }
    Ok((name, status, tz))
}

fn site_db_err(e: sqlx::Error) -> AppError {
    match &e {
        sqlx::Error::Database(d) if d.is_unique_violation() => AppError::BadRequest("a site with that short name already exists".into()),
        sqlx::Error::Database(d) if d.is_check_violation() => AppError::BadRequest("those site details are not valid".into()),
        _ => e.into(),
    }
}

pub async fn create(st: &AppState, tenant: &str, h: &HeaderMap, s: SiteIn) -> Result<Value> {
    let a = authenticate(st, tenant, h, Perm::SitesWrite).await?;
    let (name, status, tz) = validate(&s)?;
    let slug = s.slug.as_deref().map(str::trim).unwrap_or("").to_string();
    if slug.len() < 2 || slug.len() > 40 || !slug.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') {
        return Err(AppError::BadRequest("the short name must be 2 to 40 characters: lowercase letters, digits and dashes".into()));
    }
    let mut tx = tenant_tx(&st.pool, a.tenant).await?;
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO sites (tenant_id, slug, name, status, timezone, description, address, support_phone, welcome_message, latitude, longitude)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11) RETURNING id",
    )
    .bind(a.tenant)
    .bind(&slug)
    .bind(&name)
    .bind(&status)
    .bind(&tz)
    .bind(clean(&s.description, 200))
    .bind(clean(&s.address, 200))
    .bind(clean(&s.support_phone, 30))
    .bind(clean(&s.welcome_message, 400))
    .bind(s.latitude)
    .bind(s.longitude)
    .fetch_one(&mut *tx)
    .await
    .map_err(site_db_err)?;
    audit(&mut tx, a.tenant, "admin", Some(&a.actor()), "site.created", Some(("site", &id.to_string())), json!({ "slug": slug, "name": name })).await?;
    tx.commit().await?;
    Ok(json!({ "id": id, "slug": slug }))
}

pub async fn update(st: &AppState, tenant: &str, h: &HeaderMap, id: Uuid, s: SiteIn) -> Result<Value> {
    let a = authenticate(st, tenant, h, Perm::SitesWrite).await?;
    let (name, status, tz) = validate(&s)?;
    let mut tx = tenant_tx(&st.pool, a.tenant).await?;
    let n = sqlx::query(
        "UPDATE sites SET name=$2, status=$3, timezone=$4, description=$5, address=$6, support_phone=$7, welcome_message=$8,
                latitude=$9, longitude=$10, updated_at=now() WHERE id = $1",
    )
    .bind(id)
    .bind(&name)
    .bind(&status)
    .bind(&tz)
    .bind(clean(&s.description, 200))
    .bind(clean(&s.address, 200))
    .bind(clean(&s.support_phone, 30))
    .bind(clean(&s.welcome_message, 400))
    .bind(s.latitude)
    .bind(s.longitude)
    .execute(&mut *tx)
    .await
    .map_err(site_db_err)?
    .rows_affected();
    if n == 0 {
        return Err(AppError::NotFound);
    }
    audit(&mut tx, a.tenant, "admin", Some(&a.actor()), "site.updated", Some(("site", &id.to_string())), json!({ "name": name, "status": status })).await?;
    tx.commit().await?;
    Ok(json!({ "ok": true }))
}

#[derive(Debug, Deserialize)]
pub struct PlanSiteIn {
    pub site_id: Uuid,
    /// This site's own price in kobo; leave out to use the plan's base price.
    #[serde(default)]
    pub price_kobo: Option<i64>,
}
#[derive(Debug, Deserialize)]
pub struct PlanSitesIn {
    /// The sites that sell this plan. Empty means every site.
    pub sites: Vec<PlanSiteIn>,
}

/// Choose where a plan is sold and at what price per site. Replaces the previous choice.
pub async fn set_plan_sites(st: &AppState, tenant: &str, h: &HeaderMap, plan_id: Uuid, req: PlanSitesIn) -> Result<Value> {
    let a = authenticate(st, tenant, h, Perm::PlansWrite).await?;
    if req.sites.iter().any(|s| s.price_kobo.is_some_and(|p| p < 0)) {
        return Err(AppError::BadRequest("a site price cannot be negative".into()));
    }
    let mut seen = std::collections::HashSet::new();
    if !req.sites.iter().all(|s| seen.insert(s.site_id)) {
        return Err(AppError::BadRequest("a site is listed twice".into()));
    }
    let mut tx = tenant_tx(&st.pool, a.tenant).await?;
    sqlx::query_scalar::<_, Uuid>("SELECT id FROM plans WHERE id = $1 AND NOT is_special")
        .bind(plan_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::NotFound)?;
    sqlx::query("DELETE FROM plan_sites WHERE plan_id = $1").bind(plan_id).execute(&mut *tx).await?;
    for s in &req.sites {
        // The site must be this tenant's (row security hides other tenants' sites, so a stranger's id finds nothing).
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM sites WHERE id = $1")
            .bind(s.site_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| AppError::BadRequest("unknown site".into()))?;
        sqlx::query("INSERT INTO plan_sites (tenant_id, plan_id, site_id, price_kobo) VALUES ($1,$2,$3,$4)")
            .bind(a.tenant)
            .bind(plan_id)
            .bind(s.site_id)
            .bind(s.price_kobo)
            .execute(&mut *tx)
            .await?;
    }
    audit(
        &mut tx,
        a.tenant,
        "admin",
        Some(&a.actor()),
        "plan.sites_set",
        Some(("plan", &plan_id.to_string())),
        json!({ "sites": req.sites.iter().map(|s| json!({ "site_id": s.site_id, "price_kobo": s.price_kobo })).collect::<Vec<_>>() }),
    )
    .await?;
    tx.commit().await?;
    Ok(json!({ "ok": true, "everywhere": req.sites.is_empty() }))
}

#[derive(Debug, Deserialize)]
pub struct DeviceIdentityIn {
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub location: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

/// Staff's own name, location and notes for a piece of hardware. The site agent never touches these.
pub async fn set_device_identity(st: &AppState, tenant: &str, h: &HeaderMap, id: Uuid, req: DeviceIdentityIn) -> Result<Value> {
    let a = authenticate(st, tenant, h, Perm::SitesWrite).await?;
    let mut tx = tenant_tx(&st.pool, a.tenant).await?;
    let n = sqlx::query("UPDATE net_devices SET label = $2, location = $3, notes = $4 WHERE id = $1")
        .bind(id)
        .bind(clean(&req.label, 80))
        .bind(clean(&req.location, 120))
        .bind(clean(&req.notes, 400))
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(AppError::NotFound);
    }
    audit(
        &mut tx,
        a.tenant,
        "admin",
        Some(&a.actor()),
        "device.identity_set",
        Some(("net_device", &id.to_string())),
        json!({ "label": clean(&req.label, 80) }),
    )
    .await?;
    tx.commit().await?;
    Ok(json!({ "ok": true }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(name: &str) -> SiteIn {
        SiteIn {
            slug: None,
            name: name.into(),
            status: None,
            timezone: None,
            description: None,
            address: None,
            support_phone: None,
            welcome_message: None,
            latitude: None,
            longitude: None,
        }
    }

    #[test]
    fn site_details_are_checked() {
        assert!(validate(&site("Neighbourhood")).is_ok());
        assert!(validate(&site("  ")).is_err());
        let mut s = site("X");
        s.status = Some("closed".into());
        assert!(validate(&s).is_err());
        let mut s = site("X");
        s.latitude = Some(120.0);
        assert!(validate(&s).is_err());
        let mut s = site("X");
        s.timezone = Some("Africa/Lagos; DROP".into());
        assert!(validate(&s).is_err());
    }

    #[test]
    fn blank_text_becomes_nothing() {
        assert_eq!(clean(&Some("  ".into()), 10), None);
        assert_eq!(clean(&Some(" hello world ".into()), 5).as_deref(), Some("hello"));
    }
}
