-- SPDX-License-Identifier: AGPL-3.0-only
-- rule: no order is paid twice, or paid another amount than it costs
-- needs: payments.bill payments.attempt
SELECT b.tenant_id, b.order_id, b.amount, sum(a.amount) AS paid, count(*) AS payments
FROM payments.bill AS b
JOIN payments.attempt AS a USING (tenant_id, order_id)
WHERE a.state = 'paid' AND a.refund_total = 0
GROUP BY 1, 2, 3
HAVING count(*) > 1 OR sum(a.amount) <> b.amount;
