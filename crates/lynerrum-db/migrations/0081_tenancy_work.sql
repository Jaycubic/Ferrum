-- SPDX-License-Identifier: AGPL-3.0-only
-- What the server and the worker may do in `tenancy`. Each function answers for the
-- tenant of the transaction, and for no other.
GRANT EXECUTE ON FUNCTION directory.current_tenant() TO lynerrum_worker;

-- --------------------------------------------------------------------- limits

-- Asks whether the plan has room for `more` of something. For products and staff the
-- answer is exact, also under parallel requests, because yes counts them at once and
-- keeps the row until the transaction ends. For orders, files and requests it is as
-- old as the last count, so that no buyer waits for another.
CREATE FUNCTION tenancy.take(what text, more bigint)
RETURNS boolean
LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = ''
AS $$
DECLARE
    own  uuid := directory.current_tenant();
    most bigint;
    used bigint;
BEGIN
    SELECT CASE what WHEN 'products' THEN p.products WHEN 'staff' THEN p.staff
                     WHEN 'orders' THEN p.orders_per_month WHEN 'storage' THEN p.storage_bytes END,
           CASE what WHEN 'orders' THEN u.orders_30_days WHEN 'storage' THEN u.storage_bytes END
    INTO most, used
    FROM tenancy.shop AS s
    JOIN tenancy.plan AS p ON p.code = s.plan
    JOIN tenancy.usage AS u ON u.tenant_id = s.tenant_id
    WHERE s.tenant_id = own;
    IF most IS NULL OR more <= 0 THEN
        RETURN true;
    END IF;
    IF what = 'products' THEN
        UPDATE tenancy.usage SET products = products + more
        WHERE tenant_id = own AND products + more <= most;
        RETURN FOUND;
    ELSIF what = 'staff' THEN
        UPDATE tenancy.usage SET staff = staff + more
        WHERE tenant_id = own AND staff + more <= most;
        RETURN FOUND;
    END IF;
    RETURN used + more <= most;
END
$$;

-- Adds requests with a key, and answers of 500 and above. False once the requests of
-- the day are used up.
CREATE FUNCTION tenancy.count_requests(requests bigint, errors bigint)
RETURNS boolean
LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = ''
AS $$
DECLARE
    own   uuid := directory.current_tenant();
    today bigint;
BEGIN
    INSERT INTO tenancy.request_count AS c (tenant_id, day, count)
    VALUES (own, current_date, requests)
    ON CONFLICT (tenant_id, day) DO UPDATE SET count = c.count + EXCLUDED.count
    RETURNING c.count INTO today;
    IF errors > 0 THEN
        INSERT INTO tenancy.failure AS f (tenant_id, day, job, count)
        VALUES (own, current_date, 'http', errors)
        ON CONFLICT (tenant_id, day, job)
        DO UPDATE SET count = f.count + EXCLUDED.count, last_at = now();
    END IF;
    RETURN (SELECT p.api_requests_per_day IS NULL OR today < p.api_requests_per_day
            FROM tenancy.shop AS s JOIN tenancy.plan AS p ON p.code = s.plan
            WHERE s.tenant_id = own);
END
$$;

-- The worker locks before it counts, so a product that is being added is either in
-- both numbers or in neither. False if the last count is still good.
CREATE FUNCTION tenancy.lock_usage()
RETURNS boolean
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path = ''
AS $$
    SELECT counted_at IS NULL OR counted_at < now() - interval '5 minutes'
    FROM tenancy.usage WHERE tenant_id = directory.current_tenant() FOR UPDATE
$$;

CREATE FUNCTION tenancy.set_usage(
    products bigint, staff bigint, orders bigint, storage bigint,
    events bigint, webhooks bigint, mails bigint
)
RETURNS void
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path = ''
AS $$
    UPDATE tenancy.usage AS u
    SET products = set_usage.products, staff = set_usage.staff, orders_30_days = set_usage.orders,
        storage_bytes = set_usage.storage, events = set_usage.events,
        webhooks = set_usage.webhooks, mails = set_usage.mails, counted_at = now()
    WHERE u.tenant_id = directory.current_tenant()
