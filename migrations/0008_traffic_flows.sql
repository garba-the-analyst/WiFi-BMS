-- 0008: who talked to what, when, how many bytes - per site. Filled by the site agent from the router's
-- Traffic Flow export. Only the connection summary is kept (never page contents), and old rows are deleted
-- after 14 days. Run after 0007, as the database owner (deploy/migrate.sh does this).

CREATE TABLE net_flows (
    id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    ts          timestamptz NOT NULL DEFAULT now(),       -- when the conversation was seen
    tenant_id   uuid        NOT NULL REFERENCES tenants(id),
    site_id     uuid        NOT NULL REFERENCES sites(id),
    src_ip      text        NOT NULL,
    src_mac     text,
    dst_ip      text        NOT NULL,
    dst_port    integer,
    proto       text        NOT NULL DEFAULT 'other',     -- tcp, udp, icmp, other
    bytes       bigint      NOT NULL DEFAULT 0 CHECK (bytes >= 0),
    packets     bigint      NOT NULL DEFAULT 0 CHECK (packets >= 0)
);
CREATE INDEX net_flows_site_ts_idx ON net_flows (tenant_id, site_id, ts DESC);

ALTER TABLE net_flows ENABLE ROW LEVEL SECURITY;
ALTER TABLE net_flows FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON net_flows USING (tenant_id = current_tenant()) WITH CHECK (tenant_id = current_tenant());
GRANT SELECT, INSERT, UPDATE, DELETE ON net_flows TO platform_app;
GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO platform_app;
