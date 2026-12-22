-- SPDX-License-Identifier: AGPL-3.0-only
-- Carts, orders, returns and invoices.
CREATE SCHEMA orders;
GRANT USAGE ON SCHEMA orders TO lynerrum_app, lynerrum_worker;

-- Found by the keyed hash of a random token, which only the buyer's cookie holds.
CREATE TABLE orders.cart (
    tenant_id   uuid NOT NULL REFERENCES directory.tenant (id),
    cart_id     uuid NOT NULL,
    token_hash  bytea NOT NULL CHECK (octet_length(token_hash) = 32),
    customer_id uuid,
    coupon      text CHECK (length(coupon) <= 40),
    pincode     text CHECK (pincode ~ '^[1-9][0-9]{5}$'),
    updated_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, cart_id),
    UNIQUE (tenant_id, token_hash),
    -- A customer has one cart, on every device.
    UNIQUE (tenant_id, customer_id)
);
CREATE INDEX cart_old ON orders.cart (tenant_id, updated_at);

CREATE TABLE orders.cart_line (
    tenant_id  uuid NOT NULL REFERENCES directory.tenant (id),
    cart_id    uuid NOT NULL,
    variant_id uuid NOT NULL,
    quantity   integer NOT NULL CHECK (quantity BETWEEN 1 AND 1000000),
    added_at   timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (tenant_id, cart_id, variant_id),
    FOREIGN KEY (tenant_id, cart_id) REFERENCES orders.cart (tenant_id, cart_id) ON DELETE CASCADE
);

-- One order. Prices, tax, names and the seller are as they were when it was placed.
CREATE TABLE orders.head (
    tenant_id         uuid NOT NULL REFERENCES directory.tenant (id),
    order_id          uuid NOT NULL,
    number            text NOT NULL CHECK (length(number) BETWEEN 4 AND 16),
    state             text NOT NULL CHECK (state IN ('awaiting_approval', 'payment_pending', 'paid',
                          'fulfilling', 'completed', 'expired', 'cancelled', 'refunded')),
    payment_state     text NOT NULL CHECK (payment_state IN ('none', 'pending', 'paid', 'failed',
                          'partly_refunded', 'refunded')),
    method            text NOT NULL CHECK (method IN ('test', 'razorpay', 'cod', 'credit')),
    payment_id        uuid NOT NULL,
    currency          text NOT NULL,
    tax_inclusive     boolean NOT NULL,
    subtotal          bigint NOT NULL CHECK (subtotal >= 0),
    discount          bigint NOT NULL CHECK (discount >= 0),
    shipping          bigint NOT NULL CHECK (shipping >= 0),
    shipping_rate_bp  integer NOT NULL,
    shipping_tax      bigint NOT NULL CHECK (shipping_tax >= 0),
    tax               bigint NOT NULL CHECK (tax >= 0),
    total             bigint NOT NULL CHECK (total >= 0),
    refunded          bigint NOT NULL DEFAULT 0,
    steps             jsonb NOT NULL,
    promotion_ids     uuid[] NOT NULL,
    customer_id       uuid,
    organisation_id   uuid,
    organisation_name text,
    po_number         text CHECK (length(po_number) <= 40),
    -- Email, addresses and GSTIN in one sealed object. Null once the buyer is erased.
    buyer             bytea,
    email_index       bytea,
    -- The state it goes to, which decides the kind of GST.
    place_of_supply   text NOT NULL,
    seller            jsonb NOT NULL,
    shop_name         text NOT NULL,
    shop_url          text,
    return_days       integer NOT NULL CHECK (return_days >= 0),
    token_hash        bytea NOT NULL CHECK (octet_length(token_hash) = 32),
    -- For the links in later mails.
    token_sealed      bytea NOT NULL,
    hold_id           uuid,
    placed_at         timestamptz NOT NULL DEFAULT now(),
    -- Until when it can be paid.
    expires_at        timestamptz,
    -- When it became a sale: paid, or accepted on credit or for cash on delivery.
    accepted_at       timestamptz,
    completed_at      timestamptz,
    PRIMARY KEY (tenant_id, order_id),
    UNIQUE (tenant_id, number),
    CONSTRAINT refunds_never_exceed_the_total CHECK (refunded BETWEEN 0 AND total),
    CONSTRAINT waiting_orders_end CHECK (state <> 'payment_pending' OR expires_at IS NOT NULL)
);
CREATE INDEX head_newest ON orders.head (tenant_id, placed_at DESC, order_id DESC);
CREATE INDEX head_state ON orders.head (tenant_id, state, placed_at DESC, order_id DESC);
CREATE INDEX head_customer ON orders.head (tenant_id, customer_id, placed_at DESC);
CREATE INDEX head_organisation ON orders.head (tenant_id, organisation_id, placed_at DESC);
CREATE INDEX head_email ON orders.head (tenant_id, email_index);
CREATE INDEX head_due ON orders.head (tenant_id, expires_at) WHERE state = 'payment_pending';

