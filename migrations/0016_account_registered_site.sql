-- Every customer is identified with the site they registered at (first bought
-- or first connected), alongside the site each session/order actually used.
-- Additive only: one nullable column, backfilled from existing history.

ALTER TABLE accounts ADD COLUMN registered_site_id uuid REFERENCES sites(id);
CREATE INDEX accounts_registered_site_idx ON accounts (registered_site_id);

-- Backfill, oldest activity first: earliest order, else earliest session
-- (through the entitlement), else earliest connect ticket.
UPDATE accounts a SET registered_site_id = q.site_id
  FROM (
    SELECT account_id, site_id FROM (
      SELECT account_id, site_id, created_at, 1 AS ord_priority FROM orders WHERE account_id IS NOT NULL
      UNION ALL
      SELECT e.account_id, s.site_id, s.started_at, 2 FROM sessions s
        JOIN entitlements e ON e.id = s.entitlement_id WHERE e.account_id IS NOT NULL
      UNION ALL
      SELECT account_id, site_id, created_at, 3 FROM connect_tickets WHERE account_id IS NOT NULL
    ) all_activity
    ORDER BY account_id, ord_priority, created_at
  ) q
 WHERE q.account_id = a.id
   AND a.registered_site_id IS NULL
   AND q.site_id IS NOT NULL;
