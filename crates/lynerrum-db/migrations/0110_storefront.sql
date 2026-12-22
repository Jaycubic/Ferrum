-- SPDX-License-Identifier: AGPL-3.0-only
-- How a shop looks, where it delivers and which sites may embed it. One row for
-- each shop. The records are typed and checked in `lynerrum-storefront`.
CREATE SCHEMA storefront;
GRANT USAGE ON SCHEMA storefront TO lynerrum_app;

CREATE TABLE storefront.shop (
    tenant_id     uuid NOT NULL REFERENCES directory.tenant (id),
    settings      jsonb CHECK (jsonb_typeof(settings) = 'object'),
    delivery      jsonb CHECK (jsonb_typeof(delivery) = 'object'),
    embed_origins text[] NOT NULL DEFAULT '{}' CHECK (cardinality(embed_origins) <= 20),
    updated_at    timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id)
);

ALTER TABLE storefront.shop ENABLE ROW LEVEL SECURITY;
ALTER TABLE storefront.shop FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON storefront.shop
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));

GRANT SELECT, INSERT, UPDATE ON storefront.shop TO lynerrum_app;