CREATE TABLE orders.line (
    tenant_id   uuid NOT NULL REFERENCES directory.tenant (id),
    order_id    uuid NOT NULL,
    line_no     integer NOT NULL,
    variant_id  uuid NOT NULL,
    product_id  uuid NOT NULL,
    sku         text NOT NULL,
    title       text NOT NULL,
    hsn         text,
    quantity    integer NOT NULL CHECK (quantity > 0),
    unit        bigint NOT NULL,
    total       bigint NOT NULL CHECK (total >= 0),
    tax_rate_bp integer NOT NULL,
    tax         bigint NOT NULL CHECK (tax >= 0),
    dispatched  integer NOT NULL DEFAULT 0,
    returned    integer NOT NULL DEFAULT 0,
    PRIMARY KEY (tenant_id, order_id, line_no),
    UNIQUE (tenant_id, order_id, variant_id),
    FOREIGN KEY (tenant_id, order_id) REFERENCES orders.head (tenant_id, order_id),
    CONSTRAINT no_more_than_ordered CHECK (dispatched BETWEEN 0 AND quantity),
    CONSTRAINT no_more_than_dispatched CHECK (returned BETWEEN 0 AND dispatched)
);
-- For whoever supplies a product.
CREATE INDEX line_product ON orders.line (tenant_id, product_id, order_id);

-- Which place each unit comes from, and how many went back on sale.
CREATE TABLE orders.allocation (
    tenant_id   uuid NOT NULL REFERENCES directory.tenant (id),
    order_id    uuid NOT NULL,
    variant_id  uuid NOT NULL,
    location_id uuid NOT NULL,
    quantity    integer NOT NULL CHECK (quantity > 0),
    back        integer NOT NULL DEFAULT 0,
    PRIMARY KEY (tenant_id, order_id, variant_id, location_id),
    FOREIGN KEY (tenant_id, order_id) REFERENCES orders.head (tenant_id, order_id),
    CONSTRAINT restocked_once CHECK (back BETWEEN 0 AND quantity)
);

-- What happened, for people to read. Only ever added to; a note can be blanked when
-- a buyer asks to be forgotten.
CREATE TABLE orders.event (
    tenant_id uuid NOT NULL REFERENCES directory.tenant (id),
    event_no  bigint GENERATED ALWAYS AS IDENTITY,
    order_id  uuid NOT NULL,
    at        timestamptz NOT NULL DEFAULT clock_timestamp(),
    kind      text NOT NULL,
    actor     text NOT NULL,
    note      bytea,
    PRIMARY KEY (tenant_id, event_no),
    FOREIGN KEY (tenant_id, order_id) REFERENCES orders.head (tenant_id, order_id)
);
CREATE INDEX event_order ON orders.event (tenant_id, order_id, event_no);

