-- SPDX-License-Identifier: AGPL-3.0-only
-- The two designs the stripes are compared with. Same row security, and the same
-- hold table, as the real one.
CREATE SCHEMA bench;
GRANT USAGE ON SCHEMA bench TO lynerrum_app;

-- counter: one row for each product and place.
CREATE TABLE bench.counter (
    tenant_id   uuid NOT NULL,
    variant_id  uuid NOT NULL,
    location_id uuid NOT NULL,
    available   bigint NOT NULL CHECK (available >= 0),
    held        bigint NOT NULL DEFAULT 0,
    PRIMARY KEY (tenant_id, variant_id, location_id)
) WITH (fillfactor = 50);
CREATE TABLE bench.counter_line (
    tenant_id   uuid NOT NULL,
    hold_id     uuid NOT NULL,
    variant_id  uuid NOT NULL,
    location_id uuid NOT NULL,
    quantity    bigint NOT NULL,
    PRIMARY KEY (tenant_id, hold_id, variant_id, location_id),
    FOREIGN KEY (tenant_id, hold_id) REFERENCES stock.hold (tenant_id, hold_id),
    FOREIGN KEY (tenant_id, variant_id, location_id)
        REFERENCES bench.counter (tenant_id, variant_id, location_id)
);

-- stripes: the quantity split over 8 rows. This was the first design.
CREATE TABLE bench.stripe (
    tenant_id   uuid NOT NULL,
    variant_id  uuid NOT NULL,
    location_id uuid NOT NULL,
    stripe_no   smallint NOT NULL,
    available   bigint NOT NULL CHECK (available >= 0),
    held        bigint NOT NULL DEFAULT 0,
    PRIMARY KEY (tenant_id, variant_id, location_id, stripe_no)
) WITH (fillfactor = 50);
CREATE TABLE bench.stripe_line (
    tenant_id   uuid NOT NULL,
    hold_id     uuid NOT NULL,
    variant_id  uuid NOT NULL,
    location_id uuid NOT NULL,
    stripe_no   smallint NOT NULL,
    quantity    bigint NOT NULL,
    PRIMARY KEY (tenant_id, hold_id, variant_id, location_id, stripe_no),
    FOREIGN KEY (tenant_id, hold_id) REFERENCES stock.hold (tenant_id, hold_id),
    FOREIGN KEY (tenant_id, variant_id, location_id, stripe_no)
        REFERENCES bench.stripe (tenant_id, variant_id, location_id, stripe_no)
);

DO $$
DECLARE
    name text;
BEGIN
    FOREACH name IN ARRAY ARRAY['counter', 'counter_line', 'stripe', 'stripe_line'] LOOP
        EXECUTE format('ALTER TABLE bench.%I ENABLE ROW LEVEL SECURITY', name);
        EXECUTE format('ALTER TABLE bench.%I FORCE ROW LEVEL SECURITY', name);
        EXECUTE format(
            'CREATE POLICY tenant ON bench.%I USING (tenant_id = '
            '(SELECT NULLIF(current_setting(''lynerrum.tenant_id'', true), '''')::uuid))',
            name
        );
        EXECUTE format('GRANT SELECT, INSERT, UPDATE ON bench.%I TO lynerrum_app', name);
    END LOOP;
END
$$;
