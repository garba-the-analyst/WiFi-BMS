-- "Pay and get it": a wallet top-up can be made for one specific plan. When the money arrives, the wallet is
-- credited and the plan is bought straight away, so the member gets the voucher without a second step.
ALTER TABLE orders ADD COLUMN auto_plan_id uuid REFERENCES plans(id);
ALTER TABLE orders ADD CONSTRAINT order_auto_plan_only_topup CHECK (auto_plan_id IS NULL OR purpose = 'topup');
