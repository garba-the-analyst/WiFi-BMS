//! Talking to the central platform.

use std::time::Duration;

use async_trait::async_trait;

use crate::wire::{AccountingReply, AccountingReq, AuthorizeReply, AuthorizeReq};

#[derive(Debug, thiserror::Error)]
pub enum CentralError {
    /// Network down, timeout, TLS failure or a 5xx: worth retrying later.
    #[error("central platform unreachable: {0}")]
    Unreachable(String),
    /// The platform answered but refused the request (4xx): retrying will not help.
    #[error("central platform rejected the request ({0})")]
    Rejected(u16),
}

impl CentralError {
    /// Should the caller queue the request and try again later?
    pub fn is_retryable(&self) -> bool {
        matches!(self, CentralError::Unreachable(_))
    }
}

#[async_trait]
pub trait Central: Send + Sync {
    async fn authorize(&self, req: &AuthorizeReq) -> Result<AuthorizeReply, CentralError>;
    async fn accounting(&self, req: &AccountingReq) -> Result<AccountingReply, CentralError>;
    /// Health numbers for the admin Network screen. Best effort.
    async fn metrics(&self, metrics: &[(String, f64)]) -> Result<(), CentralError>;
    /// Problems seen at the site (router unreachable, disconnect failed ...), for the admin error log.
    /// Best effort; the default does nothing so simple test doubles need not care.
    async fn errors(&self, _events: &[crate::wire::ErrorEvent]) -> Result<(), CentralError> {
        Ok(())
    }
    /// A snapshot of the site's network hardware for the admin Devices page. Best effort: a snapshot is out of
    /// date within a minute, so it is never queued.
    async fn devices(&self, _devices: &[crate::devices::DeviceReport]) -> Result<(), CentralError> {
        Ok(())
    }
    /// Who talked to what since the last report, for the admin Traffic page. Best effort, never queued.
    async fn flows(&self, _flows: &[crate::flows::FlowReport]) -> Result<(), CentralError> {
        Ok(())
    }
    /// Live speed samples for the admin Live view. Perishable: never queued, never retried.
    async fn live(&self, _samples: &[crate::live::LiveSample]) -> Result<(), CentralError> {
        Ok(())
    }
    /// Absolute byte counters of the WAN port. Cumulative, so a failed send loses nothing: the next one carries it.
    async fn wan(&self, _iface: &str, _rx_bytes: u64, _tx_bytes: u64) -> Result<(), CentralError> {
        Ok(())
    }
}

pub struct HttpCentral {
    client: reqwest::Client,
    base: String,
    token: String,
}

impl HttpCentral {
    pub fn new(base: &str, token: &str) -> Self {
        let client = reqwest::Client::builder().timeout(Duration::from_secs(8)).connect_timeout(Duration::from_secs(4)).build().expect("HTTP client builds");
        HttpCentral { client, base: base.trim_end_matches('/').to_string(), token: token.to_string() }
    }

    async fn post<B: serde::Serialize, R: serde::de::DeserializeOwned>(&self, path: &str, body: &B) -> Result<R, CentralError> {
        let resp = self
            .client
            .post(format!("{}{}", self.base, path))
            .bearer_auth(&self.token)
            .json(body)
            .send()
            .await
            .map_err(|e| CentralError::Unreachable(e.to_string()))?;
        let status = resp.status();
        if status.is_server_error() {
            return Err(CentralError::Unreachable(format!("HTTP {status}")));
        }
        if !status.is_success() {
            return Err(CentralError::Rejected(status.as_u16()));
        }
        resp.json().await.map_err(|e| CentralError::Unreachable(format!("bad reply: {e}")))
    }
}

#[async_trait]
impl Central for HttpCentral {
    async fn authorize(&self, req: &AuthorizeReq) -> Result<AuthorizeReply, CentralError> {
        self.post("/v1/node/radius/authorize", req).await
    }

    async fn accounting(&self, req: &AccountingReq) -> Result<AccountingReply, CentralError> {
        self.post("/v1/node/radius/accounting", req).await
    }

    async fn metrics(&self, metrics: &[(String, f64)]) -> Result<(), CentralError> {
        let body = serde_json::json!({ "metrics": metrics.iter().map(|(m, v)| serde_json::json!({ "metric": m, "value": v })).collect::<Vec<_>>() });
        let _: serde_json::Value = self.post("/v1/node/metrics", &body).await?;
        Ok(())
    }

    async fn errors(&self, events: &[crate::wire::ErrorEvent]) -> Result<(), CentralError> {
        let _: serde_json::Value = self.post("/v1/node/errors", &serde_json::json!({ "events": events })).await?;
        Ok(())
    }

    async fn devices(&self, devices: &[crate::devices::DeviceReport]) -> Result<(), CentralError> {
        let _: serde_json::Value = self.post("/v1/node/devices", &serde_json::json!({ "devices": devices })).await?;
        Ok(())
    }

    async fn flows(&self, flows: &[crate::flows::FlowReport]) -> Result<(), CentralError> {
        let _: serde_json::Value = self.post("/v1/node/flows", &serde_json::json!({ "flows": flows })).await?;
        Ok(())
    }

    async fn live(&self, samples: &[crate::live::LiveSample]) -> Result<(), CentralError> {
        // A live reading is worthless a few seconds late, so a slow answer is abandoned rather than awaited.
        // Measured from this site, one push takes 0.8-1.4 s (TLS to the hosted portal included), so the old
        // 2 s limit dropped a batch most minutes. Four seconds still keeps "live" honest and rides out jitter.
        match tokio::time::timeout(Duration::from_secs(4), self.post::<_, serde_json::Value>("/v1/node/live", &serde_json::json!({ "samples": samples }))).await
        {
            Ok(r) => r.map(|_| ()),
            Err(_) => Err(CentralError::Unreachable("live push timed out".into())),
        }
    }

    async fn wan(&self, iface: &str, rx_bytes: u64, tx_bytes: u64) -> Result<(), CentralError> {
        let clamp = |v: u64| v.min(i64::MAX as u64) as i64;
        let _: serde_json::Value =
            self.post("/v1/node/wan", &serde_json::json!({ "iface": iface, "rx_bytes": clamp(rx_bytes), "tx_bytes": clamp(tx_bytes) })).await?;
        Ok(())
    }
}
