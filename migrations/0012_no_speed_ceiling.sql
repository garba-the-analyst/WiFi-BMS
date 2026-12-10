-- There is no bandwidth ceiling any more.
--
-- Plans are bounded only by time and/or data. The per-plan speed profiles
-- (and the fair-use slowdown that reused them) are dropped entirely: nothing
-- in the application reads or writes them, and the RADIUS reply no longer
-- carries a Mikrotik-Rate-Limit, so the router creates no per-user queue.
--
-- Existing entitlements keep working: their plan_snapshot JSON may still
-- contain the old "speed"/"fair_use" fields, which the engine now ignores.

ALTER TABLE plans DROP COLUMN speed_profile_id;
ALTER TABLE plans DROP COLUMN fup_daily_bytes;
ALTER TABLE plans DROP COLUMN fup_speed_profile_id;

ALTER TABLE entitlements DROP COLUMN fup_day;
ALTER TABLE entitlements DROP COLUMN fup_bytes_today;

DROP TABLE speed_profiles;
