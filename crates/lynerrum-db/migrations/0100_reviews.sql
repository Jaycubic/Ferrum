-- SPDX-License-Identifier: AGPL-3.0-only
-- What buyers say about products. A shop decides whether a review is shown and must
-- say why not. It cannot change a word or a star of one: the server's role has no
-- right to.
CREATE SCHEMA reviews;
GRANT USAGE ON SCHEMA reviews TO lynerrum_app;

CREATE TABLE reviews.review (
    tenant_id     uuid NOT NULL REFERENCES directory.tenant (id),
    review_id     uuid NOT NULL,
    product_id    uuid NOT NULL,
    customer_id   uuid NOT NULL,
    -- The delivered order that gives the right to a review.
    order_id      uuid NOT NULL,
    rating        smallint NOT NULL CHECK (rating BETWEEN 1 AND 5),
    title         text NOT NULL CHECK (length(title) BETWEEN 1 AND 120),
    body          text NOT NULL CHECK (length(body) BETWEEN 1 AND 4000),
    -- The short form of the buyer's name that is shown.
    sealed_author bytea NOT NULL,
    state         text NOT NULL DEFAULT 'pending'
                  CHECK (state IN ('pending', 'published', 'rejected')),
    reason        text CHECK (reason IN
                      ('off_topic', 'personal_data', 'abusive', 'spam', 'unlawful')),
    reply         text CHECK (length(reply) BETWEEN 1 AND 2000),
    created_at    timestamptz NOT NULL DEFAULT now(),
    decided_at    timestamptz,
    PRIMARY KEY (tenant_id, review_id),
    UNIQUE (tenant_id, product_id, customer_id),
    CONSTRAINT hidden_with_a_reason CHECK ((state = 'rejected') = (reason IS NOT NULL))
);
CREATE INDEX review_shown ON reviews.review (tenant_id, product_id, review_id)
    WHERE state = 'published';
CREATE INDEX review_state ON reviews.review (tenant_id, state, review_id);
CREATE INDEX review_of ON reviews.review (tenant_id, customer_id);

-- Published reviews only.
CREATE TABLE reviews.tally (
    tenant_id  uuid NOT NULL REFERENCES directory.tenant (id),
    product_id uuid NOT NULL,
    count      bigint NOT NULL,
    stars      bigint NOT NULL,
    PRIMARY KEY (tenant_id, product_id),
    CONSTRAINT tally_adds_up CHECK (count >= 0 AND stars BETWEEN count AND count * 5)
);

ALTER TABLE reviews.review ENABLE ROW LEVEL SECURITY;
ALTER TABLE reviews.review FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON reviews.review
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE reviews.tally ENABLE ROW LEVEL SECURITY;
ALTER TABLE reviews.tally FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON reviews.tally
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));

-- DELETE is for a customer who asks to be forgotten.
GRANT SELECT, INSERT, DELETE ON reviews.review TO lynerrum_app;
GRANT UPDATE (state, reason, reply, decided_at) ON reviews.review TO lynerrum_app;
GRANT SELECT, INSERT, UPDATE ON reviews.tally TO lynerrum_app;
