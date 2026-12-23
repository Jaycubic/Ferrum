-- SPDX-License-Identifier: AGPL-3.0-only
-- Money: what is owed, what was paid, what was given back, and a ledger of it all.
CREATE SCHEMA payments;
GRANT USAGE ON SCHEMA payments TO lynerrum_app, lynerrum_worker;

-- A gateway's messages come without a login, so the address they are sent to names
-- the tenant. That names a tenant and nothing more: the message must still carry
-- the right signature. Only tenants that have set up a gateway are listed.
CREATE TABLE directory.payment_hook (
    tenant_id  uuid PRIMARY KEY REFERENCES directory.tenant (id),
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE FUNCTION directory.resolve_payment_hook(wanted uuid)
RETURNS uuid
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = ''
AS $$
    SELECT h.tenant_id
    FROM directory.payment_hook AS h
    WHERE h.tenant_id = wanted
$$;

-- For the tenant of the transaction only. There is no way to close it again,
-- because messages about earlier payments may still come.
CREATE FUNCTION directory.open_payment_hook()
RETURNS void
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path = ''
AS $$
    INSERT INTO directory.payment_hook (tenant_id)
    VALUES (NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid)
    ON CONFLICT DO NOTHING
$$;
REVOKE ALL ON FUNCTION directory.resolve_payment_hook(uuid) FROM PUBLIC;
REVOKE ALL ON FUNCTION directory.open_payment_hook() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION directory.resolve_payment_hook(uuid) TO lynerrum_app;
GRANT EXECUTE ON FUNCTION directory.open_payment_hook() TO lynerrum_app;

-- The ways to pay that a shop offers.
CREATE TABLE payments.gateway (
    tenant_id          uuid NOT NULL REFERENCES directory.tenant (id),
    method             text NOT NULL CHECK (method IN ('test', 'razorpay', 'cod', 'credit')),
    enabled            boolean NOT NULL,
    key_id             text,
    secret_sealed      bytea,
    hook_secret_sealed bytea,
    updated_at         timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, method),
    CONSTRAINT keys_are_complete CHECK (
        CASE WHEN method = 'razorpay' THEN
            key_id IS NOT NULL AND secret_sealed IS NOT NULL AND hook_secret_sealed IS NOT NULL
        ELSE key_id IS NULL AND secret_sealed IS NULL AND hook_secret_sealed IS NULL END
    )
);

-- What one order owes. Every change to an order's money locks this row first.
CREATE TABLE payments.bill (
    tenant_id  uuid NOT NULL REFERENCES directory.tenant (id),
    order_id   uuid NOT NULL,
    -- The organisation that buys, if one does.
    party      uuid,
    amount     bigint NOT NULL CHECK (amount > 0),
    currency   text NOT NULL,
    -- The one payment that settled it.
    paid_by    uuid,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, order_id)
);

CREATE TABLE payments.attempt (
    tenant_id          uuid NOT NULL REFERENCES directory.tenant (id),
    payment_id         uuid NOT NULL,
    order_id           uuid NOT NULL,
    method             text NOT NULL CHECK (method IN ('test', 'razorpay', 'cod', 'credit')),
    state              text NOT NULL
        CHECK (state IN ('starting', 'pending', 'paid', 'failed', 'abandoned', 'stuck')),
    amount             bigint NOT NULL CHECK (amount > 0),
    currency           text NOT NULL,
    gateway_order_id   text,
    gateway_payment_id text,
    -- The gateway's own word for the last failure.
    failure            text,
    -- Refunds asked for and not refused; `refunded` is the part that is done.
    refund_total       bigint NOT NULL DEFAULT 0,
    refunded           bigint NOT NULL DEFAULT 0,
    -- What the buyer's bank took back in lost disputes. It cannot be refunded again.
    charged_back       bigint NOT NULL DEFAULT 0,
    created_at         timestamptz NOT NULL DEFAULT now(),
    settled_at         timestamptz,
    checks             integer NOT NULL DEFAULT 0,
    next_check_at      timestamptz,
    PRIMARY KEY (tenant_id, payment_id),
    FOREIGN KEY (tenant_id, order_id) REFERENCES payments.bill (tenant_id, order_id),
    UNIQUE (tenant_id, gateway_order_id),
    UNIQUE (tenant_id, gateway_payment_id),
    CONSTRAINT never_refund_more_than_paid CHECK (
        refunded >= 0 AND refunded <= refund_total AND refund_total <= amount
        AND (refund_total = 0 OR state = 'paid')
    ),
    CONSTRAINT never_charge_back_more_than_paid CHECK (charged_back BETWEEN 0 AND amount)
);
-- A buyer cannot be asked for the same money in two places at once.
CREATE UNIQUE INDEX attempt_open ON payments.attempt (tenant_id, order_id)
    WHERE state IN ('starting', 'pending');
