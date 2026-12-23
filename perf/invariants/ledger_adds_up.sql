-- SPDX-License-Identifier: AGPL-3.0-only
-- rule: every entry of the ledger adds up to nothing
-- needs: payments.entry payments.posting
SELECT e.tenant_id, e.entry_id, e.kind, sum(p.amount) AS left_over, count(p.*) AS lines
FROM payments.entry AS e
LEFT JOIN payments.posting AS p USING (tenant_id, entry_id)
GROUP BY 1, 2, 3
HAVING coalesce(sum(p.amount), 0) <> 0 OR count(p.*) < 2;
