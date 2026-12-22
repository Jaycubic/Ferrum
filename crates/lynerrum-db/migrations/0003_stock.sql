-- SPDX-License-Identifier: AGPL-3.0-only
-- Stock that cannot be oversold. Units about to be sold are rows, one each, so
-- buyers of the same product lock different rows and do not wait for each other.
-- The rest is a number in the pool. docs/performance/stock-benchmark.md has the
-- measurements behind this.
CREATE SCHEMA stock;
GRANT USAGE ON SCHEMA stock TO lynerrum_app, lynerrum_worker;

-- One row for each product in each place.
CREATE TABLE stock.pool (
    tenant_id   uuid NOT NULL REFERENCES directory.tenant (id),
    variant_id  uuid NOT NULL,
    location_id uuid NOT NULL,
    -- Everything ever received.
    received    bigint NOT NULL,
    -- Available, but not yet unit rows.
    waiting     bigint NOT NULL,
    -- Held as a number, for quantities too large for unit rows.
    bulk_held   bigint NOT NULL DEFAULT 0,
    next_unit   bigint NOT NULL DEFAULT 0,
    PRIMARY KEY (tenant_id, variant_id, location_id),
    CONSTRAINT pool_adds_up CHECK (
        waiting >= 0 AND bulk_held >= 0 AND waiting + bulk_held <= received
    )
);

CREATE TABLE stock.hold (
    tenant_id  uuid NOT NULL REFERENCES directory.tenant (id),
    hold_id    uuid NOT NULL,
    state      text NOT NULL DEFAULT 'held'
               CHECK (state IN ('held', 'claimed', 'released', 'expired')),
    expires_at timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, hold_id)
);
CREATE INDEX hold_due ON stock.hold (tenant_id, expires_at) WHERE state = 'held';

-- There is no foreign key to the pool: checking it would make every buyer lock
-- the one row this design exists to avoid.
CREATE TABLE stock.hold_line (
    tenant_id   uuid NOT NULL,
    hold_id     uuid NOT NULL,
    variant_id  uuid NOT NULL,
    location_id uuid NOT NULL,
    quantity    bigint NOT NULL CHECK (quantity > 0),
    -- How much of the quantity is a number in the pool. The rest is unit rows.
    bulk        bigint NOT NULL CHECK (bulk BETWEEN 0 AND quantity),
    PRIMARY KEY (tenant_id, hold_id, variant_id, location_id),
    FOREIGN KEY (tenant_id, hold_id) REFERENCES stock.hold (tenant_id, hold_id)
);

-- One unit, free or held. Selling it deletes the row. Units are added only by the
-- statement that takes them out of the pool row, so a foreign key to that row
-- would check, at some cost, what is already certain.
CREATE TABLE stock.unit (
    tenant_id   uuid NOT NULL,
    variant_id  uuid NOT NULL,
    location_id uuid NOT NULL,
    unit_no     bigint NOT NULL,
    hold_id     uuid,
    PRIMARY KEY (tenant_id, variant_id, location_id, unit_no),
    FOREIGN KEY (tenant_id, hold_id) REFERENCES stock.hold (tenant_id, hold_id)
);
CREATE INDEX unit_free ON stock.unit (tenant_id, variant_id, location_id, unit_no)
    WHERE hold_id IS NULL;
CREATE INDEX unit_held ON stock.unit (tenant_id, hold_id) WHERE hold_id IS NOT NULL;

ALTER TABLE stock.pool ENABLE ROW LEVEL SECURITY;
ALTER TABLE stock.pool FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON stock.pool
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE stock.hold ENABLE ROW LEVEL SECURITY;
ALTER TABLE stock.hold FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON stock.hold
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE stock.hold_line ENABLE ROW LEVEL SECURITY;
ALTER TABLE stock.hold_line FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON stock.hold_line
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE stock.unit ENABLE ROW LEVEL SECURITY;
ALTER TABLE stock.unit FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON stock.unit
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));

GRANT SELECT, INSERT, UPDATE ON stock.pool, stock.hold TO lynerrum_app;
GRANT SELECT, INSERT ON stock.hold_line TO lynerrum_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON stock.unit TO lynerrum_app;
GRANT SELECT, UPDATE ON stock.pool, stock.hold, stock.unit TO lynerrum_worker;
GRANT SELECT ON stock.hold_line TO lynerrum_worker;
