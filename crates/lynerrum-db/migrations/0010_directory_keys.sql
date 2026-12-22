-- SPDX-License-Identifier: AGPL-3.0-only
-- Shops manage their own keys. The server still cannot read these tables: each
-- function below answers for the tenant of the transaction, and for no other.
ALTER TABLE directory.api_key
    ADD COLUMN label     text NOT NULL DEFAULT '' CHECK (length(label) <= 100),
    ADD COLUMN last_four text NOT NULL DEFAULT '' CHECK (length(last_four) <= 4);
CREATE INDEX api_key_tenant ON directory.api_key (tenant_id, id);

-- A key is useless at another shop's address, so that one shop's page can never
-- act with another shop's key. `host` is empty for an address of no shop.
DROP FUNCTION directory.resolve_key(bytea);
CREATE FUNCTION directory.resolve_key(hash bytea, host text)
RETURNS TABLE (key_id uuid, tenant_id uuid, permissions text[])
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = ''
AS $$
    SELECT k.id, k.tenant_id, k.permissions
    FROM directory.api_key AS k
    JOIN directory.tenant AS t ON t.id = k.tenant_id
    WHERE k.key_hash = resolve_key.hash AND k.revoked_at IS NULL AND t.state = 'active'
      AND NOT EXISTS (
          SELECT FROM directory.domain AS d
          WHERE d.host = resolve_key.host AND d.tenant_id <> k.tenant_id
      )
$$;

CREATE FUNCTION directory.current_tenant()
RETURNS uuid
LANGUAGE sql STABLE SET search_path = ''
AS $$ SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid $$;

CREATE FUNCTION directory.own_keys()
RETURNS TABLE (key_id uuid, label text, permissions text[], last_four text, created_at timestamptz)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = ''
AS $$
    SELECT k.id, k.label, k.permissions, k.last_four, k.created_at
    FROM directory.api_key AS k
    WHERE k.tenant_id = directory.current_tenant() AND k.revoked_at IS NULL
    ORDER BY k.id
$$;

CREATE FUNCTION directory.add_own_key(hash bytea, label text, last_four text, permissions text[])
RETURNS uuid
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path = ''
AS $$
    INSERT INTO directory.api_key (tenant_id, key_hash, label, last_four, permissions)
    VALUES (directory.current_tenant(), add_own_key.hash, add_own_key.label,
            add_own_key.last_four, add_own_key.permissions)
    RETURNING id
$$;

CREATE FUNCTION directory.revoke_own_key(key uuid)
RETURNS boolean
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path = ''
AS $$
    WITH gone AS (
        UPDATE directory.api_key AS k SET revoked_at = now()
        WHERE k.id = revoke_own_key.key AND k.tenant_id = directory.current_tenant()
          AND k.revoked_at IS NULL
        RETURNING 1
    )
    SELECT EXISTS (SELECT FROM gone)
$$;

-- The shop's short name and its addresses, the oldest first.
CREATE FUNCTION directory.own_shop()
RETURNS TABLE (slug text, hosts text[])
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = ''
AS $$
    SELECT t.slug, ARRAY(SELECT d.host FROM directory.domain AS d
                         WHERE d.tenant_id = t.id ORDER BY d.created_at, d.host)
    FROM directory.tenant AS t
    WHERE t.id = directory.current_tenant()
$$;

REVOKE ALL ON FUNCTION directory.resolve_key(bytea, text) FROM PUBLIC;
REVOKE ALL ON FUNCTION directory.current_tenant() FROM PUBLIC;
REVOKE ALL ON FUNCTION directory.own_keys() FROM PUBLIC;
REVOKE ALL ON FUNCTION directory.add_own_key(bytea, text, text, text[]) FROM PUBLIC;
REVOKE ALL ON FUNCTION directory.revoke_own_key(uuid) FROM PUBLIC;
REVOKE ALL ON FUNCTION directory.own_shop() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION directory.resolve_key(bytea, text) TO lynerrum_app;
GRANT EXECUTE ON FUNCTION directory.own_keys() TO lynerrum_app;
GRANT EXECUTE ON FUNCTION directory.add_own_key(bytea, text, text, text[]) TO lynerrum_app;
GRANT EXECUTE ON FUNCTION directory.revoke_own_key(uuid) TO lynerrum_app;
GRANT EXECUTE ON FUNCTION directory.own_shop() TO lynerrum_app, lynerrum_worker;

-- Readiness compares the migrations that ran with those this program knows.
GRANT SELECT (version, success) ON public._sqlx_migrations TO lynerrum_app, lynerrum_worker;
