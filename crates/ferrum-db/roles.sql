-- SPDX-License-Identifier: AGPL-3.0-only
-- Run once per PostgreSQL cluster, as an administrator. Safe to run again.
-- Then give each role a password, and make ferrum_owner the owner of Ferrum's
-- database. None of these roles is a superuser or may bypass row security.
--
--   ferrum_owner   owns every object; used only by commands such as `migrate`
--   ferrum_app     the server
--   ferrum_worker  the background worker
DO $$
DECLARE
    name text;
BEGIN
    FOREACH name IN ARRAY ARRAY['ferrum_owner', 'ferrum_app', 'ferrum_worker'] LOOP
        IF NOT EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname = name) THEN
            EXECUTE format('CREATE ROLE %I', name);
        END IF;
        EXECUTE format(
            'ALTER ROLE %I LOGIN NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE NOREPLICATION',
            name
        );
    END LOOP;
END
$$;
