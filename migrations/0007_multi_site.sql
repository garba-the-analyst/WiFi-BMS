-- 0007: every site is its own place: own name and details, own plans (and prices), own device labels.
-- Run after 0006, as the database owner (deploy/migrate.sh does this).

-- What the customer and the staff see for a site.
ALTER TABLE sites
    ADD COLUMN description      text,                      -- e.g. "Neighbourhood Wi-Fi, Gidan Kwano"
    ADD COLUMN address          text,
    ADD COLUMN support_phone    text,                      -- overrides the business-wide number on this site's portal
    ADD COLUMN welcome_message  text,                      -- shown at the top of this site's portal
    ADD COLUMN updated_at       timestamptz NOT NULL DEFAULT now();

-- Which plans a site sells. A plan with NO rows here is sold at every site (the old behaviour, so nothing
-- changes until staff choose otherwise). A plan with rows is sold ONLY at those sites, optionally at a
-- different price from the plan's base price.
CREATE TABLE plan_sites (
    tenant_id   uuid   NOT NULL REFERENCES tenants(id),
    plan_id     uuid   NOT NULL REFERENCES plans(id) ON DELETE CASCADE,
    site_id     uuid   NOT NULL REFERENCES sites(id) ON DELETE CASCADE,
    price_kobo  bigint CHECK (price_kobo IS NULL OR price_kobo >= 0),   -- NULL = the plan's base price
    PRIMARY KEY (plan_id, site_id)
);
CREATE INDEX plan_sites_site_idx ON plan_sites (tenant_id, site_id);

-- Staff-chosen identity for each piece of hardware, kept apart from what the agent reports so a refresh
-- never overwrites it.
ALTER TABLE net_devices
    ADD COLUMN label     text,        -- e.g. "Mosque-side CPE"
    ADD COLUMN location  text,        -- where it is mounted
    ADD COLUMN notes     text;

ALTER TABLE plan_sites ENABLE ROW LEVEL SECURITY;
ALTER TABLE plan_sites FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON plan_sites USING (tenant_id = current_tenant()) WITH CHECK (tenant_id = current_tenant());
GRANT SELECT, INSERT, UPDATE, DELETE ON plan_sites TO platform_app;
