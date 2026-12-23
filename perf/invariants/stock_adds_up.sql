-- SPDX-License-Identifier: AGPL-3.0-only
-- rule: nothing is oversold
-- needs: stock.pool stock.unit
-- What is free, held in rows or held as a number is never more than was received.
SELECT p.tenant_id, p.variant_id, p.location_id, p.received, p.waiting, p.bulk_held, u.rows
FROM stock.pool AS p
CROSS JOIN LATERAL (
    SELECT count(*) AS rows FROM stock.unit AS u
    WHERE (u.tenant_id, u.variant_id, u.location_id) = (p.tenant_id, p.variant_id, p.location_id)
) AS u
WHERE p.waiting < 0 OR p.bulk_held < 0 OR p.waiting + p.bulk_held + u.rows > p.received;