$$;

CREATE FUNCTION tenancy.note_failure(job text)
RETURNS void
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path = ''
AS $$
    INSERT INTO tenancy.failure AS f (tenant_id, day, job, count)
    SELECT s.tenant_id, current_date, note_failure.job, 1 FROM tenancy.shop AS s
    WHERE s.tenant_id = directory.current_tenant()
    ON CONFLICT (tenant_id, day, job) DO UPDATE SET count = f.count + 1, last_at = now()
$$;

-- For no tenant: the worker says that it lives, and old counts go.
CREATE FUNCTION tenancy.beat(round_ms bigint, jobs_done bigint, tenants_failed bigint)
RETURNS void
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path = ''
AS $$
    DELETE FROM tenancy.failure WHERE day < current_date - 30;
    DELETE FROM tenancy.request_count WHERE day < current_date - 400;
    DELETE FROM tenancy.kept_record WHERE keep_until < current_date;
    INSERT INTO tenancy.beat AS b (seen_at, round_ms, jobs_done, tenants_failed)
    VALUES (now(), beat.round_ms, beat.jobs_done, beat.tenants_failed)
    ON CONFLICT (one) DO UPDATE SET seen_at = EXCLUDED.seen_at, round_ms = EXCLUDED.round_ms,
        jobs_done = EXCLUDED.jobs_done, tenants_failed = EXCLUDED.tenants_failed
$$;

-- -------------------------------------------------------------------- exports

CREATE FUNCTION tenancy.ask_export(staff uuid)
RETURNS uuid
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path = ''
AS $$
    INSERT INTO tenancy.export (tenant_id, export_id, staff_id)
    VALUES (directory.current_tenant(), uuidv7(), staff)
    ON CONFLICT DO NOTHING
    RETURNING export_id
$$;

CREATE FUNCTION tenancy.own_exports()
RETURNS TABLE (id uuid, state text, bytes bigint, asked_at timestamptz, changed_at timestamptz)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = ''
AS $$
    SELECT export_id, state, bytes, asked_at, changed_at FROM tenancy.export
    WHERE tenant_id = directory.current_tenant()
    ORDER BY export_id DESC LIMIT 20
$$;

-- Exactly one caller gets the number of parts.
CREATE FUNCTION tenancy.take_export(wanted uuid)
RETURNS bigint
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path = ''
AS $$
    UPDATE tenancy.export SET state = 'taken', changed_at = now()
    WHERE tenant_id = directory.current_tenant() AND export_id = wanted AND state = 'ready'
    RETURNING parts
$$;

-- Hands a part out and forgets it.
CREATE FUNCTION tenancy.take_part(wanted uuid, part bigint)
RETURNS bytea
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path = ''
AS $$
    DELETE FROM tenancy.export_part AS p USING tenancy.export AS e
    WHERE p.tenant_id = directory.current_tenant() AND p.export_id = wanted AND p.part_no = part
      AND e.tenant_id = p.tenant_id AND e.export_id = p.export_id AND e.state = 'taken'
    RETURNING p.sealed
$$;

