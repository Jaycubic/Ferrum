-- SPDX-License-Identifier: AGPL-3.0-only
-- What the platform operator needs: who the operators are, which shops there are,
-- their plans, how much they use, and what operators did.
--
-- These tables name tenants but belong to none, so they have no row security.
-- Instead only one role, lynerrum_console, can read them, and that role can read
-- nothing else: no table of any shop. The server and the worker each get functions
-- that answer for the tenant of their transaction. `lynerrum migrate` checks all this.
CREATE SCHEMA tenancy;
GRANT USAGE ON SCHEMA tenancy TO lynerrum_console, lynerrum_app, lynerrum_worker;
GRANT USAGE ON SCHEMA directory TO lynerrum_console;

-- A closing shop is out of the public's sight. Its staff can still sign in, to take
-- their data with them, until the time set in tenancy.shop.close_after.
ALTER TABLE directory.tenant DROP CONSTRAINT tenant_state_check;
ALTER TABLE directory.tenant
    ADD CONSTRAINT tenant_state_check CHECK (state IN ('active', 'suspended', 'closing')),
    -- Null only while the console sets up a new shop. After that nothing gives the
    -- console a way into it.
    ADD COLUMN handed_over_at timestamptz DEFAULT now();

CREATE TABLE tenancy.plan (
    code                 text PRIMARY KEY CHECK (code ~ '^[a-z0-9]([a-z0-9-]{0,30}[a-z0-9])?$'),
    name                 text NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    -- What the operator asks for. Lynerrum shows it and collects nothing.
    monthly              bigint NOT NULL CHECK (monthly >= 0),
    currency             text NOT NULL CHECK (currency ~ '^[A-Z]{3}$'),
    -- Null means no limit.
    products             bigint CHECK (products >= 0),
    staff                bigint CHECK (staff >= 0),
    orders_per_month     bigint CHECK (orders_per_month >= 0),
    storage_bytes        bigint CHECK (storage_bytes >= 0),
    api_requests_per_day bigint CHECK (api_requests_per_day >= 0),
    modules              text[] NOT NULL DEFAULT '{}'
);
INSERT INTO tenancy.plan VALUES
    ('own', 'Own installation', 0, 'INR', NULL, NULL, NULL, NULL, NULL, '{}'),
    ('trial', 'Trial', 0, 'INR', 100, 3, 100, 524288000, 10000, '{}');

CREATE TABLE tenancy.shop (
    tenant_id   uuid PRIMARY KEY REFERENCES directory.tenant (id),
    name        text NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    plan        text NOT NULL DEFAULT 'own' REFERENCES tenancy.plan (code),
    -- When a closing shop is deleted, and whether that has begun. Then there is no
    -- way back.
    close_after timestamptz,
    erasing     boolean NOT NULL DEFAULT false
);

-- Counted by the worker. New products and staff are added at once, so that a limit
-- holds between two counts.
CREATE TABLE tenancy.usage (
    tenant_id      uuid PRIMARY KEY REFERENCES tenancy.shop (tenant_id),
    products       bigint NOT NULL DEFAULT 0,
    staff          bigint NOT NULL DEFAULT 0,
    orders_30_days bigint NOT NULL DEFAULT 0,
    storage_bytes  bigint NOT NULL DEFAULT 0,
    -- Waiting for the worker.
    events         bigint NOT NULL DEFAULT 0,
    webhooks       bigint NOT NULL DEFAULT 0,
    mails          bigint NOT NULL DEFAULT 0,
    counted_at     timestamptz
);

CREATE TABLE tenancy.request_count (
    tenant_id uuid NOT NULL REFERENCES tenancy.shop (tenant_id),
    day       date NOT NULL,
    count     bigint NOT NULL,
    PRIMARY KEY (tenant_id, day)
);

-- How often something of the engine failed for a shop: a job, or `http` for answers
-- of 500 and above. Never what it was about; the log has that.
CREATE TABLE tenancy.failure (
    tenant_id uuid NOT NULL REFERENCES tenancy.shop (tenant_id),
    day       date NOT NULL,
    job       text NOT NULL CHECK (job ~ '^[a-z_]{1,40}$'),
    count     bigint NOT NULL,
    last_at   timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, day, job)
);

-- One row: the last round of the worker.
CREATE TABLE tenancy.beat (
    one            boolean PRIMARY KEY DEFAULT true CHECK (one),
    seen_at        timestamptz NOT NULL,
    round_ms       bigint NOT NULL,
    jobs_done      bigint NOT NULL,
    tenants_failed bigint NOT NULL
);

