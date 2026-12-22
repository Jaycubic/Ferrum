-- SPDX-License-Identifier: AGPL-3.0-only
-- Run once per PostgreSQL cluster, as an administrator. Safe to run again.
-- Then give each role a password, and make lynerrum_owner the owner of Lynerrum's
-- database. None of the roles that can log in is a superuser or may bypass row
-- security.
--
--   lynerrum_owner   owns every object; used only by commands such as `migrate`
--   lynerrum_app     the server
--   lynerrum_worker  the background worker
--   lynerrum_console the operator's console. It reads the tables about shops and none
--                  of a shop's own
--   lynerrum_search  cannot log in. It owns the one function that searches products.
--                  Row security would keep that function from using its indexes, so
--                  this role may bypass it, and may read nothing but the search
--                  table. Only lynerrum_owner can act as it, to replace the function.
DO $$
DECLARE
    name text;
BEGIN
    FOREACH name IN ARRAY ARRAY['lynerrum_owner', 'lynerrum_app', 'lynerrum_worker', 'lynerrum_console'] LOOP
        IF NOT EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname = name) THEN
            EXECUTE format('CREATE ROLE %I', name);
        END IF;
        EXECUTE format(
            'ALTER ROLE %I LOGIN NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE NOREPLICATION',
            name
        );
    END LOOP;
    IF NOT EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname = 'lynerrum_search') THEN
        CREATE ROLE lynerrum_search;
    END IF;
    ALTER ROLE lynerrum_search
        NOLOGIN NOSUPERUSER BYPASSRLS NOCREATEDB NOCREATEROLE NOREPLICATION;
    GRANT lynerrum_search TO lynerrum_owner WITH INHERIT FALSE, SET TRUE;
END
$$;
