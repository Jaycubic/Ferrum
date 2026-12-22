-- SPDX-License-Identifier: AGPL-3.0-only
-- Signing in people whom another application vouches for.

-- Which customer a host's user is.
CREATE TABLE identity.host_user (
    tenant_id     uuid NOT NULL,
    subject_index bytea NOT NULL CHECK (octet_length(subject_index) = 32),
    customer_id   uuid NOT NULL,
    -- Whether the person showed that the email address is theirs, or the shop trusts
    -- its host to know. Without that the link ends when somebody else shows it.
    proven        boolean NOT NULL,
    created_at    timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, subject_index),
    FOREIGN KEY (tenant_id, customer_id) REFERENCES identity.customer (tenant_id, customer_id)
);
CREATE INDEX host_user_of ON identity.host_user (tenant_id, customer_id);

-- Tokens that were used, until they would have ended anyway. Each works once.
CREATE TABLE identity.host_token (
    tenant_id  uuid NOT NULL REFERENCES directory.tenant (id),
    token_hash bytea NOT NULL CHECK (octet_length(token_hash) = 32),
    expires_at timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, token_hash)
);
CREATE INDEX host_token_end ON identity.host_token (tenant_id, expires_at);

-- A shop without a row trusts no host.
CREATE TABLE identity.host_setting (
    tenant_id   uuid PRIMARY KEY REFERENCES directory.tenant (id),
    trust_email boolean NOT NULL
);

ALTER TABLE identity.host_user ENABLE ROW LEVEL SECURITY;
ALTER TABLE identity.host_user FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON identity.host_user
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE identity.host_token ENABLE ROW LEVEL SECURITY;
ALTER TABLE identity.host_token FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON identity.host_token
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE identity.host_setting ENABLE ROW LEVEL SECURITY;
ALTER TABLE identity.host_setting FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON identity.host_setting
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));

GRANT SELECT, INSERT, DELETE ON identity.host_user TO lynerrum_app;
GRANT SELECT (tenant_id, token_hash), INSERT ON identity.host_token TO lynerrum_app;
GRANT SELECT, INSERT, UPDATE ON identity.host_setting TO lynerrum_app;
GRANT SELECT (tenant_id, expires_at), DELETE ON identity.host_token TO lynerrum_worker;