CREATE TABLE orders.shipment (
    tenant_id     uuid NOT NULL REFERENCES directory.tenant (id),
    shipment_id   uuid NOT NULL,
    order_id      uuid NOT NULL,
    carrier       text NOT NULL,
    tracking      text,
    dispatched_at timestamptz NOT NULL DEFAULT now(),
    delivered_at  timestamptz,
    PRIMARY KEY (tenant_id, shipment_id),
    UNIQUE (tenant_id, order_id, shipment_id),
    FOREIGN KEY (tenant_id, order_id) REFERENCES orders.head (tenant_id, order_id)
);

CREATE TABLE orders.shipment_line (
    tenant_id   uuid NOT NULL REFERENCES directory.tenant (id),
    shipment_id uuid NOT NULL,
    variant_id  uuid NOT NULL,
    quantity    integer NOT NULL CHECK (quantity > 0),
    PRIMARY KEY (tenant_id, shipment_id, variant_id),
    FOREIGN KEY (tenant_id, shipment_id) REFERENCES orders.shipment (tenant_id, shipment_id)
);

CREATE TABLE orders.return (
    tenant_id  uuid NOT NULL REFERENCES directory.tenant (id),
    return_id  uuid NOT NULL,
    order_id   uuid NOT NULL,
    state      text NOT NULL
        CHECK (state IN ('requested', 'approved', 'received', 'refunded', 'rejected')),
    reason     bytea,
    refund     bigint CHECK (refund > 0),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, return_id),
    FOREIGN KEY (tenant_id, order_id) REFERENCES orders.head (tenant_id, order_id)
);
CREATE INDEX return_order ON orders.return (tenant_id, order_id);
CREATE INDEX return_state ON orders.return (tenant_id, state, return_id);

CREATE TABLE orders.return_line (
    tenant_id  uuid NOT NULL REFERENCES directory.tenant (id),
    return_id  uuid NOT NULL,
    variant_id uuid NOT NULL,
    quantity   integer NOT NULL CHECK (quantity > 0),
    PRIMARY KEY (tenant_id, return_id, variant_id),
    FOREIGN KEY (tenant_id, return_id) REFERENCES orders.return (tenant_id, return_id)
);

-- Why a refund was asked for. The payments module moves the money.
CREATE TABLE orders.refund (
    tenant_id  uuid NOT NULL REFERENCES directory.tenant (id),
    refund_id  uuid NOT NULL,
    order_id   uuid NOT NULL,
    return_id  uuid,
    amount     bigint NOT NULL CHECK (amount > 0),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, refund_id),
    FOREIGN KEY (tenant_id, order_id) REFERENCES orders.head (tenant_id, order_id),
    FOREIGN KEY (tenant_id, return_id) REFERENCES orders.return (tenant_id, return_id)
);

-- The last number given out in each series and financial year. Whoever issues a
-- document holds this row until the commit, so a number is never lost or used twice.
CREATE TABLE orders.invoice_series (
    tenant_id uuid NOT NULL REFERENCES directory.tenant (id),
    kind      text NOT NULL CHECK (kind IN ('invoice', 'credit_note')),
    year      integer NOT NULL,
    last      bigint NOT NULL CHECK (last > 0),
    PRIMARY KEY (tenant_id, kind, year)
);

