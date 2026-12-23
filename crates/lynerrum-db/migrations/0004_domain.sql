-- SPDX-License-Identifier: AGPL-3.0-only
-- The web addresses of each shop. A shopper has no key, so the address they
-- opened decides which shop they see.
CREATE TABLE directory.domain (
    host       text PRIMARY KEY
               CHECK (host = lower(host) AND host ~ '^[a-z0-9]([a-z0-9.-]{0,251}[a-z0-9])?$'),
    tenant_id  uuid NOT NULL REFERENCES directory.tenant (id),
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX domain_tenant ON directory.domain (tenant_id);

CREATE FUNCTION directory.resolve_domain(name text)
RETURNS uuid
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = ''
AS $$
    SELECT d.tenant_id
    FROM directory.domain AS d
    JOIN directory.tenant AS t ON t.id = d.tenant_id
    WHERE d.host = name AND t.state = 'active'
$$;
REVOKE ALL ON FUNCTION directory.resolve_domain(text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION directory.resolve_domain(text) TO lynerrum_app;
