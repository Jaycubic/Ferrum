-- SPDX-License-Identifier: AGPL-3.0-only
-- Stock that cannot be oversold. The quantity of one product in one place is
-- split over a few rows, called stripes, so buyers rarely wait for each other.
CREATE SCHEMA stock;
GRANT USAGE ON SCHEMA stock TO ferrum_app, ferrum_worker;

CREATE TABLE stock.stripe (
    tenant_id   uuid NOT NULL REFERENCES directory.tenant (id),
    variant_id  uuid NOT NULL,
    location_id uuid NOT NULL,
    stripe_no   smallint NOT NULL,
    received    bigint NOT NULL,
    available   bigint NOT NULL,
    held        bigint NOT NULL DEFAULT 0,
    sold        bigint NOT NULL DEFAULT 0,
    PRIMARY KEY (tenant_id, variant_id, location_id, stripe_no),
    CONSTRAINT stripe_adds_up CHECK (
        available >= 0 AND held >= 0 AND sold >= 0 AND received = available + held + sold
    )
)
-- Free space in each page lets PostgreSQL update a busy row without touching
-- the index.
WITH (fillfactor = 50);

CREATE TABLE stock.hold (
    tenant_id  uuid NOT NULL REFERENCES directory.tenant (id),
    hold_id    uuid NOT NULL,
    state      text NOT NULL DEFAULT 'held'
               CHECK (state IN ('held', 'claimed', 'released', 'expired')),
    expires_at timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, hold_id)
);
CREATE INDEX hold_due ON stock.hold (tenant_id, expires_at) WHERE state = 'held';

CREATE TABLE stock.hold_line (
    tenant_id   uuid NOT NULL,
    hold_id     uuid NOT NULL,
    variant_id  uuid NOT NULL,
    location_id uuid NOT NULL,
    stripe_no   smallint NOT NULL,
    quantity    bigint NOT NULL CHECK (quantity > 0),
    PRIMARY KEY (tenant_id, hold_id, variant_id, location_id, stripe_no),
    FOREIGN KEY (tenant_id, hold_id) REFERENCES stock.hold (tenant_id, hold_id),
    FOREIGN KEY (tenant_id, variant_id, location_id, stripe_no)
        REFERENCES stock.stripe (tenant_id, variant_id, location_id, stripe_no)
);

ALTER TABLE stock.stripe ENABLE ROW LEVEL SECURITY;
ALTER TABLE stock.stripe FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON stock.stripe
    USING (tenant_id = (SELECT NULLIF(current_setting('ferrum.tenant_id', true), '')::uuid));
ALTER TABLE stock.hold ENABLE ROW LEVEL SECURITY;
ALTER TABLE stock.hold FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON stock.hold
    USING (tenant_id = (SELECT NULLIF(current_setting('ferrum.tenant_id', true), '')::uuid));
ALTER TABLE stock.hold_line ENABLE ROW LEVEL SECURITY;
ALTER TABLE stock.hold_line FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON stock.hold_line
    USING (tenant_id = (SELECT NULLIF(current_setting('ferrum.tenant_id', true), '')::uuid));

GRANT SELECT, INSERT, UPDATE ON stock.stripe, stock.hold TO ferrum_app;
GRANT SELECT, INSERT ON stock.hold_line TO ferrum_app;
GRANT SELECT, UPDATE ON stock.stripe, stock.hold TO ferrum_worker;
GRANT SELECT ON stock.hold_line TO ferrum_worker;
