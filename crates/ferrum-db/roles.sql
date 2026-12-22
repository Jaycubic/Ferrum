-- SPDX-License-Identifier: AGPL-3.0-only
-- Run once per PostgreSQL cluster, as an administrator. Safe to run again.
-- Then give each role a password, and make ferrum_owner the owner of Ferrum's
-- database. None of the roles that can log in is a superuser or may bypass row
-- security.
--
--   ferrum_owner   owns every object; used only by commands such as `migrate`
--   ferrum_app     the server
--   ferrum_worker  the background worker
--   ferrum_console the operator's console. It reads the tables about shops and none
--                  of a shop's own
--   ferrum_search  cannot log in. It owns the one function that searches products.
--                  Row security would keep that function from using its indexes, so
--                  this role may bypass it, and may read nothing but the search
--                  table. Only ferrum_owner can act as it, to replace the function.
DO $$
DECLARE
    name text;
BEGIN
    FOREACH name IN ARRAY ARRAY['ferrum_owner', 'ferrum_app', 'ferrum_worker', 'ferrum_console'] LOOP
        IF NOT EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname = name) THEN
            EXECUTE format('CREATE ROLE %I', name);
        END IF;
        EXECUTE format(
            'ALTER ROLE %I LOGIN NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE NOREPLICATION',
            name
        );
    END LOOP;
    IF NOT EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname = 'ferrum_search') THEN
        CREATE ROLE ferrum_search;
    END IF;
    ALTER ROLE ferrum_search
        NOLOGIN NOSUPERUSER BYPASSRLS NOCREATEDB NOCREATEROLE NOREPLICATION;
    GRANT ferrum_search TO ferrum_owner WITH INHERIT FALSE, SET TRUE;
END
$$;