-- All tables with rows of tenants, those that refer to others first. So this is also
-- the order in which rows can be deleted. A new module needs no change here.
CREATE FUNCTION tenancy.tenant_tables()
RETURNS SETOF text
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = ''
AS $$
    WITH RECURSIVE t AS (
        SELECT c.oid, format('%I.%I', n.nspname, c.relname) AS name
        FROM pg_catalog.pg_class AS c
        JOIN pg_catalog.pg_namespace AS n ON n.oid = c.relnamespace
        JOIN pg_catalog.pg_attribute AS a
          ON a.attrelid = c.oid AND a.attname = 'tenant_id' AND NOT a.attisdropped
        WHERE c.relkind = 'r' AND n.nspname NOT IN ('directory', 'tenancy', 'information_schema')
          AND n.nspname !~ '^pg_'
    ), step AS (
        SELECT oid, 0 AS depth FROM t
        UNION
        SELECT f.conrelid, s.depth + 1
        FROM step AS s
        JOIN pg_catalog.pg_constraint AS f
          ON f.confrelid = s.oid AND f.contype = 'f' AND f.conrelid <> f.confrelid
        JOIN t ON t.oid = f.conrelid
        -- Tables that refer to each other in a circle would never end.
        WHERE s.depth < 30
    )
    SELECT t.name FROM t JOIN step AS s ON s.oid = t.oid
    GROUP BY t.name ORDER BY max(s.depth) DESC, t.name
$$;

-- The export the worker must make now, if any. One that stood still for an hour,
-- because the worker stopped, begins again.
CREATE FUNCTION tenancy.begin_export()
RETURNS uuid
LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = ''
AS $$
DECLARE
    found_id uuid;
BEGIN
    -- What nobody fetched within two days, or what was fetched, goes away.
    DELETE FROM tenancy.export_part AS p USING tenancy.export AS e
    WHERE p.tenant_id = directory.current_tenant()
      AND e.tenant_id = p.tenant_id AND e.export_id = p.export_id
      AND (e.state = 'failed' OR e.state = 'taken' AND e.changed_at < now() - interval '1 hour'
           OR e.state = 'ready' AND e.changed_at < now() - interval '2 days');
    UPDATE tenancy.export SET state = 'failed', changed_at = now()
    WHERE tenant_id = directory.current_tenant() AND state = 'ready'
      AND changed_at < now() - interval '2 days';
    UPDATE tenancy.export SET state = 'running', changed_at = now()
    WHERE tenant_id = directory.current_tenant()
      AND (state = 'waiting' OR state = 'running' AND changed_at < now() - interval '1 hour')
    RETURNING export_id INTO found_id;
    DELETE FROM tenancy.export_part
    WHERE tenant_id = directory.current_tenant() AND export_id = found_id;
    RETURN found_id;
END
$$;

-- Rows of one table in the order of its primary key, after `after`. Only while an
-- export runs: at other times the worker cannot read with this.
CREATE FUNCTION tenancy.export_page(relation text, after jsonb, most integer)
RETURNS TABLE (content jsonb, key jsonb)
LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path = ''
AS $$
DECLARE
    own     uuid := directory.current_tenant();
    columns text;
    keys    text;
    bound   text;
BEGIN
    IF NOT EXISTS (SELECT FROM tenancy.export AS e WHERE e.tenant_id = own AND e.state = 'running')
       OR relation NOT IN (SELECT tenancy.tenant_tables()) THEN
        RAISE EXCEPTION 'no export of this table is running';
    END IF;
    SELECT string_agg(format('t.%I', a.attname), ', ' ORDER BY k.n),
           string_agg(format('%L, t.%I', a.attname, a.attname), ', ' ORDER BY k.n),
           string_agg(format('%L::%s', after ->> a.attname::text,
                             pg_catalog.format_type(a.atttypid, a.atttypmod)), ', ' ORDER BY k.n)
    INTO columns, keys, bound
    FROM pg_catalog.pg_index AS i
    CROSS JOIN LATERAL unnest(i.indkey::smallint[]) WITH ORDINALITY AS k (attnum, n)
    JOIN pg_catalog.pg_attribute AS a ON a.attrelid = i.indrelid AND a.attnum = k.attnum
    WHERE i.indrelid = relation::regclass AND i.indisprimary;
    IF columns IS NULL THEN
        RAISE EXCEPTION 'the table % has no primary key', relation;
    END IF;
    RETURN QUERY EXECUTE format(
        'SELECT to_jsonb(t), jsonb_build_object(%s) FROM %s AS t WHERE t.tenant_id = $1 %s
         ORDER BY %s LIMIT $2',
        keys, relation,
        CASE WHEN after IS NULL THEN '' ELSE format('AND (%s) > (%s)', columns, bound) END, columns
    ) USING own, most;
