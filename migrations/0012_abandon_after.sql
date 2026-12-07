-- Short passes end for good when the device has been gone too long; long passes just run out.
--
-- plans.abandon_after_s     : seconds with no active minute (after the pass has started) that end it.
--                             NULL = never (day, week and month passes).
-- entitlements.last_active_at: the last active minute, set by the accounting meter.
ALTER TABLE plans        ADD COLUMN abandon_after_s integer CHECK (abandon_after_s IS NULL OR abandon_after_s >= 60);
ALTER TABLE entitlements ADD COLUMN last_active_at  timestamptz;

-- Existing hourly time passes (under a day of connected time) get the one-hour rule.
UPDATE plans SET abandon_after_s = 3600
 WHERE kind = 'time' AND active_seconds < 86400 AND NOT is_special;

-- Passes already sold and not yet finished take the same rule, so the change is not only for new sales.
-- Time already away is counted from the last known activity (or first connection), so a pass abandoned
-- before this upgrade is ended by the next sweep.
UPDATE entitlements e
   SET plan_snapshot = e.plan_snapshot || jsonb_build_object('abandon_after_secs', 3600),
       last_active_at = COALESCE(e.last_active_at,
                                 (SELECT max(s.last_update_at) FROM sessions s WHERE s.entitlement_id = e.id))
 FROM plans p
 WHERE p.id = e.plan_id AND e.status IN ('pending', 'active')
   AND p.kind = 'time' AND p.active_seconds < 86400 AND NOT p.is_special;
