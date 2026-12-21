//! Starts the site agent. Settings come from environment variables; see
//! `deploy/site-agent.env.example` and `docs/site-setup.md`.

use std::sync::Arc;
use std::time::Duration;

use site_agent::central::HttpCentral;
use site_agent::config::Config;
use site_agent::control::{DeviceHints, NoHints, RadClient, RouterOsHints};
use site_agent::server::{router, AppState};
use site_agent::service::Agent;
use site_agent::spool::Spool;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::from_default_env()).init();

    let cfg = match Config::from_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("site-agent cannot start: {e}");
            std::process::exit(2);
        }
    };

    let hints: Arc<dyn DeviceHints> = match (&cfg.router_rest_url, &cfg.router_user, &cfg.router_pass) {
        (Some(u), Some(user), Some(pass)) => Arc::new(RouterOsHints::new(u, user, pass)),
        _ => Arc::new(NoHints),
    };
    let spool = Spool::open(&cfg.spool_path, 50_000).expect("open the offline queue");
    tracing::info!(queued = spool.len(), "offline queue loaded");

    let agent = Arc::new(Agent::new(
        Arc::new(HttpCentral::new(&cfg.central_url, &cfg.node_token)),
        Arc::new(RadClient { bin: cfg.radclient_bin.clone(), addr: cfg.coa_addr.clone(), secret: cfg.coa_secret.clone() }),
        hints,
        spool,
    ));

    // Background: retry the queue and send health numbers every 30 seconds.
    let bg = agent.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(30));
        loop {
            tick.tick().await;
            bg.replay().await;
            bg.send_metrics(&[]).await;
            bg.flush_problems().await;
        }
    });

    // Optional: watch the site's radios, access points and router for the admin Devices page.
    let spool_path_for_discovery = cfg.spool_path.clone();
    if let Some(path) = cfg.devices_file.clone() {
        let dev = match site_agent::devices::DevicesConfig::load(&path) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("site-agent cannot start: {e}");
                std::process::exit(2);
            }
        };
        if let (Some(ros), false) = (dev.routeros.clone(), dev.routeros.as_ref().map(|r| r.no_live).unwrap_or(true)) {
            // Live speed for the admin Live view (read-only, own task, cannot affect logins).
            let central: Arc<dyn site_agent::central::Central> = Arc::new(HttpCentral::new(&cfg.central_url, &cfg.node_token));
            tokio::spawn(site_agent::live::run(central, ros));
        }
        if let (Some(ros), false) = (dev.routeros.clone(), dev.no_flows) {
            tracing::info!("traffic logging on (who talked to what, bytes only)");
            let a = agent.clone();
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(Duration::from_secs(30));
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let mut tracker = site_agent::flows::FlowTracker::default();
                let mut first = true;
                loop {
                    tick.tick().await;
                    match site_agent::flows::read_connections(&ros).await {
                        Ok(conns) => {
                            let flows = tracker.delta(&conns, first);
                            first = false;
                            a.send_flows(&flows).await;
                        }
                        Err(e) => tracing::debug!(error = %e, "connection list not read"),
                    }
                }
            });
        }
        if !dev.is_empty() {
            tracing::info!(every_s = dev.interval_s, "device monitoring on");
            let a = agent.clone();
            let found_file = site_agent::discover::registry_path(&spool_path_for_discovery);
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(Duration::from_secs(dev.interval_s));
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let listed_ips: std::collections::HashSet<String> =
                    dev.ping.iter().map(|p| p.ip.clone()).chain(dev.snmp.iter().map(|s| s.ip.clone())).collect();
                loop {
                    tick.tick().await;
                    let (mut reports, problems) = site_agent::devices::collect_all(&dev).await;
                    if let (Some(ros), false) = (dev.routeros.as_ref(), dev.no_discover) {
                        match site_agent::discover::run_round(ros, &found_file, &listed_ips).await {
                            Ok(found) => {
                                let found = site_agent::discover::drop_listed(found, &reports, &listed_ips);
                                reports.extend(found);
                            }
                            Err(e) => {
                                tracing::debug!(error = %e, "device discovery skipped this round");
                                // Without this round's access-point reports the router's clients cannot
                                // be attributed; send no client list rather than dumping every customer
                                // back on the router for one round.
                                for r in reports.iter_mut() {
                                    if r.kind == "router" {
                                        r.clients = None;
                                    }
                                }
                            }
                        }
                    }
                    site_agent::devices::attribute_clients(&mut reports);
                    a.send_devices(&reports, problems).await;
                }
            });
        }
    }

    let app = router(AppState { agent, local_key: Arc::new(cfg.local_key.clone()) });
    let listener = tokio::net::TcpListener::bind(&cfg.listen).await.expect("bind the listen address");
    tracing::info!(listen = %cfg.listen, "site agent ready");
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .expect("server runs");
}