END
$$;

CREATE FUNCTION tenancy.store_part(wanted uuid, part bigint, sealed bytea)
RETURNS void
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path = ''
AS $$
    INSERT INTO tenancy.export_part (tenant_id, export_id, part_no, sealed)
    VALUES (directory.current_tenant(), wanted, part, store_part.sealed);
    UPDATE tenancy.export SET changed_at = now()
    WHERE tenant_id = directory.current_tenant() AND export_id = wanted
$$;

CREATE FUNCTION tenancy.end_export(wanted uuid, good boolean, parts bigint, bytes bigint)
RETURNS void
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path = ''
AS $$
    UPDATE tenancy.export AS e
    SET state = CASE WHEN good THEN 'ready' ELSE 'failed' END, parts = end_export.parts,
        bytes = end_export.bytes, changed_at = now()
    WHERE e.tenant_id = directory.current_tenant() AND e.export_id = wanted
      AND e.state = 'running'
$$;

-- ------------------------------------------------------------------- deletion

-- True if this shop is closed for good and its time has passed. The database decides
-- that, not the worker. From then on nobody can open the shop again.
CREATE FUNCTION tenancy.begin_erase()
RETURNS boolean
LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = ''
AS $$
DECLARE
    own uuid := directory.current_tenant();
BEGIN
    PERFORM FROM directory.tenant AS t JOIN tenancy.shop AS s ON s.tenant_id = t.id
    WHERE t.id = own AND t.state = 'closing' AND s.close_after <= now()
    FOR UPDATE;
    IF NOT FOUND THEN
        RETURN false;
    END IF;
    -- Better no deletion than one that stops half way, or takes what must be kept.
    IF EXISTS (SELECT FROM tenancy.undecided()) THEN
        RAISE EXCEPTION 'a table refuses deletion and is not in tenancy.guarded';
    END IF;
    UPDATE tenancy.shop SET erasing = true WHERE tenant_id = own;
    RETURN true;
END
$$;

-- Deletes up to `most` rows of one table and returns how many. Rows that the law wants
-- go to tenancy.kept_record in the same statement.
CREATE FUNCTION tenancy.erase_from(relation text, most integer)
RETURNS bigint
LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = ''
AS $$
DECLARE
    own    uuid := directory.current_tenant();
    guards boolean;
    own_parent boolean;
    years  integer;
    gone   bigint;
BEGIN
    IF NOT EXISTS (SELECT FROM tenancy.shop WHERE tenant_id = own AND erasing)
       OR relation NOT IN (SELECT tenancy.tenant_tables()) THEN
        RAISE EXCEPTION 'this is not being deleted';
    END IF;
    EXECUTE format('SELECT count(*) FROM (SELECT FROM %s WHERE tenant_id = $1 LIMIT 1) AS one', relation)
    INTO gone USING own;
    IF gone = 0 THEN
        RETURN 0;
    END IF;
    -- Invoices, the ledger, the journal and price history refuse deletion. That guard is
    -- off only inside this function: other transactions never see it off, and the lock
    -- keeps them from writing meanwhile. It also stops a trigger that would write new
    -- history while prices go.
    guards := EXISTS (SELECT FROM pg_catalog.pg_trigger
                      WHERE tgrelid = relation::regclass AND NOT tgisinternal);
    -- A row that refers to another row of its table can only go together with it.
    own_parent := EXISTS (SELECT FROM pg_catalog.pg_constraint
                          WHERE contype = 'f' AND conrelid = relation::regclass
                            AND confrelid = conrelid);
    IF guards THEN
        EXECUTE format('ALTER TABLE %s DISABLE TRIGGER USER', relation);
    END IF;
    SELECT g.keep_years INTO years FROM tenancy.guarded AS g WHERE g.relation = erase_from.relation;
    IF years IS NULL THEN
        EXECUTE format(
            'DELETE FROM %1$s WHERE tenant_id = $1 AND ctid = ANY (ARRAY(
                 SELECT ctid FROM %1$s WHERE tenant_id = $1 LIMIT $2))', relation)
        USING own, CASE WHEN own_parent THEN NULL ELSE most END;
    ELSE
        EXECUTE format(
            'WITH gone AS (
                 DELETE FROM %1$s WHERE tenant_id = $1 AND ctid = ANY (ARRAY(
                     SELECT ctid FROM %1$s WHERE tenant_id = $1 LIMIT $2)) RETURNING *)
             INSERT INTO tenancy.kept_record (about, relation, content, keep_until)
             SELECT $1, $3, to_jsonb(gone), (current_date + make_interval(years => $4))::date
             FROM gone', relation)
        USING own, CASE WHEN own_parent THEN NULL ELSE most END, relation, years;
    END IF;
    GET DIAGNOSTICS gone = ROW_COUNT;
    IF guards THEN
        EXECUTE format('ALTER TABLE %s ENABLE TRIGGER USER', relation);
    END IF;
    RETURN gone;
