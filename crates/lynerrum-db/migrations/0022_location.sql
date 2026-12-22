-- SPDX-License-Identifier: AGPL-3.0-only
-- The places that hold stock.
CREATE TABLE stock.location (
    tenant_id  uuid NOT NULL REFERENCES directory.tenant (id),
    id         uuid NOT NULL,
    name       text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 100),
    pincode    text NOT NULL CHECK (pincode ~ '^[1-9][0-9]{5}$'),
    -- The two digits that begin a GSTIN: 27 is Maharashtra.
    state_code text NOT NULL CHECK (state_code ~ '^[0-9]{2}$'),
    active     boolean NOT NULL,
    PRIMARY KEY (tenant_id, id)
);
CREATE UNIQUE INDEX location_name ON stock.location (tenant_id, lower(name));
ALTER TABLE stock.location ENABLE ROW LEVEL SECURITY;
ALTER TABLE stock.location FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON stock.location
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
GRANT SELECT, INSERT, UPDATE ON stock.location TO lynerrum_app;