CREATE INDEX attempt_order ON payments.attempt (tenant_id, order_id, payment_id);
CREATE INDEX attempt_check ON payments.attempt (tenant_id, next_check_at)
    WHERE next_check_at IS NOT NULL;

CREATE TABLE payments.refund (
    tenant_id         uuid NOT NULL REFERENCES directory.tenant (id),
    refund_id         uuid NOT NULL,
    payment_id        uuid NOT NULL,
    amount            bigint NOT NULL CHECK (amount > 0),
    -- `sent` means that the gateway has accepted it but not finished.
    state             text NOT NULL CHECK (state IN ('queued', 'sent', 'done', 'failed')),
    gateway_refund_id text,
    failure           text,
    tries             integer NOT NULL DEFAULT 0,
    refusals          integer NOT NULL DEFAULT 0,
    next_try_at       timestamptz NOT NULL DEFAULT now(),
    created_at        timestamptz NOT NULL DEFAULT now(),
    ended_at          timestamptz,
    PRIMARY KEY (tenant_id, refund_id),
    FOREIGN KEY (tenant_id, payment_id) REFERENCES payments.attempt (tenant_id, payment_id),
    UNIQUE (tenant_id, gateway_refund_id)
);
CREATE INDEX refund_due ON payments.refund (tenant_id, next_try_at)
    WHERE state IN ('queued', 'sent');
CREATE INDEX refund_refused ON payments.refund (tenant_id, payment_id) WHERE state = 'failed';
CREATE INDEX refund_payment ON payments.refund (tenant_id, payment_id, refund_id);

-- News for the module that owns orders. A row is handled in the transaction that
-- changes the order.
CREATE TABLE payments.outcome (
    tenant_id   uuid NOT NULL REFERENCES directory.tenant (id),
    outcome_no  bigint GENERATED ALWAYS AS IDENTITY,
    order_id    uuid NOT NULL,
    payment_id  uuid NOT NULL,
    kind        text NOT NULL CHECK (kind IN
        ('paid', 'failed', 'stuck', 'refunded', 'refund_failed', 'charged_back')),
    refund_id   uuid,
    amount      bigint NOT NULL,
    -- Everything refunded so far, for `refunded`.
    total       bigint NOT NULL DEFAULT 0,
    created_at  timestamptz NOT NULL DEFAULT now(),
    handled_at  timestamptz,
    tries       integer NOT NULL DEFAULT 0,
    next_try_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, outcome_no),
    FOREIGN KEY (tenant_id, payment_id) REFERENCES payments.attempt (tenant_id, payment_id)
);
CREATE INDEX outcome_waiting ON payments.outcome (tenant_id, order_id, outcome_no)
    WHERE handled_at IS NULL;

-- Messages from the gateway that were acted on. Only a hash of the body is kept,
-- because the body has the buyer's contact details.
CREATE TABLE payments.hook_event (
    tenant_id   uuid NOT NULL REFERENCES directory.tenant (id),
    event_id    text NOT NULL,
    body_hash   bytea NOT NULL CHECK (octet_length(body_hash) = 32),
    received_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, event_id),
    UNIQUE (tenant_id, body_hash)
);
CREATE INDEX hook_event_age ON payments.hook_event (tenant_id, received_at);