END
$$;

-- Deletes what the platform itself knows about the shop, and the shop. If any row of
-- it is left elsewhere, a foreign key refuses, and nothing here happens.
CREATE FUNCTION tenancy.end_erase()
RETURNS void
LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = ''
AS $$
DECLARE
    own      uuid := directory.current_tenant();
    relation text;
BEGIN
    IF NOT EXISTS (SELECT FROM tenancy.shop WHERE tenant_id = own AND erasing) THEN
        RAISE EXCEPTION 'this is not being deleted';
    END IF;
    -- Whose records they are. The rows that were kept say nothing about that.
    INSERT INTO tenancy.kept_record (about, relation, content, keep_until)
    SELECT own, 'directory.tenant',
           jsonb_build_object('id', own, 'slug', t.slug, 'name', s.name, 'created_at', t.created_at),
           (SELECT max(k.keep_until) FROM tenancy.kept_record AS k WHERE k.about = own)
    FROM directory.tenant AS t JOIN tenancy.shop AS s ON s.tenant_id = t.id
    WHERE t.id = own AND EXISTS (SELECT FROM tenancy.kept_record AS k WHERE k.about = own);
    FOR relation IN
        SELECT format('%I.%I', n.nspname, c.relname)
        FROM pg_catalog.pg_class AS c
        JOIN pg_catalog.pg_namespace AS n ON n.oid = c.relnamespace
        JOIN pg_catalog.pg_attribute AS a
          ON a.attrelid = c.oid AND a.attname = 'tenant_id' AND NOT a.attisdropped
        WHERE c.relkind = 'r' AND n.nspname IN ('directory', 'tenancy')
          AND c.oid <> 'tenancy.shop'::regclass
    LOOP
        EXECUTE format('DELETE FROM %s WHERE tenant_id = $1', relation) USING own;
    END LOOP;
    DELETE FROM tenancy.shop WHERE tenant_id = own;
    DELETE FROM directory.tenant WHERE id = own;
    INSERT INTO tenancy.trail (action, about) VALUES ('tenant.deleted', own);
END
$$;

REVOKE ALL ON FUNCTION tenancy.take(text, bigint) FROM PUBLIC;
REVOKE ALL ON FUNCTION tenancy.count_requests(bigint, bigint) FROM PUBLIC;
REVOKE ALL ON FUNCTION tenancy.lock_usage() FROM PUBLIC;
REVOKE ALL ON FUNCTION tenancy.set_usage(bigint, bigint, bigint, bigint, bigint, bigint, bigint)
    FROM PUBLIC;
