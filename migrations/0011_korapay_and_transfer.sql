-- Korapay as a fourth hosted provider, and transfer-on-our-page bookkeeping.
-- Additive and safe to run on a database that already has 0009 applied.

ALTER TABLE tenant_gateways DROP CONSTRAINT IF EXISTS tenant_gateways_provider_check;
ALTER TABLE tenant_gateways ADD CONSTRAINT tenant_gateways_provider_check
    CHECK (provider IN ('paystack', 'bachs', 'flutterwave', 'monnify', 'korapay'));

ALTER TABLE orders DROP CONSTRAINT IF EXISTS orders_paid_with_check;
ALTER TABLE orders ADD CONSTRAINT orders_paid_with_check
    CHECK (paid_with IN ('paystack', 'bachs', 'flutterwave', 'monnify', 'korapay', 'wallet', 'voucher', 'cash'));

ALTER TABLE audit_log DROP CONSTRAINT IF EXISTS audit_log_actor_kind_check;
ALTER TABLE audit_log ADD CONSTRAINT audit_log_actor_kind_check
    CHECK (actor_kind IN ('admin', 'account', 'guest', 'system', 'node', 'paystack', 'bachs', 'flutterwave', 'monnify', 'korapay'));

ALTER TABLE refunds DROP CONSTRAINT IF EXISTS refunds_method_check;
ALTER TABLE refunds ADD CONSTRAINT refunds_method_check
    CHECK (method IN ('paystack', 'bachs', 'flutterwave', 'monnify', 'korapay', 'wallet'));

-- How the customer chose to pay (what they saw), for the admin's own analytics. Not used for trust decisions.
ALTER TABLE orders ADD COLUMN IF NOT EXISTS pay_method text CHECK (pay_method IN ('transfer', 'card'));
