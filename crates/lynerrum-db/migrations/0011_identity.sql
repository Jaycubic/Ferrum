-- SPDX-License-Identifier: AGPL-3.0-only
-- Staff, customers and their sessions. Columns called `sealed_...` are encrypted
-- with the tenant's key, and `..._index` and `..._hash` are keyed hashes, so a copy
-- of this database names nobody and signs nobody in.
CREATE SCHEMA identity;
GRANT USAGE ON SCHEMA identity TO lynerrum_app, lynerrum_worker;

CREATE TABLE identity.staff (
    tenant_id       uuid NOT NULL REFERENCES directory.tenant (id),
    staff_id        uuid NOT NULL,
    email_index     bytea NOT NULL CHECK (octet_length(email_index) = 32),
    sealed_email    bytea NOT NULL,
    sealed_name     bytea NOT NULL,
    -- An argon2id hash, sealed as well. Null until the invitation is accepted.
    sealed_password bytea,
    permissions     text[] NOT NULL,
    active          boolean NOT NULL DEFAULT true,
    sealed_totp     bytea,
    -- Waiting for the first right code.
    sealed_new_totp bytea,
    -- The time step of the last code used, so that no code works twice.
    totp_step       bigint NOT NULL DEFAULT 0,
    created_at      timestamptz NOT NULL DEFAULT now(),
    last_seen_at    timestamptz,
    PRIMARY KEY (tenant_id, staff_id),
    UNIQUE (tenant_id, email_index)
);

CREATE TABLE identity.recovery_code (
    tenant_id uuid NOT NULL,
    staff_id  uuid NOT NULL,
    code_hash bytea NOT NULL CHECK (octet_length(code_hash) = 32),
    PRIMARY KEY (tenant_id, staff_id, code_hash),
    FOREIGN KEY (tenant_id, staff_id) REFERENCES identity.staff (tenant_id, staff_id)
);

-- One invitation at a time for each person: a new one replaces the old.
CREATE TABLE identity.invite (
    tenant_id  uuid NOT NULL,
    staff_id   uuid NOT NULL,
    token_hash bytea NOT NULL CHECK (octet_length(token_hash) = 32),
    -- Also forgets the authenticator, for somebody who lost it.
    reset_totp boolean NOT NULL DEFAULT false,
    expires_at timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, staff_id),
    UNIQUE (tenant_id, token_hash),
    FOREIGN KEY (tenant_id, staff_id) REFERENCES identity.staff (tenant_id, staff_id)
);

CREATE TABLE identity.staff_session (
    tenant_id    uuid NOT NULL,
    token_hash   bytea NOT NULL CHECK (octet_length(token_hash) = 32),
    staff_id     uuid NOT NULL,
    fresh_until  timestamptz NOT NULL,
    last_seen_at timestamptz NOT NULL DEFAULT now(),
    expires_at   timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, token_hash),
    FOREIGN KEY (tenant_id, staff_id) REFERENCES identity.staff (tenant_id, staff_id)
);
CREATE INDEX staff_session_of ON identity.staff_session (tenant_id, staff_id);
CREATE INDEX staff_session_end ON identity.staff_session (tenant_id, expires_at);

CREATE TABLE identity.customer (
    tenant_id         uuid NOT NULL REFERENCES directory.tenant (id),
    customer_id       uuid NOT NULL,
    email_index       bytea NOT NULL CHECK (octet_length(email_index) = 32),
    sealed_email      bytea NOT NULL,
    sealed_name       bytea NOT NULL,
    phone_index       bytea CHECK (octet_length(phone_index) = 32),
    sealed_phone      bytea,
    marketing_consent boolean NOT NULL DEFAULT false,
    created_at        timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, customer_id),
    UNIQUE (tenant_id, email_index),
    CHECK ((phone_index IS NULL) = (sealed_phone IS NULL))
);
CREATE INDEX customer_phone ON identity.customer (tenant_id, phone_index);

-- Each time somebody agreed or stopped agreeing, and to which words.
CREATE TABLE identity.consent (
    tenant_id   uuid NOT NULL,
    consent_id  uuid NOT NULL DEFAULT uuidv7(),
    customer_id uuid NOT NULL,
    given       boolean NOT NULL,
    wording     text NOT NULL,
    at          timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, consent_id),
    FOREIGN KEY (tenant_id, customer_id) REFERENCES identity.customer (tenant_id, customer_id)
);
CREATE INDEX consent_of ON identity.consent (tenant_id, customer_id);

