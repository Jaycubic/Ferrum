-- SPDX-License-Identifier: AGPL-3.0-only
-- Which supplier sends which product. A supplier sees the orders for these products
-- and where to send them, and nothing else about them.
CREATE TABLE reviews.supply (
    tenant_id       uuid NOT NULL REFERENCES directory.tenant (id),
    -- One supplier for each product, so that nobody sends it twice.
    product_id      uuid NOT NULL,
    organisation_id uuid NOT NULL,
    PRIMARY KEY (tenant_id, product_id)
);
CREATE INDEX supply_of ON reviews.supply (tenant_id, organisation_id);

ALTER TABLE reviews.supply ENABLE ROW LEVEL SECURITY;
ALTER TABLE reviews.supply FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON reviews.supply
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
GRANT SELECT, INSERT, DELETE ON reviews.supply TO lynerrum_app;
