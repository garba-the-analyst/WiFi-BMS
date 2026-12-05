-- 0009: several payment gateways per establishment, tried in priority order.
--
-- * tenant_gateways   one row per (establishment, provider). Credentials are encrypted by the
--                     application (api/src/secrets.rs) exactly like the Paystack key; the database
--                     never sees them in the clear. `priority` 1 is tried first; if a provider is
--                     down or refuses to open a payment, the next enabled one is tried.
--                     Paystack's key stays in tenant_secrets (unchanged). A paystack row here is
--                     optional and only carries its priority / enabled flag (creds_enc = '').
-- * orders.gateway    which provider opened the payment for this order. A payment confirmation that
--                     arrives from any OTHER provider is refused (the customer was never sent there).
-- * orders.gateway_ref the provider's own id for the checkout (Bachs checkout_id, Monnify
--                     transactionReference). Used to verify the payment with the provider.
-- * orders.paid_with  may now name any provider.

CREATE TABLE tenant_gateways (
    tenant_id   uuid        NOT NULL REFERENCES tenants(id),
    provider    text        NOT NULL CHECK (provider IN ('paystack', 'bachs', 'flutterwave', 'monnify')),
    enabled     boolean     NOT NULL DEFAULT true,
    priority    integer     NOT NULL DEFAULT 10 CHECK (priority BETWEEN 1 AND 99),
    creds_enc   text        NOT NULL DEFAULT '',   -- base64(nonce || AES-256-GCM(JSON credentials)); '' for paystack
    updated_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, provider)
);

ALTER TABLE tenant_gateways ENABLE ROW LEVEL SECURITY;
ALTER TABLE tenant_gateways FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON tenant_gateways
    USING (tenant_id = current_tenant()) WITH CHECK (tenant_id = current_tenant());

ALTER TABLE orders ADD COLUMN gateway     text;   -- NULL on orders created before this migration (treated as paystack)
ALTER TABLE orders ADD COLUMN gateway_ref text;
CREATE INDEX orders_gateway_ref_idx ON orders (tenant_id, gateway_ref) WHERE gateway_ref IS NOT NULL;

ALTER TABLE orders DROP CONSTRAINT orders_paid_with_check;
ALTER TABLE orders ADD CONSTRAINT orders_paid_with_check
    CHECK (paid_with IN ('paystack', 'bachs', 'flutterwave', 'monnify', 'wallet', 'voucher', 'cash'));

-- Routing mode per establishment and a rolling record of how each provider behaves.
--   smart    (default) providers that keep failing are moved to the back automatically, and come back by themselves
--   priority strictly the admin's order every time (a failed provider is still skipped for that one payment)
CREATE TABLE tenant_gateway_settings (
    tenant_id uuid PRIMARY KEY REFERENCES tenants(id),
    routing   text NOT NULL DEFAULT 'smart' CHECK (routing IN ('smart', 'priority')),
    updated_at timestamptz NOT NULL DEFAULT now()
);
ALTER TABLE tenant_gateway_settings ENABLE ROW LEVEL SECURITY;
ALTER TABLE tenant_gateway_settings FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON tenant_gateway_settings USING (tenant_id = current_tenant()) WITH CHECK (tenant_id = current_tenant());

CREATE TABLE gateway_events (
    id        bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    tenant_id uuid        NOT NULL REFERENCES tenants(id),
    provider  text        NOT NULL,
    ok        boolean     NOT NULL,        -- did the provider open (or, for checks, answer) successfully
    kind      text        NOT NULL DEFAULT 'open' CHECK (kind IN ('open', 'check')),
    detail    text,
    at        timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX gateway_events_idx ON gateway_events (tenant_id, provider, at DESC);
ALTER TABLE gateway_events ENABLE ROW LEVEL SECURITY;
ALTER TABLE gateway_events FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON gateway_events USING (tenant_id = current_tenant()) WITH CHECK (tenant_id = current_tenant());
GRANT SELECT, INSERT, UPDATE, DELETE ON tenant_gateway_settings, gateway_events TO platform_app;

-- Audit lines written on behalf of a provider name that provider as the actor.
ALTER TABLE audit_log DROP CONSTRAINT audit_log_actor_kind_check;
ALTER TABLE audit_log ADD CONSTRAINT audit_log_actor_kind_check
    CHECK (actor_kind IN ('admin', 'account', 'guest', 'system', 'node', 'paystack', 'bachs', 'flutterwave', 'monnify'));

-- A refund records which provider returned the money.
ALTER TABLE refunds DROP CONSTRAINT refunds_method_check;
ALTER TABLE refunds ADD CONSTRAINT refunds_method_check
    CHECK (method IN ('paystack', 'bachs', 'flutterwave', 'monnify', 'wallet'));

GRANT SELECT, INSERT, UPDATE, DELETE ON tenant_gateways TO platform_app;
