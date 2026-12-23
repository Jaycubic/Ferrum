-- SPDX-License-Identifier: AGPL-3.0-only
-- What happened in a shop. A business change writes an event in its own
-- transaction. Later the worker numbers the events and seals them in batches; the
-- numbers are given then, not when the event is written, so a transaction that
-- commits late can never leave a hole behind a seal.
CREATE SCHEMA journal;
GRANT USAGE ON SCHEMA journal TO lynerrum_app, lynerrum_worker;

CREATE TABLE journal.seal (
    tenant_id     uuid NOT NULL REFERENCES directory.tenant (id),
    seal_no       bigint NOT NULL CHECK (seal_no > 0),
    first_seq     bigint NOT NULL CHECK (first_seq > 0),
    last_seq      bigint NOT NULL,
    hash          bytea NOT NULL CHECK (octet_length(hash) = 32),
    previous_hash bytea NOT NULL CHECK (octet_length(previous_hash) = 32),
    signature     bytea NOT NULL CHECK (octet_length(signature) = 64),
    sealed_at     timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, seal_no),
    CHECK (last_seq >= first_seq)
);

CREATE TABLE journal.event (
    tenant_id  uuid NOT NULL REFERENCES directory.tenant (id),
    -- The order of writing. Internal: it has holes and is not part of the chain.
    position   bigint GENERATED ALWAYS AS IDENTITY,
    at         timestamptz NOT NULL DEFAULT clock_timestamp(),
    kind       text NOT NULL CHECK (kind ~ '^[a-z_]+\.[a-z_]+$'),
    entity_id  uuid NOT NULL,
    -- Never personal data: ids, amounts, counts and fixed words only.
    data       jsonb NOT NULL CHECK (jsonb_typeof(data) = 'object' AND pg_column_size(data) <= 8192),
    -- Both are given by the worker, once.
    seq        bigint,
    seal_no    bigint,
    PRIMARY KEY (tenant_id, position),
    UNIQUE (tenant_id, seq),
    FOREIGN KEY (tenant_id, seal_no) REFERENCES journal.seal (tenant_id, seal_no),
    CHECK ((seq IS NULL) = (seal_no IS NULL))
);
CREATE INDEX event_unsealed ON journal.event (tenant_id, position) WHERE seq IS NULL;
CREATE INDEX event_entity ON journal.event (tenant_id, entity_id, position);

CREATE FUNCTION journal.keep() RETURNS trigger
LANGUAGE plpgsql SET search_path = ''
AS $$
BEGIN
    IF TG_OP = 'UPDATE' AND TG_TABLE_NAME = 'event' THEN
        IF OLD.seq IS NULL AND NEW.seq IS NOT NULL
           AND (OLD.tenant_id, OLD.position, OLD.at, OLD.kind, OLD.entity_id, OLD.data)
             = (NEW.tenant_id, NEW.position, NEW.at, NEW.kind, NEW.entity_id, NEW.data) THEN
            RETURN NEW;
        END IF;
    END IF;
    RAISE EXCEPTION 'the journal cannot be changed';
END
$$;
CREATE TRIGGER keep BEFORE UPDATE OR DELETE ON journal.event
    FOR EACH ROW EXECUTE FUNCTION journal.keep();
CREATE TRIGGER keep_all BEFORE TRUNCATE ON journal.event
    FOR EACH STATEMENT EXECUTE FUNCTION journal.keep();
CREATE TRIGGER keep BEFORE UPDATE OR DELETE ON journal.seal
    FOR EACH ROW EXECUTE FUNCTION journal.keep();
CREATE TRIGGER keep_all BEFORE TRUNCATE ON journal.seal
    FOR EACH STATEMENT EXECUTE FUNCTION journal.keep();

-- Where a shop wants to hear about events.
CREATE TABLE journal.webhook (
    tenant_id     uuid NOT NULL REFERENCES directory.tenant (id),
    webhook_id    uuid NOT NULL,
    url           text NOT NULL CHECK (length(url) <= 2048),
    events        text[] NOT NULL CHECK (cardinality(events) BETWEEN 1 AND 50),
    active        boolean NOT NULL DEFAULT true,
    secret_sealed bytea NOT NULL,
    last_status   integer,
    -- Failed attempts since the last one that worked.
    failures      integer NOT NULL DEFAULT 0,
    created_at    timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, webhook_id)
);

CREATE TABLE journal.delivery (
    tenant_id   uuid NOT NULL REFERENCES directory.tenant (id),
    delivery_id uuid NOT NULL,
    webhook_id  uuid NOT NULL,
    -- Null for a test, which is not an event.
    position    bigint,
    state       text NOT NULL DEFAULT 'queued' CHECK (state IN ('queued', 'done', 'dead')),
    tries       integer NOT NULL DEFAULT 0,
    next_try_at timestamptz NOT NULL DEFAULT now(),
    last_status integer,
    last_error  text,
    created_at  timestamptz NOT NULL DEFAULT now(),
    ended_at    timestamptz,
    PRIMARY KEY (tenant_id, delivery_id),
    FOREIGN KEY (tenant_id, webhook_id) REFERENCES journal.webhook (tenant_id, webhook_id)
        ON DELETE CASCADE,
    FOREIGN KEY (tenant_id, position) REFERENCES journal.event (tenant_id, position)
);
CREATE INDEX delivery_due ON journal.delivery (tenant_id, next_try_at) WHERE state = 'queued';
CREATE INDEX delivery_log ON journal.delivery (tenant_id, webhook_id, delivery_id);
CREATE INDEX delivery_old ON journal.delivery (tenant_id, ended_at) WHERE state <> 'queued';

ALTER TABLE journal.seal ENABLE ROW LEVEL SECURITY;
ALTER TABLE journal.seal FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON journal.seal
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE journal.event ENABLE ROW LEVEL SECURITY;
ALTER TABLE journal.event FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON journal.event
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE journal.webhook ENABLE ROW LEVEL SECURITY;
ALTER TABLE journal.webhook FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON journal.webhook
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE journal.delivery ENABLE ROW LEVEL SECURITY;
ALTER TABLE journal.delivery FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON journal.delivery
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));

-- Column grants keep the server from writing an event that claims to be sealed.
GRANT SELECT, INSERT (tenant_id, kind, entity_id, data) ON journal.event TO lynerrum_app, lynerrum_worker;
GRANT UPDATE (seq, seal_no) ON journal.event TO lynerrum_worker;
GRANT SELECT ON journal.seal TO lynerrum_app, lynerrum_worker;
GRANT INSERT ON journal.seal TO lynerrum_worker;
GRANT SELECT, INSERT, DELETE ON journal.webhook TO lynerrum_app;
GRANT UPDATE (url, events, active, failures) ON journal.webhook TO lynerrum_app;
GRANT SELECT ON journal.webhook TO lynerrum_worker;
GRANT UPDATE (last_status, failures) ON journal.webhook TO lynerrum_worker;
GRANT SELECT, INSERT ON journal.delivery TO lynerrum_app;
GRANT SELECT, INSERT, DELETE ON journal.delivery TO lynerrum_worker;
GRANT UPDATE (state, tries, next_try_at, last_status, last_error, ended_at) ON journal.delivery TO lynerrum_worker;
