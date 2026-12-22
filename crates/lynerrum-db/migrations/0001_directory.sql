-- SPDX-License-Identifier: AGPL-3.0-only
-- Credentials must be read before the tenant is known, so these tables have no
-- row security. Instead, no role but the owner can read them: the server and the
-- worker each get one function that answers one question.
CREATE SCHEMA directory;

CREATE TABLE directory.tenant (
    id         uuid PRIMARY KEY DEFAULT uuidv7(),
    slug       text NOT NULL UNIQUE CHECK (slug ~ '^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$'),
    cell       text NOT NULL DEFAULT 'c1',
    state      text NOT NULL DEFAULT 'active' CHECK (state IN ('active', 'suspended')),
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE directory.api_key (
    id          uuid PRIMARY KEY DEFAULT uuidv7(),
    tenant_id   uuid NOT NULL REFERENCES directory.tenant (id),
    -- SHA-256 of the key. The key itself is never stored.
    key_hash    bytea NOT NULL UNIQUE CHECK (octet_length(key_hash) = 32),
    permissions text[] NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    revoked_at  timestamptz
);

CREATE FUNCTION directory.resolve_key(hash bytea)
RETURNS TABLE (tenant_id uuid, permissions text[])
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = ''
AS $$
    SELECT k.tenant_id, k.permissions
    FROM directory.api_key AS k
    JOIN directory.tenant AS t ON t.id = k.tenant_id
    WHERE k.key_hash = hash AND k.revoked_at IS NULL AND t.state = 'active'
$$;

CREATE FUNCTION directory.active_tenants()
RETURNS SETOF uuid
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = ''
AS $$
    SELECT t.id FROM directory.tenant AS t WHERE t.state = 'active'
$$;

REVOKE ALL ON FUNCTION directory.resolve_key(bytea) FROM PUBLIC;
REVOKE ALL ON FUNCTION directory.active_tenants() FROM PUBLIC;

GRANT USAGE ON SCHEMA directory TO lynerrum_app, lynerrum_worker;
GRANT EXECUTE ON FUNCTION directory.resolve_key(bytea) TO lynerrum_app;
GRANT EXECUTE ON FUNCTION directory.active_tenants() TO lynerrum_worker;