-- Tax invoices and credit notes. Nobody may change or delete one.
CREATE TABLE orders.invoice (
    tenant_id       uuid NOT NULL REFERENCES directory.tenant (id),
    invoice_id      uuid NOT NULL,
    order_id        uuid NOT NULL,
    kind            text NOT NULL CHECK (kind IN ('invoice', 'credit_note')),
    -- The first year of the financial year: 2026 for April 2026 to March 2027.
    year            integer NOT NULL,
    seq             bigint NOT NULL CHECK (seq > 0),
    number          text NOT NULL CHECK (length(number) <= 16),
    -- The order, or the refund that a credit note is for.
    source          uuid NOT NULL,
    issued_on       date NOT NULL,
    order_number    text NOT NULL,
    seller          jsonb NOT NULL,
    -- Name, address and GSTIN, sealed. Tax law keeps them, also after an erasure.
    buyer           bytea NOT NULL,
    business        boolean NOT NULL,
    place_of_supply text NOT NULL,
    currency        text NOT NULL,
    taxable         bigint NOT NULL,
    cgst            bigint NOT NULL,
    sgst            bigint NOT NULL,
    igst            bigint NOT NULL,
    total           bigint NOT NULL,
    PRIMARY KEY (tenant_id, invoice_id),
    UNIQUE (tenant_id, number),
    UNIQUE (tenant_id, kind, year, seq),
    UNIQUE (tenant_id, kind, source),
    FOREIGN KEY (tenant_id, order_id) REFERENCES orders.head (tenant_id, order_id),
    CONSTRAINT it_adds_up CHECK (total = taxable + cgst + sgst + igst)
);
CREATE INDEX invoice_order ON orders.invoice (tenant_id, order_id);
CREATE INDEX invoice_day ON orders.invoice (tenant_id, issued_on);

CREATE TABLE orders.invoice_line (
    tenant_id   uuid NOT NULL REFERENCES directory.tenant (id),
    invoice_id  uuid NOT NULL,
    line_no     integer NOT NULL,
    -- Null for delivery.
    variant_id  uuid,
    description text NOT NULL,
    hsn         text,
    quantity    integer NOT NULL CHECK (quantity >= 0),
    rate_bp     integer NOT NULL,
    taxable     bigint NOT NULL CHECK (taxable >= 0),
    cgst        bigint NOT NULL CHECK (cgst >= 0),
    sgst        bigint NOT NULL CHECK (sgst >= 0),
    igst        bigint NOT NULL CHECK (igst >= 0),
    total       bigint NOT NULL,
    PRIMARY KEY (tenant_id, invoice_id, line_no),
    FOREIGN KEY (tenant_id, invoice_id) REFERENCES orders.invoice (tenant_id, invoice_id),
    CONSTRAINT a_line_adds_up CHECK (total = taxable + cgst + sgst + igst)
);

CREATE FUNCTION orders.keep() RETURNS trigger
LANGUAGE plpgsql SET search_path = ''
AS $$
BEGIN
    RAISE EXCEPTION 'an invoice cannot be changed';
END
$$;
CREATE TRIGGER keep BEFORE UPDATE OR DELETE ON orders.invoice
    FOR EACH ROW EXECUTE FUNCTION orders.keep();
CREATE TRIGGER keep BEFORE UPDATE OR DELETE ON orders.invoice_line
    FOR EACH ROW EXECUTE FUNCTION orders.keep();
CREATE TRIGGER keep_all BEFORE TRUNCATE ON orders.invoice
    FOR EACH STATEMENT EXECUTE FUNCTION orders.keep();
CREATE TRIGGER keep_all BEFORE TRUNCATE ON orders.invoice_line
    FOR EACH STATEMENT EXECUTE FUNCTION orders.keep();

ALTER TABLE orders.cart ENABLE ROW LEVEL SECURITY;
ALTER TABLE orders.cart FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON orders.cart
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));

ALTER TABLE orders.cart_line ENABLE ROW LEVEL SECURITY;
ALTER TABLE orders.cart_line FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON orders.cart_line
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));

ALTER TABLE orders.head ENABLE ROW LEVEL SECURITY;
ALTER TABLE orders.head FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON orders.head
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));

ALTER TABLE orders.line ENABLE ROW LEVEL SECURITY;
ALTER TABLE orders.line FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON orders.line
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));

ALTER TABLE orders.allocation ENABLE ROW LEVEL SECURITY;
ALTER TABLE orders.allocation FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON orders.allocation
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));