-- Made for every address that asks, known or not, so the row says nothing.
CREATE TABLE identity.customer_code (
    tenant_id   uuid NOT NULL REFERENCES directory.tenant (id),
    email_index bytea NOT NULL CHECK (octet_length(email_index) = 32),
    code_hash   bytea NOT NULL CHECK (octet_length(code_hash) = 32),
    attempts    integer NOT NULL DEFAULT 0,
    expires_at  timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, email_index)
);
CREATE INDEX customer_code_end ON identity.customer_code (tenant_id, expires_at);

CREATE TABLE identity.customer_session (
    tenant_id    uuid NOT NULL,
    token_hash   bytea NOT NULL CHECK (octet_length(token_hash) = 32),
    customer_id  uuid NOT NULL,
    last_seen_at timestamptz NOT NULL DEFAULT now(),
    expires_at   timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, token_hash),
    FOREIGN KEY (tenant_id, customer_id) REFERENCES identity.customer (tenant_id, customer_id)
);
CREATE INDEX customer_session_of ON identity.customer_session (tenant_id, customer_id);
CREATE INDEX customer_session_end ON identity.customer_session (tenant_id, expires_at);

CREATE TABLE identity.address (
    tenant_id      uuid NOT NULL,
    customer_id    uuid NOT NULL,
    address_id     uuid NOT NULL,
    sealed_address bytea NOT NULL,
    PRIMARY KEY (tenant_id, customer_id, address_id),
    FOREIGN KEY (tenant_id, customer_id) REFERENCES identity.customer (tenant_id, customer_id)
);

-- Mail to send. A row goes away once its mail is sent.
CREATE TABLE identity.mail (
    tenant_id       uuid NOT NULL REFERENCES directory.tenant (id),
    mail_id         uuid NOT NULL DEFAULT uuidv7(),
    -- To find a person's waiting mail when they ask to be forgotten.
    recipient_index bytea NOT NULL CHECK (octet_length(recipient_index) = 32),
    -- Recipient, subject and text together.
    sealed_mail     bytea NOT NULL,
    attempts        integer NOT NULL DEFAULT 0,
    next_try_at     timestamptz NOT NULL DEFAULT now(),
    created_at      timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, mail_id)
);
CREATE INDEX mail_due ON identity.mail (tenant_id, next_try_at);
CREATE INDEX mail_to ON identity.mail (tenant_id, recipient_index);

ALTER TABLE identity.staff ENABLE ROW LEVEL SECURITY;
ALTER TABLE identity.staff FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON identity.staff
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE identity.recovery_code ENABLE ROW LEVEL SECURITY;
ALTER TABLE identity.recovery_code FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON identity.recovery_code
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE identity.invite ENABLE ROW LEVEL SECURITY;
ALTER TABLE identity.invite FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON identity.invite
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE identity.staff_session ENABLE ROW LEVEL SECURITY;
ALTER TABLE identity.staff_session FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON identity.staff_session
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE identity.customer ENABLE ROW LEVEL SECURITY;
ALTER TABLE identity.customer FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON identity.customer
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE identity.consent ENABLE ROW LEVEL SECURITY;
ALTER TABLE identity.consent FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON identity.consent
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE identity.customer_code ENABLE ROW LEVEL SECURITY;
ALTER TABLE identity.customer_code FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON identity.customer_code
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE identity.customer_session ENABLE ROW LEVEL SECURITY;
ALTER TABLE identity.customer_session FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON identity.customer_session
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE identity.address ENABLE ROW LEVEL SECURITY;
ALTER TABLE identity.address FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON identity.address
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE identity.mail ENABLE ROW LEVEL SECURITY;
ALTER TABLE identity.mail FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON identity.mail
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));

GRANT SELECT, INSERT, UPDATE ON identity.staff TO lynerrum_app;
GRANT SELECT, INSERT, DELETE ON identity.recovery_code TO lynerrum_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON identity.invite TO lynerrum_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON identity.staff_session TO lynerrum_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON identity.customer TO lynerrum_app;
GRANT SELECT, INSERT, DELETE ON identity.consent TO lynerrum_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON identity.customer_code TO lynerrum_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON identity.customer_session TO lynerrum_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON identity.address TO lynerrum_app;
-- The server adds mail and removes a forgotten person's; only the worker opens it.
GRANT SELECT (tenant_id, recipient_index), INSERT, DELETE ON identity.mail TO lynerrum_app;

-- The worker sends mail and clears away what has ended.
GRANT SELECT, INSERT, UPDATE, DELETE ON identity.mail TO lynerrum_worker;
GRANT SELECT (tenant_id, expires_at, last_seen_at), DELETE
    ON identity.staff_session, identity.customer_session TO lynerrum_worker;
GRANT SELECT (tenant_id, expires_at), DELETE
    ON identity.invite, identity.customer_code TO lynerrum_worker;
