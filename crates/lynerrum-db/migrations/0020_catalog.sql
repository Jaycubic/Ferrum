-- SPDX-License-Identifier: AGPL-3.0-only
-- What a shop sells: products, their variants, categories and pictures.
CREATE SCHEMA catalog;
GRANT USAGE ON SCHEMA catalog TO lynerrum_app;

-- A tree. Only code that holds the tenant's category lock changes parents, so two
-- changes at once cannot close a circle.
CREATE TABLE catalog.category (
    tenant_id uuid NOT NULL REFERENCES directory.tenant (id),
    id        uuid NOT NULL,
    parent_id uuid,
    name      text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 100),
    slug      text NOT NULL CHECK (slug ~ '^[a-z0-9]+(-[a-z0-9]+)*$' AND length(slug) <= 100),
    position  integer NOT NULL DEFAULT 0,
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, slug),
    FOREIGN KEY (tenant_id, parent_id) REFERENCES catalog.category (tenant_id, id),
    CHECK (parent_id <> id)
);
CREATE INDEX category_children ON catalog.category (tenant_id, parent_id);

CREATE TABLE catalog.product (
    tenant_id         uuid NOT NULL REFERENCES directory.tenant (id),
    id                uuid NOT NULL,
    slug              text NOT NULL
                      CHECK (slug ~ '^[a-z0-9]+(-[a-z0-9]+)*$' AND length(slug) <= 100),
    title             text NOT NULL CHECK (char_length(title) BETWEEN 1 AND 200),
    brand             text,
    -- Blocks of plain text, never HTML.
    description       jsonb NOT NULL,
    attributes        jsonb NOT NULL,
    state             text NOT NULL CHECK (state IN ('draft', 'active', 'archived')),
    hsn               text CHECK (hsn ~ '^[0-9]{4,8}$'),
    tax_class         text NOT NULL,
    country_of_origin text,
    maker             text,
    created_at        timestamptz NOT NULL DEFAULT now(),
    updated_at        timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, slug)
);

CREATE TABLE catalog.product_category (
    tenant_id   uuid NOT NULL,
    product_id  uuid NOT NULL,
    category_id uuid NOT NULL,
    position    integer NOT NULL,
    PRIMARY KEY (tenant_id, product_id, category_id),
    FOREIGN KEY (tenant_id, product_id) REFERENCES catalog.product (tenant_id, id),
    FOREIGN KEY (tenant_id, category_id) REFERENCES catalog.category (tenant_id, id)
);
CREATE INDEX product_category_products ON catalog.product_category (tenant_id, category_id);

-- A variant taken off a product is retired, not deleted: stock and old orders
-- still name it. Its SKU becomes free.
CREATE TABLE catalog.variant (
    tenant_id    uuid NOT NULL,
    id           uuid NOT NULL,
    product_id   uuid NOT NULL,
    position     integer NOT NULL,
    sku          text NOT NULL CHECK (char_length(sku) BETWEEN 1 AND 64),
    title        text NOT NULL CHECK (char_length(title) <= 200),
    options      jsonb NOT NULL,
    barcode      text,
    weight_grams integer CHECK (weight_grams >= 0),
    pack_size    integer NOT NULL CHECK (pack_size BETWEEN 1 AND 10000),
    active       boolean NOT NULL,
    retired      boolean NOT NULL DEFAULT false,
    PRIMARY KEY (tenant_id, id),
    FOREIGN KEY (tenant_id, product_id) REFERENCES catalog.product (tenant_id, id)
);
CREATE UNIQUE INDEX variant_sku ON catalog.variant (tenant_id, lower(sku)) WHERE NOT retired;
CREATE INDEX variant_product ON catalog.variant (tenant_id, product_id, position);

-- Pictures, made anew from what was uploaded. They never change.
CREATE TABLE catalog.media (
    tenant_id    uuid NOT NULL REFERENCES directory.tenant (id),
    id           uuid NOT NULL,
    content_type text NOT NULL CHECK (content_type IN ('image/jpeg', 'image/webp')),
    alt          text NOT NULL CHECK (char_length(alt) <= 300),
    -- Of the largest file.
    width        integer NOT NULL CHECK (width > 0),
    height       integer NOT NULL CHECK (height > 0),
    created_at   timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id)
);

CREATE TABLE catalog.media_file (
    tenant_id uuid NOT NULL,
    media_id  uuid NOT NULL,
    width     integer NOT NULL,
    bytes     bytea NOT NULL,
    PRIMARY KEY (tenant_id, media_id, width),
    FOREIGN KEY (tenant_id, media_id) REFERENCES catalog.media (tenant_id, id)
);
-- Pictures are compressed already.
ALTER TABLE catalog.media_file ALTER COLUMN bytes SET STORAGE EXTERNAL;

CREATE TABLE catalog.product_media (
    tenant_id  uuid NOT NULL,
    product_id uuid NOT NULL,
    media_id   uuid NOT NULL,
    position   integer NOT NULL,
    PRIMARY KEY (tenant_id, product_id, media_id),
    FOREIGN KEY (tenant_id, product_id) REFERENCES catalog.product (tenant_id, id),
    FOREIGN KEY (tenant_id, media_id) REFERENCES catalog.media (tenant_id, id)
);

ALTER TABLE catalog.category ENABLE ROW LEVEL SECURITY;
ALTER TABLE catalog.category FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON catalog.category
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE catalog.product ENABLE ROW LEVEL SECURITY;
ALTER TABLE catalog.product FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON catalog.product
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE catalog.product_category ENABLE ROW LEVEL SECURITY;
ALTER TABLE catalog.product_category FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON catalog.product_category
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE catalog.variant ENABLE ROW LEVEL SECURITY;
ALTER TABLE catalog.variant FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON catalog.variant
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE catalog.media ENABLE ROW LEVEL SECURITY;
ALTER TABLE catalog.media FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON catalog.media
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE catalog.media_file ENABLE ROW LEVEL SECURITY;
ALTER TABLE catalog.media_file FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON catalog.media_file
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
ALTER TABLE catalog.product_media ENABLE ROW LEVEL SECURITY;
ALTER TABLE catalog.product_media FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON catalog.product_media
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));

GRANT SELECT, INSERT, UPDATE, DELETE ON catalog.category TO lynerrum_app;
GRANT SELECT, INSERT, UPDATE ON catalog.product, catalog.variant TO lynerrum_app;
GRANT SELECT, INSERT, DELETE ON catalog.product_category, catalog.product_media TO lynerrum_app;
GRANT SELECT, INSERT ON catalog.media, catalog.media_file TO lynerrum_app;