-- Every shop has a row in both tables, however it was made.
CREATE FUNCTION tenancy.new_shop() RETURNS trigger
LANGUAGE plpgsql SET search_path = ''
AS $$
BEGIN
    INSERT INTO tenancy.shop (tenant_id, name) VALUES (NEW.id, NEW.slug);
    INSERT INTO tenancy.usage (tenant_id) VALUES (NEW.id);
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION tenancy.new_shop() FROM PUBLIC;
CREATE TRIGGER new_shop AFTER INSERT ON directory.tenant
    FOR EACH ROW EXECUTE FUNCTION tenancy.new_shop();
INSERT INTO tenancy.shop (tenant_id, name) SELECT id, slug FROM directory.tenant;
INSERT INTO tenancy.usage (tenant_id) SELECT id FROM directory.tenant;

-- ------------------------------------------------------------------ operators

CREATE TABLE tenancy.operator (
    operator_id     uuid PRIMARY KEY,
    email_index     bytea NOT NULL UNIQUE CHECK (octet_length(email_index) = 32),
    sealed_email    bytea NOT NULL,
    -- Null until the invitation is accepted. Both are set together: nobody signs in
    -- without an authenticator.
    sealed_password bytea,
    sealed_totp     bytea,
    -- The time step of the last code used, so that no code works twice.
    totp_step       bigint NOT NULL DEFAULT 0,
    active          boolean NOT NULL DEFAULT true,
    created_at      timestamptz NOT NULL DEFAULT now(),
    CHECK ((sealed_password IS NULL) = (sealed_totp IS NULL))
);

-- One at a time for each operator. The password and the secret wait here until the
-- first right code.
CREATE TABLE tenancy.operator_invite (
    operator_id     uuid PRIMARY KEY REFERENCES tenancy.operator (operator_id),
    token_hash      bytea NOT NULL UNIQUE CHECK (octet_length(token_hash) = 32),
    sealed_password bytea,
    sealed_totp     bytea,
    expires_at      timestamptz NOT NULL
);

CREATE TABLE tenancy.operator_session (
    token_hash   bytea PRIMARY KEY CHECK (octet_length(token_hash) = 32),
    operator_id  uuid NOT NULL REFERENCES tenancy.operator (operator_id),
    fresh_until  timestamptz NOT NULL,
    last_seen_at timestamptz NOT NULL DEFAULT now(),
    expires_at   timestamptz NOT NULL
);
CREATE INDEX operator_session_of ON tenancy.operator_session (operator_id);

-- So that a repeated "create a shop" makes one shop.
CREATE TABLE tenancy.request (
    operator_id   uuid NOT NULL REFERENCES tenancy.operator (operator_id),
    key           text NOT NULL,
    request_hash  bytea NOT NULL CHECK (octet_length(request_hash) = 32),
    tenant_id     uuid NOT NULL REFERENCES directory.tenant (id),
    sealed_answer bytea,
    created_at    timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (operator_id, key)
);

-- A host that a shop wants and has not proved to be its own.
CREATE TABLE tenancy.domain_claim (
    tenant_id  uuid NOT NULL REFERENCES tenancy.shop (tenant_id),
    host       text NOT NULL
               CHECK (host = lower(host) AND host ~ '^[a-z0-9]([a-z0-9.-]{0,251}[a-z0-9])?$'),
    -- What the DNS record must say.
    token      text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, host)
);

-- What operators did. `about` is a tenant, and has no foreign key: the line stays
-- when the tenant is gone. Ids and fixed words only, never a name or an address.
CREATE TABLE tenancy.trail (
    trail_id    bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    at          timestamptz NOT NULL DEFAULT clock_timestamp(),
    -- Null for the worker and the command line.
    operator_id uuid,
    action      text NOT NULL CHECK (action ~ '^[a-z_]+\.[a-z_]+$'),
    about       uuid,
    detail      jsonb NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(detail) = 'object')
);
CREATE INDEX trail_about ON tenancy.trail (about, trail_id);

CREATE FUNCTION tenancy.keep() RETURNS trigger
LANGUAGE plpgsql SET search_path = ''
AS $$
BEGIN
    RAISE EXCEPTION 'the trail cannot be changed';
END
$$;
CREATE TRIGGER keep BEFORE UPDATE OR DELETE ON tenancy.trail
    FOR EACH ROW EXECUTE FUNCTION tenancy.keep();
