-- SPDX-License-Identifier: AGPL-3.0-only
-- rule: every open hold has exactly the units it promises, and no closed one has any
-- needs: stock.unit stock.hold stock.hold_line
SELECT h.tenant_id, h.hold_id, h.state, l.promised, u.rows
FROM stock.hold AS h
CROSS JOIN LATERAL (
    SELECT coalesce(sum(l.quantity - l.bulk), 0) AS promised FROM stock.hold_line AS l
    WHERE (l.tenant_id, l.hold_id) = (h.tenant_id, h.hold_id)
) AS l
CROSS JOIN LATERAL (
    SELECT count(*) AS rows FROM stock.unit AS u
    WHERE (u.tenant_id, u.hold_id) = (h.tenant_id, h.hold_id)
) AS u
WHERE u.rows <> CASE WHEN h.state = 'held' THEN l.promised ELSE 0 END;
