-- SPDX-License-Identifier: AGPL-3.0-only
-- Rules that a tenant adds, as WebAssembly. They run in a sandbox and can only
-- propose something.
CREATE SCHEMA extensions;
GRANT USAGE ON SCHEMA extensions TO lynerrum_app;

CREATE TABLE extensions.extension (
    tenant_id  uuid NOT NULL REFERENCES directory.tenant (id),
    id         uuid NOT NULL DEFAULT uuidv7(),
    name       text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 60),
    hook       text NOT NULL CHECK (hook IN ('discount', 'shipping', 'validate')),
    active     boolean NOT NULL DEFAULT false,
    -- What a failing `validate` extension means for the order. The other hooks
    -- only propose, so their failure never stops a sale.
    on_error   text NOT NULL CHECK (on_error IN ('allow', 'refuse')),
    wasm       bytea NOT NULL CHECK (octet_length(wasm) BETWEEN 8 AND 1048576),
    wasm_hash  bytea NOT NULL CHECK (octet_length(wasm_hash) = 32),
    last_error text CHECK (char_length(last_error) <= 300),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, name),
    CONSTRAINT proposals_never_refuse CHECK (hook = 'validate' OR on_error = 'allow')
);
CREATE INDEX extension_active ON extensions.extension (tenant_id, hook, id) WHERE active;

ALTER TABLE extensions.extension ENABLE ROW LEVEL SECURITY;
ALTER TABLE extensions.extension FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON extensions.extension
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));

-- The code of an extension never changes: a new version is a new row.
GRANT SELECT, INSERT, DELETE ON extensions.extension TO lynerrum_app;
GRANT UPDATE (active, on_error, last_error, updated_at) ON extensions.extension TO lynerrum_app;