CREATE TRIGGER keep_all BEFORE TRUNCATE ON tenancy.trail
    FOR EACH STATEMENT EXECUTE FUNCTION tenancy.keep();

-- -------------------------------------------------------------------- exports

CREATE TABLE tenancy.export (
    tenant_id  uuid NOT NULL REFERENCES tenancy.shop (tenant_id),
    export_id  uuid NOT NULL,
    state      text NOT NULL DEFAULT 'waiting'
               CHECK (state IN ('waiting', 'running', 'ready', 'taken', 'failed')),
    -- The member of staff who asked.
    staff_id   uuid NOT NULL,
    parts      bigint NOT NULL DEFAULT 0,
    bytes      bigint NOT NULL DEFAULT 0,
    asked_at   timestamptz NOT NULL DEFAULT now(),
    changed_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, export_id)
);
CREATE UNIQUE INDEX export_open ON tenancy.export (tenant_id)
    WHERE state IN ('waiting', 'running', 'ready');

CREATE TABLE tenancy.export_part (
    tenant_id uuid NOT NULL,
    export_id uuid NOT NULL,
    part_no   bigint NOT NULL,
    -- Sealed with the shop's key.
    sealed    bytea NOT NULL,
    PRIMARY KEY (tenant_id, export_id, part_no),
    FOREIGN KEY (tenant_id, export_id) REFERENCES tenancy.export (tenant_id, export_id)
        ON DELETE CASCADE
);

-- ------------------------------------------------------- what outlives a shop

-- Tables that refuse deletion, each with a decision about the day their shop is
-- deleted: null deletes the rows with it, a number keeps them that many years more.
-- Tax law wants invoices and account books kept: in India up to eight years. A table
-- that refuses deletion and is not here stops `lynerrum migrate`, and stops the
-- deletion of any shop before it begins.
CREATE TABLE tenancy.guarded (
    relation   text PRIMARY KEY,
    keep_years integer CHECK (keep_years > 0)
);
INSERT INTO tenancy.guarded VALUES
    ('journal.event', NULL),
    ('journal.seal', NULL),
    ('orders.invoice', 8),
    ('orders.invoice_line', 8),
    ('payments.entry', 8),
    ('payments.posting', 8),
    ('pricing.price_history', NULL),
    -- Without it nobody could say which transfer an entry in the ledger was.
    ('trade.payment', 8);

-- Rows of deleted shops that the law still wants. Personal data in them stays sealed.
-- No role but the owner can read this; `lynerrum tenant records` does.
CREATE TABLE tenancy.kept_record (
    record_id  bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    about      uuid NOT NULL,
    relation   text NOT NULL,
    content    jsonb NOT NULL,
    keep_until date NOT NULL
);
CREATE INDEX kept_record_about ON tenancy.kept_record (about, record_id);
CREATE INDEX kept_record_until ON tenancy.kept_record (keep_until);

CREATE FUNCTION tenancy.keep_record() RETURNS trigger
LANGUAGE plpgsql SET search_path = ''
AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        IF OLD.keep_until < current_date THEN
            RETURN OLD;
        END IF;
    END IF;
    RAISE EXCEPTION 'the law still wants this record';
END
$$;
CREATE TRIGGER keep BEFORE UPDATE OR DELETE ON tenancy.kept_record
    FOR EACH ROW EXECUTE FUNCTION tenancy.keep_record();
CREATE TRIGGER keep_all BEFORE TRUNCATE ON tenancy.kept_record
    FOR EACH STATEMENT EXECUTE FUNCTION tenancy.keep_record();

-- Tables of tenants that refuse deletion and about which nobody decided.
CREATE FUNCTION tenancy.undecided()
RETURNS SETOF text
LANGUAGE sql STABLE SET search_path = ''
AS $$
    SELECT DISTINCT format('%I.%I', n.nspname, c.relname)
    FROM pg_catalog.pg_trigger AS g
    JOIN pg_catalog.pg_class AS c ON c.oid = g.tgrelid
    JOIN pg_catalog.pg_namespace AS n ON n.oid = c.relnamespace
    JOIN pg_catalog.pg_attribute AS a
      ON a.attrelid = c.oid AND a.attname = 'tenant_id' AND NOT a.attisdropped
    -- 1 is FOR EACH ROW, 2 is BEFORE, 8 is DELETE.
    WHERE NOT g.tgisinternal AND g.tgtype & 11 = 11
      AND NOT EXISTS (SELECT FROM tenancy.guarded AS d
                      WHERE d.relation = format('%I.%I', n.nspname, c.relname))
