-- SPDX-License-Identifier: AGPL-3.0-only
-- Run once per PostgreSQL cluster, as an administrator. Safe to run again.
-- Row security binds even ferrum_owner, so a copy made as the owner would be
-- refused. This role reads everything, past row security, and changes nothing.
-- Its password is as valuable as all the data: only the backup may have it.
DO $$
BEGIN
    IF NOT EXISTS (SELECT FROM pg_catalog.pg_roles WHERE rolname = 'ferrum_backup') THEN
        CREATE ROLE ferrum_backup;
    END IF;
    ALTER ROLE ferrum_backup
        LOGIN NOSUPERUSER BYPASSRLS NOCREATEDB NOCREATEROLE NOREPLICATION CONNECTION LIMIT 2;
    ALTER ROLE ferrum_backup SET default_transaction_read_only = on;
    GRANT pg_read_all_data TO ferrum_backup;
END
$$;