ALTER TABLE orders.event ENABLE ROW LEVEL SECURITY;
ALTER TABLE orders.event FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON orders.event
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));

ALTER TABLE orders.shipment ENABLE ROW LEVEL SECURITY;
ALTER TABLE orders.shipment FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON orders.shipment
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));

ALTER TABLE orders.shipment_line ENABLE ROW LEVEL SECURITY;
ALTER TABLE orders.shipment_line FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON orders.shipment_line
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));

ALTER TABLE orders.return ENABLE ROW LEVEL SECURITY;
ALTER TABLE orders.return FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON orders.return
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));

ALTER TABLE orders.return_line ENABLE ROW LEVEL SECURITY;
ALTER TABLE orders.return_line FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON orders.return_line
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));

ALTER TABLE orders.refund ENABLE ROW LEVEL SECURITY;
ALTER TABLE orders.refund FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON orders.refund
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));

ALTER TABLE orders.invoice_series ENABLE ROW LEVEL SECURITY;
ALTER TABLE orders.invoice_series FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON orders.invoice_series
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));

ALTER TABLE orders.invoice ENABLE ROW LEVEL SECURITY;
ALTER TABLE orders.invoice FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON orders.invoice
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));

ALTER TABLE orders.invoice_line ENABLE ROW LEVEL SECURITY;
ALTER TABLE orders.invoice_line FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON orders.invoice_line
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));

GRANT SELECT, INSERT, UPDATE, DELETE ON orders.cart, orders.cart_line TO lynerrum_app;
GRANT SELECT, DELETE ON orders.cart TO lynerrum_worker;

GRANT SELECT, INSERT ON orders.head, orders.line, orders.shipment, orders.shipment_line,
    orders.return, orders.return_line TO lynerrum_app;
GRANT SELECT ON orders.head, orders.line, orders.shipment, orders.shipment_line,
    orders.return, orders.return_line TO lynerrum_worker;
-- What was agreed at the sale has no UPDATE for anybody.
GRANT UPDATE (state, payment_state, refunded, hold_id, expires_at, accepted_at, completed_at)
    ON orders.head TO lynerrum_app, lynerrum_worker;
GRANT UPDATE (customer_id, buyer, email_index) ON orders.head TO lynerrum_app;
GRANT UPDATE (dispatched, returned) ON orders.line TO lynerrum_app;
GRANT UPDATE (delivered_at) ON orders.shipment TO lynerrum_app;
GRANT UPDATE (state, refund) ON orders.return TO lynerrum_app, lynerrum_worker;
GRANT UPDATE (reason) ON orders.return TO lynerrum_app;
GRANT SELECT, INSERT, DELETE, UPDATE (back) ON orders.allocation TO lynerrum_app;
GRANT SELECT, INSERT, DELETE ON orders.allocation TO lynerrum_worker;
GRANT SELECT, INSERT ON orders.event TO lynerrum_app, lynerrum_worker;
GRANT UPDATE (note) ON orders.event TO lynerrum_app;
GRANT SELECT, INSERT ON orders.refund TO lynerrum_app;
GRANT SELECT ON orders.refund TO lynerrum_worker;
GRANT SELECT, INSERT, UPDATE (last) ON orders.invoice_series TO lynerrum_app, lynerrum_worker;
GRANT SELECT, INSERT ON orders.invoice, orders.invoice_line TO lynerrum_app, lynerrum_worker;

-- The worker finishes an order whose payment it hears of: it turns held stock into
-- sold stock, and takes stock and a coupon again when the money came late.
GRANT INSERT ON stock.hold, stock.hold_line, stock.unit TO lynerrum_worker;
GRANT DELETE ON stock.unit TO lynerrum_worker;
GRANT SELECT ON stock.location TO lynerrum_worker;
GRANT INSERT ON pricing.redemption TO lynerrum_worker;