-- Where the gateway and Lynerrum disagree. A person must look at each.
CREATE TABLE payments.difference (
    tenant_id  uuid NOT NULL REFERENCES directory.tenant (id),
    payment_id uuid NOT NULL,
    kind       text NOT NULL CHECK (kind IN
        ('amount', 'currency', 'stuck', 'refunded_elsewhere', 'refund')),
    -- What the gateway said, in minor units, where that is the difference.
    seen       bigint,
    times      integer NOT NULL DEFAULT 1,
    first_at   timestamptz NOT NULL DEFAULT now(),
    last_at    timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, payment_id, kind),
    FOREIGN KEY (tenant_id, payment_id) REFERENCES payments.attempt (tenant_id, payment_id)
);

-- The ledger. An entry is one thing that happened; its postings are the accounts it
-- touched. Debits are positive, credits negative, and they add up to nothing.
CREATE TABLE payments.entry (
    tenant_id uuid NOT NULL REFERENCES directory.tenant (id),
    entry_id  uuid NOT NULL,
    kind      text NOT NULL CHECK (kind IN
        ('sale', 'sale_returned', 'payment', 'refund', 'credit_payment',
         'credit_payment_reversed', 'charge_back')),
    -- What caused it. The same cause is written down once.
    source_id uuid NOT NULL,
    order_id  uuid,
    currency  text NOT NULL,
    at        timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, entry_id),
    UNIQUE (tenant_id, kind, source_id)
);
CREATE TABLE payments.posting (
    tenant_id uuid NOT NULL,
    entry_id  uuid NOT NULL,
    line_no   integer NOT NULL,
    account   text NOT NULL CHECK (account IN
        ('gateway', 'cash', 'receivable', 'sales', 'shipping', 'tax', 'returns', 'chargebacks')),
    -- Who owes, for `receivable`.
    party     uuid,
    amount    bigint NOT NULL CHECK (amount <> 0),
    PRIMARY KEY (tenant_id, entry_id, line_no),
    FOREIGN KEY (tenant_id, entry_id) REFERENCES payments.entry (tenant_id, entry_id)
);
CREATE INDEX entry_order ON payments.entry (tenant_id, order_id, at);
CREATE INDEX posting_account ON payments.posting (tenant_id, account) INCLUDE (amount);
CREATE INDEX posting_party ON payments.posting (tenant_id, party) WHERE party IS NOT NULL;

-- The only way to write to the ledger. It returns false, and writes nothing, if
-- this cause is already written down. It runs as the owner, whom row security binds
-- too, so it can write only for the tenant of the transaction.
CREATE FUNCTION payments.post(
    entry_kind text, source uuid, about_order uuid, code text,
    accounts text[], parties uuid[], amounts bigint[]
) RETURNS boolean
LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = ''
AS $$
DECLARE
    tenant uuid := NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid;
    entry uuid := uuidv7();
BEGIN
    IF cardinality(accounts) < 2
       OR cardinality(accounts) <> cardinality(amounts)
       OR cardinality(accounts) <> cardinality(parties)
       OR (SELECT sum(a) FROM unnest(amounts) AS a) IS DISTINCT FROM 0 THEN
        RAISE EXCEPTION 'the entry does not add up' USING ERRCODE = 'check_violation';
    END IF;
    INSERT INTO payments.entry (tenant_id, entry_id, kind, source_id, order_id, currency)
    VALUES (tenant, entry, entry_kind, source, about_order, code)
    ON CONFLICT (tenant_id, kind, source_id) DO NOTHING;
    IF NOT FOUND THEN
        RETURN false;
    END IF;
    INSERT INTO payments.posting (tenant_id, entry_id, line_no, account, party, amount)
    SELECT tenant, entry, l.line_no, l.account, l.party, l.amount
    FROM unnest(accounts, parties, amounts) WITH ORDINALITY AS l (account, party, amount, line_no);
    RETURN true;
