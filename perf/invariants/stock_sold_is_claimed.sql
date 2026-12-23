-- SPDX-License-Identifier: AGPL-3.0-only
-- rule: every unit that left the shelf belongs to a claimed hold
-- needs: stock.pool stock.unit stock.hold stock.hold_line
WITH sold AS (
    SELECT p.tenant_id, p.variant_id, p.location_id,
           p.received - p.waiting - p.bulk_held - (
               SELECT count(*) FROM stock.unit AS u
               WHERE (u.tenant_id, u.variant_id, u.location_id) = (p.tenant_id, p.variant_id, p.location_id)
           ) AS quantity
    FROM stock.pool AS p
), claimed AS (
    SELECT l.tenant_id, l.variant_id, l.location_id, sum(l.quantity) AS quantity
    FROM stock.hold_line AS l
    JOIN stock.hold AS h USING (tenant_id, hold_id)
    WHERE h.state = 'claimed'
    GROUP BY 1, 2, 3
)
SELECT s.*, c.quantity AS claimed
FROM sold AS s
LEFT JOIN claimed AS c USING (tenant_id, variant_id, location_id)
WHERE s.quantity <> coalesce(c.quantity, 0);
