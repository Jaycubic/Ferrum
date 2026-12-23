-- SPDX-License-Identifier: AGPL-3.0-only
-- What things cost, what they cost before, and who gets a discount.
CREATE SCHEMA pricing;
GRANT USAGE ON SCHEMA pricing TO lynerrum_app;

CREATE TABLE pricing.price_list (
    tenant_id     uuid NOT NULL REFERENCES directory.tenant (id),
    id            uuid NOT NULL,
    name          text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 100),
    currency      text NOT NULL CHECK (currency ~ '^[A-Z]{3}$'),
    kind          text NOT NULL CHECK (kind IN ('base', 'contract')),
    tax_inclusive boolean NOT NULL,
    active        boolean NOT NULL,
    created_at    timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    -- The base list is what everybody pays, so it cannot be switched off.
    CHECK (kind = 'contract' OR active)
);
CREATE UNIQUE INDEX price_list_one_base ON pricing.price_list (tenant_id) WHERE kind = 'base';

-- The present prices. Every unit costs the price of the highest tier reached.
CREATE TABLE pricing.price (
    tenant_id     uuid NOT NULL,
    price_list_id uuid NOT NULL,
    variant_id    uuid NOT NULL,
    min_quantity  integer NOT NULL CHECK (min_quantity BETWEEN 1 AND 1000000),
    unit          bigint NOT NULL CHECK (unit > 0),
    PRIMARY KEY (tenant_id, price_list_id, variant_id, min_quantity),
    FOREIGN KEY (tenant_id, price_list_id) REFERENCES pricing.price_list (tenant_id, id)
);
CREATE INDEX price_variant ON pricing.price (tenant_id, variant_id);

-- Every price for one unit that ever applied, and when it began. A null price means
-- that it was no longer for sale. Only the trigger below writes here.
CREATE TABLE pricing.price_history (
    tenant_id     uuid NOT NULL,
    price_list_id uuid NOT NULL,
    variant_id    uuid NOT NULL,
    seq           bigint GENERATED ALWAYS AS IDENTITY,
    at            timestamptz NOT NULL,
    unit          bigint,
    PRIMARY KEY (tenant_id, price_list_id, variant_id, seq),
    FOREIGN KEY (tenant_id, price_list_id) REFERENCES pricing.price_list (tenant_id, id)
);

CREATE FUNCTION pricing.record_price() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = ''
AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        IF OLD.min_quantity = 1 THEN
            INSERT INTO pricing.price_history (tenant_id, price_list_id, variant_id, at, unit)
            VALUES (OLD.tenant_id, OLD.price_list_id, OLD.variant_id, clock_timestamp(), NULL);
        END IF;
    ELSIF NEW.min_quantity = 1 AND (TG_OP = 'INSERT' OR NEW.unit <> OLD.unit) THEN
        INSERT INTO pricing.price_history (tenant_id, price_list_id, variant_id, at, unit)
        VALUES (NEW.tenant_id, NEW.price_list_id, NEW.variant_id, clock_timestamp(), NEW.unit);
    END IF;
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION pricing.record_price() FROM PUBLIC;
CREATE TRIGGER record_price AFTER INSERT OR UPDATE OR DELETE ON pricing.price
    FOR EACH ROW EXECUTE FUNCTION pricing.record_price();

-- A price can move to no other product, list or quantity, which would hide it from
-- the history.
GRANT SELECT, INSERT, DELETE, UPDATE (unit) ON pricing.price TO lynerrum_app;

-- Missing grants stop the server. This stops the owner and administrators too.
CREATE FUNCTION pricing.refuse_change() RETURNS trigger
LANGUAGE plpgsql SET search_path = ''
AS $$
BEGIN
    RAISE EXCEPTION 'price history cannot be changed' USING ERRCODE = 'restrict_violation';