END
$$;
REVOKE ALL ON FUNCTION payments.post(text, uuid, uuid, text, text[], uuid[], bigint[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION payments.post(text, uuid, uuid, text, text[], uuid[], bigint[])
    TO lynerrum_app, lynerrum_worker;

CREATE FUNCTION payments.keep() RETURNS trigger
LANGUAGE plpgsql SET search_path = ''
AS $$
BEGIN
    RAISE EXCEPTION 'the ledger cannot be changed: post a new entry instead';
END
$$;
CREATE TRIGGER keep BEFORE UPDATE OR DELETE ON payments.entry
    FOR EACH ROW EXECUTE FUNCTION payments.keep();
CREATE TRIGGER keep_all BEFORE TRUNCATE ON payments.entry
    FOR EACH STATEMENT EXECUTE FUNCTION payments.keep();
CREATE TRIGGER keep BEFORE UPDATE OR DELETE ON payments.posting
    FOR EACH ROW EXECUTE FUNCTION payments.keep();
CREATE TRIGGER keep_all BEFORE TRUNCATE ON payments.posting
    FOR EACH STATEMENT EXECUTE FUNCTION payments.keep();

ALTER TABLE payments.gateway ENABLE ROW LEVEL SECURITY;
ALTER TABLE payments.gateway FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON payments.gateway
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE payments.bill ENABLE ROW LEVEL SECURITY;
ALTER TABLE payments.bill FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON payments.bill
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE payments.attempt ENABLE ROW LEVEL SECURITY;
ALTER TABLE payments.attempt FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON payments.attempt
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE payments.refund ENABLE ROW LEVEL SECURITY;
ALTER TABLE payments.refund FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON payments.refund
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE payments.outcome ENABLE ROW LEVEL SECURITY;
ALTER TABLE payments.outcome FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON payments.outcome
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE payments.hook_event ENABLE ROW LEVEL SECURITY;
ALTER TABLE payments.hook_event FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON payments.hook_event
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE payments.difference ENABLE ROW LEVEL SECURITY;
ALTER TABLE payments.difference FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON payments.difference
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE payments.entry ENABLE ROW LEVEL SECURITY;
ALTER TABLE payments.entry FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON payments.entry
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE payments.posting ENABLE ROW LEVEL SECURITY;
ALTER TABLE payments.posting FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON payments.posting
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));

GRANT SELECT, INSERT, UPDATE ON payments.gateway TO lynerrum_app;
GRANT SELECT ON payments.gateway TO lynerrum_worker;
GRANT SELECT, INSERT ON payments.bill TO lynerrum_app;
GRANT SELECT ON payments.bill TO lynerrum_worker;
GRANT UPDATE (paid_by) ON payments.bill TO lynerrum_app, lynerrum_worker;
GRANT SELECT, INSERT ON payments.attempt, payments.refund, payments.outcome, payments.difference
    TO lynerrum_app, lynerrum_worker;
GRANT UPDATE (state, gateway_order_id, gateway_payment_id, failure, refund_total, refunded,
              charged_back, settled_at, checks, next_check_at)
    ON payments.attempt TO lynerrum_app, lynerrum_worker;
GRANT UPDATE (state, gateway_refund_id, failure, tries, refusals, next_try_at, ended_at)
    ON payments.refund TO lynerrum_app, lynerrum_worker;
GRANT UPDATE (handled_at, tries, next_try_at) ON payments.outcome TO lynerrum_app, lynerrum_worker;
GRANT UPDATE (seen, times, last_at) ON payments.difference TO lynerrum_app, lynerrum_worker;
GRANT SELECT, INSERT ON payments.hook_event TO lynerrum_app;
GRANT SELECT, DELETE ON payments.hook_event TO lynerrum_worker;
GRANT SELECT ON payments.entry, payments.posting TO lynerrum_app, lynerrum_worker;
