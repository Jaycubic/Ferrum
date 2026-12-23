-- SPDX-License-Identifier: AGPL-3.0-only
-- Signing in with Google, for customers and for staff.

-- A shop's own client at Google. A shop without a row does not offer it.
CREATE TABLE identity.google_setting (
    tenant_id            uuid PRIMARY KEY REFERENCES directory.tenant (id),
    enabled              boolean NOT NULL,
    client_id            text NOT NULL CHECK (length(client_id) BETWEEN 1 AND 200),
    sealed_client_secret bytea NOT NULL,
    -- Where Google returns customers to when another website stands in front of the shop.
    shop_redirect_uri    text CHECK (length(shop_redirect_uri) <= 500),
    updated_at           timestamptz NOT NULL DEFAULT now()
);

-- Sign-ins that began and have not ended. Each belongs to one browser, one shop and one
-- kind of person, and works once.
CREATE TABLE identity.google_flow (
    tenant_id      uuid NOT NULL REFERENCES directory.tenant (id),
    state_hash     bytea NOT NULL CHECK (octet_length(state_hash) = 32),
    browser_hash   bytea NOT NULL CHECK (octet_length(browser_hash) = 32),
    audience       text NOT NULL CHECK (audience IN ('shopper', 'staff')),
    -- The nonce, the PKCE verifier and both addresses to return to.
    sealed_details bytea NOT NULL,
    -- Set when Google's code arrives. No other code is taken after it.
    code_hash      bytea CHECK (octet_length(code_hash) = 32),
    -- Who Google said it is, while a second code is awaited.
    sealed_claim   bytea,
    -- Whose claim it is, so that erasing a customer finds it.
    email_index    bytea CHECK (octet_length(email_index) = 32),
    attempts       integer NOT NULL DEFAULT 0,
    expires_at     timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, state_hash)
);
CREATE INDEX google_flow_end ON identity.google_flow (tenant_id, expires_at);

-- Which customer a Google account is. An account has at most one.
CREATE TABLE identity.google_customer (
    tenant_id     uuid NOT NULL,
    subject_index bytea NOT NULL CHECK (octet_length(subject_index) = 32),
    customer_id   uuid NOT NULL,
    created_at    timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, subject_index),
    UNIQUE (tenant_id, customer_id),
    FOREIGN KEY (tenant_id, customer_id) REFERENCES identity.customer (tenant_id, customer_id)
);

-- Which member of staff a Google account is.
CREATE TABLE identity.google_staff (
    tenant_id     uuid NOT NULL,
    subject_index bytea NOT NULL CHECK (octet_length(subject_index) = 32),
    staff_id      uuid NOT NULL,
    created_at    timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, subject_index),
    UNIQUE (tenant_id, staff_id),
    FOREIGN KEY (tenant_id, staff_id) REFERENCES identity.staff (tenant_id, staff_id)
);

ALTER TABLE identity.google_setting ENABLE ROW LEVEL SECURITY;
ALTER TABLE identity.google_setting FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON identity.google_setting
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE identity.google_flow ENABLE ROW LEVEL SECURITY;
ALTER TABLE identity.google_flow FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON identity.google_flow
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE identity.google_customer ENABLE ROW LEVEL SECURITY;
ALTER TABLE identity.google_customer FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON identity.google_customer
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE identity.google_staff ENABLE ROW LEVEL SECURITY;
ALTER TABLE identity.google_staff FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON identity.google_staff
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));

GRANT SELECT, INSERT, UPDATE ON identity.google_setting TO lynerrum_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON identity.google_flow TO lynerrum_app;
GRANT SELECT, INSERT, DELETE ON identity.google_customer TO lynerrum_app;
GRANT SELECT, INSERT, DELETE ON identity.google_staff TO lynerrum_app;
GRANT SELECT (tenant_id, expires_at), DELETE ON identity.google_flow TO lynerrum_worker;
