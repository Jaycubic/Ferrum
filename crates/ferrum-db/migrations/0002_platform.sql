-- SPDX-License-Identifier: AGPL-3.0-only
CREATE SCHEMA platform;
GRANT USAGE ON SCHEMA platform TO ferrum_app, ferrum_worker;

CREATE TABLE platform.setting (
    tenant_id uuid NOT NULL REFERENCES directory.tenant (id),
    key       text NOT NULL,
    value     jsonb NOT NULL,
    PRIMARY KEY (tenant_id, key)
);
ALTER TABLE platform.setting ENABLE ROW LEVEL SECURITY;
ALTER TABLE platform.setting FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON platform.setting
    USING (tenant_id = (SELECT NULLIF(current_setting('ferrum.tenant_id', true), '')::uuid));
GRANT SELECT, INSERT, UPDATE, DELETE ON platform.setting TO ferrum_app;

-- The answer to each mutating request, so a repeat gets it back instead of
-- running again. `status` and `body` are filled in by the same transaction.
CREATE TABLE platform.idempotency (
    tenant_id    uuid NOT NULL REFERENCES directory.tenant (id),
    op           text NOT NULL,
    key          text NOT NULL,
    request_hash bytea NOT NULL CHECK (octet_length(request_hash) = 32),
    status       integer CHECK (status BETWEEN 100 AND 599),
    body         jsonb,
    created_at   timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, op, key)
);
CREATE INDEX idempotency_age ON platform.idempotency (tenant_id, created_at);
ALTER TABLE platform.idempotency ENABLE ROW LEVEL SECURITY;
ALTER TABLE platform.idempotency FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON platform.idempotency
    USING (tenant_id = (SELECT NULLIF(current_setting('ferrum.tenant_id', true), '')::uuid));
GRANT SELECT, INSERT, UPDATE ON platform.idempotency TO ferrum_app;
GRANT SELECT, DELETE ON platform.idempotency TO ferrum_worker;
