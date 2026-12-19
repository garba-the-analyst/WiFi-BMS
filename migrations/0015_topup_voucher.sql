-- "Pay and get it" now issues a voucher: a top-up made for a plan buys the plan as a voucher code
-- (entitlement attached to the access code) instead of provisioning the member's account directly.
-- The top-up order therefore carries both the account (who paid) and the voucher code (what was bought),
-- while plan orders keep the exactly-one-subject rule.
ALTER TABLE orders DROP CONSTRAINT order_has_one_subject;
ALTER TABLE orders ADD CONSTRAINT order_has_one_subject CHECK (
    (purpose = 'topup' AND account_id IS NOT NULL) OR
    (account_id IS NOT NULL AND access_code_id IS NULL) OR
    (account_id IS NULL AND access_code_id IS NOT NULL) OR
    (account_id IS NULL AND access_code_id IS NULL
        AND status IN ('created', 'pending', 'failed', 'expired', 'refund_flagged', 'refunded')
        AND phone IS NOT NULL)
);