REVOKE ALL ON FUNCTION tenancy.note_failure(text) FROM PUBLIC;
REVOKE ALL ON FUNCTION tenancy.beat(bigint, bigint, bigint) FROM PUBLIC;
REVOKE ALL ON FUNCTION tenancy.ask_export(uuid) FROM PUBLIC;
REVOKE ALL ON FUNCTION tenancy.own_exports() FROM PUBLIC;
REVOKE ALL ON FUNCTION tenancy.take_export(uuid) FROM PUBLIC;
REVOKE ALL ON FUNCTION tenancy.take_part(uuid, bigint) FROM PUBLIC;
REVOKE ALL ON FUNCTION tenancy.tenant_tables() FROM PUBLIC;
REVOKE ALL ON FUNCTION tenancy.begin_export() FROM PUBLIC;
REVOKE ALL ON FUNCTION tenancy.export_page(text, jsonb, integer) FROM PUBLIC;
REVOKE ALL ON FUNCTION tenancy.store_part(uuid, bigint, bytea) FROM PUBLIC;
REVOKE ALL ON FUNCTION tenancy.end_export(uuid, boolean, bigint, bigint) FROM PUBLIC;
REVOKE ALL ON FUNCTION tenancy.begin_erase() FROM PUBLIC;
REVOKE ALL ON FUNCTION tenancy.erase_from(text, integer) FROM PUBLIC;
REVOKE ALL ON FUNCTION tenancy.end_erase() FROM PUBLIC;

GRANT EXECUTE ON FUNCTION tenancy.take(text, bigint) TO lynerrum_app;
GRANT EXECUTE ON FUNCTION tenancy.count_requests(bigint, bigint) TO lynerrum_app;
GRANT EXECUTE ON FUNCTION tenancy.ask_export(uuid) TO lynerrum_app;
GRANT EXECUTE ON FUNCTION tenancy.own_exports() TO lynerrum_app;
GRANT EXECUTE ON FUNCTION tenancy.take_export(uuid) TO lynerrum_app;
GRANT EXECUTE ON FUNCTION tenancy.take_part(uuid, bigint) TO lynerrum_app;

GRANT EXECUTE ON FUNCTION tenancy.lock_usage() TO lynerrum_worker;
GRANT EXECUTE ON FUNCTION
    tenancy.set_usage(bigint, bigint, bigint, bigint, bigint, bigint, bigint) TO lynerrum_worker;
GRANT EXECUTE ON FUNCTION tenancy.note_failure(text) TO lynerrum_worker;
GRANT EXECUTE ON FUNCTION tenancy.beat(bigint, bigint, bigint) TO lynerrum_worker;
GRANT EXECUTE ON FUNCTION tenancy.tenant_tables() TO lynerrum_worker;
GRANT EXECUTE ON FUNCTION tenancy.begin_export() TO lynerrum_worker;
GRANT EXECUTE ON FUNCTION tenancy.export_page(text, jsonb, integer) TO lynerrum_worker;
GRANT EXECUTE ON FUNCTION tenancy.store_part(uuid, bigint, bytea) TO lynerrum_worker;
GRANT EXECUTE ON FUNCTION tenancy.end_export(uuid, boolean, bigint, bigint) TO lynerrum_worker;
GRANT EXECUTE ON FUNCTION tenancy.begin_erase() TO lynerrum_worker;
GRANT EXECUTE ON FUNCTION tenancy.erase_from(text, integer) TO lynerrum_worker;
GRANT EXECUTE ON FUNCTION tenancy.end_erase() TO lynerrum_worker;

-- To count, the worker sees which products and staff a shop has, and nothing of them.
GRANT USAGE ON SCHEMA catalog TO lynerrum_worker;
GRANT SELECT (tenant_id, state) ON catalog.product TO lynerrum_worker;
GRANT SELECT (tenant_id, bytes) ON catalog.media_file TO lynerrum_worker;
GRANT SELECT (tenant_id, active) ON identity.staff TO lynerrum_worker;
-- Orders are counted from the journal, which every order passes.
CREATE INDEX event_order_placed ON journal.event (tenant_id, at) WHERE kind = 'order.placed';