END
$$;
CREATE TRIGGER keep_history BEFORE UPDATE OR DELETE ON pricing.price_history
    FOR EACH ROW EXECUTE FUNCTION pricing.refuse_change();
CREATE TRIGGER keep_all_history BEFORE TRUNCATE ON pricing.price_history
    FOR EACH STATEMENT EXECUTE FUNCTION pricing.refuse_change();

-- With a code it is a coupon; without one it applies by itself.
CREATE TABLE pricing.promotion (
    tenant_id    uuid NOT NULL REFERENCES directory.tenant (id),
    id           uuid NOT NULL,
    name         text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 100),
    code         text CHECK (code ~ '^[A-Z0-9-]{3,32}$'),
    kind         text NOT NULL CHECK (kind IN ('percent', 'amount')),
    percent_bp   integer CHECK (percent_bp BETWEEN 1 AND 10000),
    amount       bigint CHECK (amount > 0),
    min_total    bigint CHECK (min_total >= 0),
    category_ids uuid[] NOT NULL,
    product_ids  uuid[] NOT NULL,
    starts_at    timestamptz NOT NULL,
    ends_at      timestamptz,
    max_uses     bigint CHECK (max_uses > 0),
    uses         bigint NOT NULL DEFAULT 0,
    active       boolean NOT NULL,
    -- When it was switched on. It ran from this moment or from `starts_at`, whichever
    -- is later, until `ends_at`, and that is never changed afterwards: a product that
    -- was on offer has no honest "lowest price" for those days.
    activated_at timestamptz,
    created_at   timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    CHECK (NOT active OR activated_at IS NOT NULL),
    CHECK ((kind = 'percent') = (percent_bp IS NOT NULL) AND (kind = 'amount') = (amount IS NOT NULL)),
    CHECK (ends_at >= starts_at),
    CONSTRAINT promotion_within_limit CHECK (uses >= 0 AND (max_uses IS NULL OR uses <= max_uses))
);
CREATE UNIQUE INDEX promotion_code ON pricing.promotion (tenant_id, code) WHERE code IS NOT NULL;
CREATE INDEX promotion_automatic ON pricing.promotion (tenant_id, starts_at) WHERE code IS NULL;

-- Which orders used which promotion, so that an order counts once.
CREATE TABLE pricing.redemption (
    tenant_id    uuid NOT NULL,
    order_id     uuid NOT NULL,
    promotion_id uuid NOT NULL,
    at           timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, order_id, promotion_id),
    FOREIGN KEY (tenant_id, promotion_id) REFERENCES pricing.promotion (tenant_id, id)
);
CREATE INDEX redemption_promotion ON pricing.redemption (tenant_id, promotion_id);

ALTER TABLE pricing.price_list ENABLE ROW LEVEL SECURITY;
ALTER TABLE pricing.price_list FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON pricing.price_list
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE pricing.price ENABLE ROW LEVEL SECURITY;
ALTER TABLE pricing.price FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON pricing.price
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE pricing.price_history ENABLE ROW LEVEL SECURITY;
ALTER TABLE pricing.price_history FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON pricing.price_history
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE pricing.promotion ENABLE ROW LEVEL SECURITY;
ALTER TABLE pricing.promotion FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON pricing.promotion
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE pricing.redemption ENABLE ROW LEVEL SECURITY;
ALTER TABLE pricing.redemption FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON pricing.redemption
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));

GRANT SELECT, INSERT, UPDATE ON pricing.price_list, pricing.promotion TO lynerrum_app;
GRANT SELECT ON pricing.price_history TO lynerrum_app;
GRANT SELECT, INSERT, DELETE ON pricing.redemption TO lynerrum_app;
-- The worker gives a use back when an order lapses.
GRANT USAGE ON SCHEMA pricing TO lynerrum_worker;
GRANT SELECT, UPDATE (uses) ON pricing.promotion TO lynerrum_worker;
GRANT SELECT, DELETE ON pricing.redemption TO lynerrum_worker;