$$;
REVOKE ALL ON FUNCTION tenancy.undecided() FROM PUBLIC;

-- ----------------------------------------------------------- what the console may do

GRANT SELECT, INSERT, UPDATE ON tenancy.plan TO lynerrum_console;
GRANT SELECT, INSERT, UPDATE ON tenancy.operator, tenancy.request TO lynerrum_console;
GRANT SELECT, INSERT, UPDATE, DELETE
    ON tenancy.operator_invite, tenancy.operator_session TO lynerrum_console;
GRANT SELECT, INSERT, DELETE ON tenancy.domain_claim TO lynerrum_console;
GRANT SELECT, UPDATE (name, plan) ON tenancy.shop TO lynerrum_console;
GRANT SELECT ON tenancy.usage, tenancy.request_count, tenancy.failure, tenancy.beat
    TO lynerrum_console;
GRANT SELECT, INSERT (operator_id, action, about, detail) ON tenancy.trail TO lynerrum_console;

CREATE FUNCTION tenancy.shops(search text, only_one uuid, after uuid, most integer)
RETURNS TABLE (
    id uuid, slug text, name text, plan text, cell text, state text, close_after timestamptz,
    created_at timestamptz, hosts text[], orders_30_days bigint, products bigint, staff bigint,
    storage_bytes bigint, api_requests_today bigint
)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = ''
AS $$
    SELECT t.id, t.slug, s.name, s.plan, t.cell, t.state, s.close_after, t.created_at,
           ARRAY(SELECT d.host FROM directory.domain AS d
                 WHERE d.tenant_id = t.id ORDER BY d.created_at, d.host),
           u.orders_30_days, u.products, u.staff, u.storage_bytes,
           COALESCE((SELECT c.count FROM tenancy.request_count AS c
                     WHERE c.tenant_id = t.id AND c.day = current_date), 0)
    FROM directory.tenant AS t
    JOIN tenancy.shop AS s ON s.tenant_id = t.id
    JOIN tenancy.usage AS u ON u.tenant_id = t.id
    WHERE (only_one IS NULL OR t.id = only_one)
      AND (shops.after IS NULL OR t.id < shops.after)
      AND (search IS NULL OR position(lower(search) IN t.slug) > 0
           OR position(lower(search) IN lower(s.name)) > 0
           OR EXISTS (SELECT FROM directory.domain AS d
                      WHERE d.tenant_id = t.id AND position(lower(search) IN d.host) > 0))
    ORDER BY t.id DESC
    LIMIT most
$$;

-- A new shop, which the console may still set up. `host` may be null.
CREATE FUNCTION directory.new_tenant(slug text, host text)
RETURNS uuid
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path = ''
AS $$
    WITH made AS (
        INSERT INTO directory.tenant (slug, handed_over_at) VALUES (new_tenant.slug, NULL)
        RETURNING id
    ), named AS (
        INSERT INTO directory.domain (host, tenant_id)
        SELECT new_tenant.host, id FROM made WHERE new_tenant.host IS NOT NULL
    )
    SELECT id FROM made
$$;

-- The same id back while the shop is still being set up, for an hour, and null ever after.
CREATE FUNCTION directory.unfinished_tenant(which uuid)
RETURNS uuid
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = ''
AS $$
    SELECT t.id FROM directory.tenant AS t
    WHERE t.id = which AND t.handed_over_at IS NULL AND t.created_at > now() - interval '1 hour'
$$;

CREATE FUNCTION directory.hand_over(which uuid)
RETURNS void
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path = ''
AS $$
    UPDATE directory.tenant SET handed_over_at = now()
    WHERE id = which AND handed_over_at IS NULL
$$;

-- Opens, suspends or closes a shop. Returns the state before, or null if there is no
-- such shop or its deletion has begun. Closing takes seven days at least, whatever
-- the caller says.
CREATE FUNCTION tenancy.set_state(which uuid, new_state text, grace_days integer)
RETURNS text
LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = ''
AS $$
DECLARE
    before text;
BEGIN
    SELECT t.state INTO before FROM directory.tenant AS t
    JOIN tenancy.shop AS s ON s.tenant_id = t.id
    WHERE t.id = which AND NOT s.erasing FOR UPDATE;
    IF before IS NULL OR before = new_state THEN
        RETURN before;
    END IF;
    UPDATE directory.tenant SET state = new_state WHERE id = which;
    UPDATE tenancy.shop SET close_after = CASE WHEN new_state = 'closing'
        THEN now() + make_interval(days => greatest(COALESCE(grace_days, 30), 7)) END
    WHERE tenant_id = which;
    RETURN before;
