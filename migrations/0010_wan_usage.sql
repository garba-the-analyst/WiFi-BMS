-- 0010: exact link usage, measured at the router's internet port.
--
-- Why: per-customer byte counts (RADIUS accounting) and the connection table both depend on the router
-- actually counting every packet. A MikroTik with FastTrack on skips both, so they can report a few percent
-- of what really crossed the link. An interface's own byte counters cannot be bypassed, so the agent sends
-- them as absolute CHECKPOINTS and the platform stores the difference between consecutive checkpoints.
-- Because the counters are cumulative, an outage loses nothing: the next checkpoint carries everything that
-- passed meanwhile.
--
--   wan_counters   the last checkpoint per site and port (so a difference can be computed)
--   wan_usage      bytes per 5-minute bucket, the source of the "measured at the router" totals

CREATE TABLE wan_counters (
    tenant_id uuid        NOT NULL REFERENCES tenants(id),
    site_id   uuid        NOT NULL REFERENCES sites(id),
    iface     text        NOT NULL,
    rx_bytes  bigint      NOT NULL CHECK (rx_bytes >= 0),
    tx_bytes  bigint      NOT NULL CHECK (tx_bytes >= 0),
    at        timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (site_id, iface)
);

CREATE TABLE wan_usage (
    tenant_id uuid        NOT NULL REFERENCES tenants(id),
    site_id   uuid        NOT NULL REFERENCES sites(id),
    bucket    timestamptz NOT NULL,          -- start of the 5-minute bucket
    rx_bytes  bigint      NOT NULL DEFAULT 0 CHECK (rx_bytes >= 0),   -- from the internet: customers' downloads
    tx_bytes  bigint      NOT NULL DEFAULT 0 CHECK (tx_bytes >= 0),   -- to the internet: customers' uploads
    PRIMARY KEY (site_id, bucket)
);
CREATE INDEX wan_usage_tenant_idx ON wan_usage (tenant_id, bucket DESC);

ALTER TABLE wan_counters ENABLE ROW LEVEL SECURITY;
ALTER TABLE wan_counters FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON wan_counters USING (tenant_id = current_tenant()) WITH CHECK (tenant_id = current_tenant());
ALTER TABLE wan_usage ENABLE ROW LEVEL SECURITY;
ALTER TABLE wan_usage FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON wan_usage USING (tenant_id = current_tenant()) WITH CHECK (tenant_id = current_tenant());

GRANT SELECT, INSERT, UPDATE, DELETE ON wan_counters, wan_usage TO platform_app;
