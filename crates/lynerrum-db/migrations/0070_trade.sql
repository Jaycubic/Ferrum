-- SPDX-License-Identifier: AGPL-3.0-only
-- Businesses that buy at agreed prices and on account, the people who buy for them,
-- and the money they send. What a business owes is not kept here: the ledger of the
-- payments module knows it.
CREATE SCHEMA trade;
GRANT USAGE ON SCHEMA trade TO lynerrum_app, lynerrum_worker;

CREATE TABLE trade.organisation (
    tenant_id       uuid NOT NULL REFERENCES directory.tenant (id),
    organisation_id uuid NOT NULL,
    name            text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 100),
    -- Sealed: the GSTIN of a sole trader holds that person's tax number.
    gstin_sealed    bytea,
    phone_sealed    bytea,
    state           text NOT NULL CHECK (state IN ('pending', 'active', 'suspended')),
    kind            text NOT NULL CHECK (kind IN ('buyer', 'supplier', 'both')),
    -- A contract list of the pricing module.
    price_list_id   uuid,
    currency        text NOT NULL CHECK (currency ~ '^[A-Z]{3}$'),
    credit_limit    bigint NOT NULL DEFAULT 0 CHECK (credit_limit >= 0),
    terms_days      integer NOT NULL DEFAULT 0 CHECK (terms_days BETWEEN 0 AND 365),
    minimum_order   bigint CHECK (minimum_order > 0),
    created_at      timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, organisation_id)
);
CREATE INDEX organisation_state ON trade.organisation (tenant_id, state, organisation_id);

CREATE TABLE trade.member (
    tenant_id       uuid NOT NULL REFERENCES directory.tenant (id),
    member_id       uuid NOT NULL,
    organisation_id uuid NOT NULL,
    customer_id     uuid NOT NULL,
    -- As the organisation wrote them. The person's own profile is not shown to it.
    email_sealed    bytea NOT NULL,
    name_sealed     bytea NOT NULL,
    role            text NOT NULL CHECK (role IN ('buyer', 'approver', 'admin')),
    -- An order above this waits for somebody else's approval. Null is no limit.
    order_limit     bigint CHECK (order_limit >= 0),
    created_at      timestamptz NOT NULL DEFAULT now(),
    -- An admin sets the limits, so one on an admin protects nobody. Without this rule
    -- the only admin could have an order that nobody may approve.
    CONSTRAINT admins_have_no_limit CHECK (role <> 'admin' OR order_limit IS NULL),
    PRIMARY KEY (tenant_id, member_id),
    -- A person buys for one organisation only, so a session says for which.
    UNIQUE (tenant_id, customer_id),
    FOREIGN KEY (tenant_id, organisation_id)
        REFERENCES trade.organisation (tenant_id, organisation_id)
);
CREATE INDEX member_organisation ON trade.member (tenant_id, organisation_id, member_id);

-- Transfers from an organisation, for one order or towards all that it owes. The
-- ledger has the money; here is what the bank called it. Both kinds share one list, so
-- that a transfer recorded as one cannot be recorded again as the other.
CREATE TABLE trade.payment (
    tenant_id       uuid NOT NULL REFERENCES directory.tenant (id),
    payment_id      uuid NOT NULL,
    organisation_id uuid NOT NULL,
    amount          bigint NOT NULL CHECK (amount > 0),
    currency        text NOT NULL CHECK (currency ~ '^[A-Z]{3}$'),
    reference       text NOT NULL CHECK (char_length(reference) BETWEEN 1 AND 100),
    -- The one order that it paid. Null: it counts towards everything, and the ledger
    -- has it under `payment_id`.
    order_id        uuid,
    -- Such as `staff:<id>`.
    recorded_by     text NOT NULL,
    created_at      timestamptz NOT NULL DEFAULT now(),
    -- A mistake is taken back with a second entry in the ledger, and stays here.
    reversed_at            timestamptz,
    reversed_by            text,
    reversal_reason_sealed bytea,
    PRIMARY KEY (tenant_id, payment_id),
    FOREIGN KEY (tenant_id, organisation_id)
        REFERENCES trade.organisation (tenant_id, organisation_id),
    CONSTRAINT reversed_by_somebody_for_a_reason CHECK (
        (reversed_at IS NULL) = (reversed_by IS NULL)
        AND (reversed_at IS NULL) = (reversal_reason_sealed IS NULL)
    ),
    -- Money for an order goes back with a refund.
    CONSTRAINT only_payments_on_account_are_reversed CHECK (
        order_id IS NULL OR reversed_at IS NULL
    )
);
-- The same transfer, typed twice, must not count twice: also not with other spaces or
-- small letters. After a reversal it can be typed again, rightly.
CREATE UNIQUE INDEX payment_reference ON trade.payment
    (tenant_id, organisation_id, upper(regexp_replace(reference, '\s', '', 'g')))
    WHERE reversed_at IS NULL;
CREATE UNIQUE INDEX payment_order ON trade.payment (tenant_id, order_id)
    WHERE order_id IS NOT NULL;
CREATE INDEX payment_newest ON trade.payment (tenant_id, organisation_id, payment_id);

-- A payment never changes, except that it can be marked as reversed, once.
CREATE FUNCTION trade.keep_payment() RETURNS trigger
LANGUAGE plpgsql SET search_path = ''
AS $$
DECLARE
    marks text[] := ARRAY['reversed_at', 'reversed_by', 'reversal_reason_sealed'];
BEGIN
    IF TG_OP = 'UPDATE' THEN
        IF OLD.reversed_at IS NULL AND NEW.reversed_at IS NOT NULL
           AND to_jsonb(NEW) - marks = to_jsonb(OLD) - marks THEN
            RETURN NEW;
        END IF;
    END IF;
    RAISE EXCEPTION 'a recorded payment cannot be changed: reverse it instead';
END
$$;
CREATE TRIGGER keep BEFORE UPDATE OR DELETE ON trade.payment
    FOR EACH ROW EXECUTE FUNCTION trade.keep_payment();
CREATE TRIGGER keep_all BEFORE TRUNCATE ON trade.payment
    FOR EACH STATEMENT EXECUTE FUNCTION trade.keep_payment();

ALTER TABLE trade.organisation ENABLE ROW LEVEL SECURITY;
ALTER TABLE trade.organisation FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON trade.organisation
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));

ALTER TABLE trade.member ENABLE ROW LEVEL SECURITY;
ALTER TABLE trade.member FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON trade.member
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));

ALTER TABLE trade.payment ENABLE ROW LEVEL SECURITY;
ALTER TABLE trade.payment FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON trade.payment
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));

GRANT SELECT, INSERT ON trade.organisation TO lynerrum_app;
GRANT UPDATE (name, gstin_sealed, phone_sealed, state, kind, price_list_id, currency,
              credit_limit, terms_days, minimum_order) ON trade.organisation TO lynerrum_app;
GRANT SELECT, INSERT, DELETE ON trade.member TO lynerrum_app;
GRANT UPDATE (name_sealed, role, order_limit) ON trade.member TO lynerrum_app;
GRANT SELECT, INSERT, UPDATE (reversed_at, reversed_by, reversal_reason_sealed)
    ON trade.payment TO lynerrum_app;