END
$$;

-- Gives a shop a host whose claim was just proved. False if another shop has it.
CREATE FUNCTION tenancy.attach(which uuid, host text, token text)
RETURNS boolean
LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = ''
AS $$
BEGIN
    DELETE FROM tenancy.domain_claim AS c
    WHERE c.tenant_id = which AND c.host = attach.host AND c.token = attach.token;
    IF NOT FOUND THEN
        RETURN false;
    END IF;
    INSERT INTO directory.domain (host, tenant_id) VALUES (attach.host, which)
    ON CONFLICT DO NOTHING;
    RETURN FOUND;
END
$$;

CREATE FUNCTION tenancy.detach(which uuid, host text)
RETURNS boolean
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path = ''
AS $$
    WITH gone AS (
        DELETE FROM directory.domain AS d
        WHERE d.host = detach.host AND d.tenant_id = which RETURNING 1
    )
    SELECT EXISTS (SELECT FROM gone)
$$;

REVOKE ALL ON FUNCTION tenancy.shops(text, uuid, uuid, integer) FROM PUBLIC;
REVOKE ALL ON FUNCTION directory.new_tenant(text, text) FROM PUBLIC;
REVOKE ALL ON FUNCTION directory.unfinished_tenant(uuid) FROM PUBLIC;
REVOKE ALL ON FUNCTION directory.hand_over(uuid) FROM PUBLIC;
REVOKE ALL ON FUNCTION tenancy.set_state(uuid, text, integer) FROM PUBLIC;
REVOKE ALL ON FUNCTION tenancy.attach(uuid, text, text) FROM PUBLIC;
REVOKE ALL ON FUNCTION tenancy.detach(uuid, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION tenancy.shops(text, uuid, uuid, integer) TO lynerrum_console;
GRANT EXECUTE ON FUNCTION directory.new_tenant(text, text) TO lynerrum_console;
GRANT EXECUTE ON FUNCTION directory.unfinished_tenant(uuid) TO lynerrum_console;
GRANT EXECUTE ON FUNCTION directory.hand_over(uuid) TO lynerrum_console;
GRANT EXECUTE ON FUNCTION tenancy.set_state(uuid, text, integer) TO lynerrum_console;
GRANT EXECUTE ON FUNCTION tenancy.attach(uuid, text, text) TO lynerrum_console;
GRANT EXECUTE ON FUNCTION tenancy.detach(uuid, text) TO lynerrum_console;

-- A closing shop is found by its staff only, and the worker still looks after it.
CREATE FUNCTION directory.resolve_staff_domain(name text)
RETURNS uuid
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = ''
AS $$
    SELECT d.tenant_id
    FROM directory.domain AS d
    JOIN directory.tenant AS t ON t.id = d.tenant_id
    JOIN tenancy.shop AS s ON s.tenant_id = t.id
    WHERE d.host = resolve_staff_domain.name AND t.state IN ('active', 'closing') AND NOT s.erasing
$$;
REVOKE ALL ON FUNCTION directory.resolve_staff_domain(text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION directory.resolve_staff_domain(text) TO lynerrum_app;

CREATE OR REPLACE FUNCTION directory.active_tenants()
RETURNS SETOF uuid
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = ''
AS $$
    SELECT t.id FROM directory.tenant AS t WHERE t.state IN ('active', 'closing')
$$;

-- The money of a shop's buyers does not stop with the shop: for a suspended one the
-- worker still finishes payments and refunds, and nothing else.
CREATE FUNCTION directory.suspended_tenants()
RETURNS SETOF uuid
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = ''
AS $$
    SELECT t.id FROM directory.tenant AS t WHERE t.state = 'suspended'
$$;
REVOKE ALL ON FUNCTION directory.suspended_tenants() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION directory.suspended_tenants() TO lynerrum_worker;

-- For the same reason the gateway's messages are heard until the shop is deleted.
CREATE OR REPLACE FUNCTION directory.resolve_payment_hook(wanted uuid)
RETURNS uuid
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = ''
AS $$
    SELECT h.tenant_id
    FROM directory.payment_hook AS h
    WHERE h.tenant_id = wanted
      AND NOT EXISTS (SELECT FROM tenancy.shop AS s WHERE s.tenant_id = wanted AND s.erasing)
$$;
