-- SPDX-License-Identifier: AGPL-3.0-only
-- rule: every accepted order has a claimed hold
-- needs: orders.head stock.hold
SELECT o.tenant_id, o.order_id, o.state, h.state AS hold
FROM orders.head AS o
LEFT JOIN stock.hold AS h ON (h.tenant_id, h.hold_id) = (o.tenant_id, o.hold_id)
WHERE (o.state IN ('paid', 'fulfilling', 'completed') AND h.state IS DISTINCT FROM 'claimed')
   OR (o.state = 'payment_pending' AND h.state IS NULL);
