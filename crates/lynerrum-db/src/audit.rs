// SPDX-License-Identifier: AGPL-3.0-only

use sqlx::{Connection as _, PgConnection};

use crate::DbError;

/// The one rule every policy must state, as PostgreSQL 18 prints it.
const TENANT_RULE: &str = "(tenant_id = ( SELECT (NULLIF(current_setting('lynerrum.tenant_id'::text, true), ''::text))::uuid AS \"nullif\"))";

/// Tables outside `directory` and `tenancy` that belong to no tenant. Nothing in them may say
/// anything about one.
const TABLES_WITHOUT_TENANT: &[&str] = &[
    // The tax rates of the law, the same for every shop.
    "pricing.tax_class",
    "pricing.tax_rate",
    "public._sqlx_migrations",
];

/// Functions that run with their owner's rights. Each answers one question, or filters by
/// the transaction's tenant itself, and a person must read it before it is relied on.
///
/// Still to be read: `search_products`, `record_price`, the two for payment hooks,
/// `payments.post`, `hand_over`, `new_tenant`, `resolve_staff_domain`,
/// `unfinished_tenant` and all of `tenancy`.
const DEFINER_FUNCTIONS: &[&str] = &[
    "catalog.search_products(text, text[], boolean, uuid[], text[], bigint, bigint, uuid[], jsonb, text, bigint, uuid, integer, boolean)",
    "directory.active_tenants()",
    "directory.add_own_key(bytea, text, text, text[])",
    "directory.hand_over(uuid)",
    "directory.new_tenant(text, text)",
    "directory.open_payment_hook()",
    "directory.own_keys()",
    "directory.own_shop()",
    "directory.resolve_domain(text)",
    "directory.resolve_key(bytea, text)",
    "directory.resolve_payment_hook(uuid)",
    "directory.resolve_staff_domain(text)",
    "directory.revoke_own_key(uuid)",
    "directory.suspended_tenants()",
    "directory.unfinished_tenant(uuid)",
    "payments.post(text, uuid, uuid, text, text[], uuid[], bigint[])",
    "pricing.record_price()",
    "tenancy.ask_export(uuid)",
    "tenancy.attach(uuid, text, text)",
    "tenancy.beat(bigint, bigint, bigint)",
    "tenancy.begin_erase()",
    "tenancy.begin_export()",
    "tenancy.count_requests(bigint, bigint)",
    "tenancy.detach(uuid, text)",
    "tenancy.end_erase()",
    "tenancy.end_export(uuid, boolean, bigint, bigint)",
    "tenancy.erase_from(text, integer)",
    "tenancy.export_page(text, jsonb, integer)",
    "tenancy.has_module(text)",
    "tenancy.lock_usage()",
    "tenancy.note_failure(text)",
    "tenancy.own_exports()",
    "tenancy.set_state(uuid, text, integer)",
    "tenancy.set_usage(bigint, bigint, bigint, bigint, bigint, bigint, bigint)",
    "tenancy.shops(text, uuid, uuid, integer)",
    "tenancy.store_part(uuid, bigint, bytea)",
    "tenancy.take(text, bigint)",
    "tenancy.take_export(uuid)",
    "tenancy.take_part(uuid, bigint)",
    "tenancy.tenant_tables()",
];

/// Checks the live schema for anything that could leak between tenants. Returns
/// one line per rule broken, so an empty list means the schema is sound.
///
/// - Every table with a `tenant_id`, outside `directory` and `tenancy`, has row security enabled
///   and forced, and `tenant_id` first in every primary, unique and foreign key.
/// - It has a policy for all commands and roles, and every policy that lets rows
///   through states exactly the tenant rule. Restrictive policies can only take
///   rows away, so they are free.
/// - A table without `tenant_id` is on a short list, or reported.
/// - Views use their reader's rights. Materialized views and foreign tables, which
///   cannot have row security, are reported.
/// - Functions that use their owner's rights are on a short list, fix their search
///   path, and are not open to everybody.
/// - For every table of tenants that refuses deletion, somebody decided whether its rows
///   are kept when their tenant is deleted.
/// - No role but the owner can read or change `directory`, and only the console
///   can do so with `tenancy`. The console can reach no table of a tenant. The role that
///   makes backups must read everything, and may change nothing.
pub async fn audit(conn: &mut PgConnection) -> Result<Vec<String>, DbError> {
    let mut tx = conn.begin().await?;
    // With no search path, a function or operator that only looks like a built-in
    // one is printed with its schema, and so does not match the rule.
    sqlx::query("SELECT set_config('search_path', '', true)")
        .execute(&mut *tx)
        .await?;
    let findings = sqlx::query_scalar(
        "WITH relation AS (
             SELECT c.oid, c.relkind, c.relrowsecurity, c.relforcerowsecurity, c.reloptions,
                    a.attnum AS tenant_column,
                    n.nspname,
                    format('%I.%I', n.nspname, c.relname) AS name
             FROM pg_catalog.pg_class AS c
             JOIN pg_catalog.pg_namespace AS n ON n.oid = c.relnamespace
             LEFT JOIN pg_catalog.pg_attribute AS a
               ON a.attrelid = c.oid AND a.attname = 'tenant_id' AND NOT a.attisdropped
             WHERE c.relkind IN ('r', 'p', 'v', 'm', 'f')
               AND n.nspname <> 'information_schema'
               AND n.nspname !~ '^pg_'
         ), t AS (
             SELECT * FROM relation
             WHERE relkind IN ('r', 'p') AND nspname NOT IN ('directory', 'tenancy') AND tenant_column IS NOT NULL
         ), policy AS (
             SELECT t.name, p.polname, p.polcmd, p.polroles,
                    pg_catalog.pg_get_expr(p.polqual, p.polrelid) AS rows_seen,
                    pg_catalog.pg_get_expr(p.polwithcheck, p.polrelid) AS rows_written
             FROM t
             JOIN pg_catalog.pg_policy AS p ON p.polrelid = t.oid
             WHERE p.polpermissive
         ), definer AS (
             SELECT format('%I.%I(%s)', n.nspname, f.proname,
                           pg_catalog.oidvectortypes(f.proargtypes)) AS name,
                    f.proconfig, f.proacl, f.proowner
             FROM pg_catalog.pg_proc AS f
             JOIN pg_catalog.pg_namespace AS n ON n.oid = f.pronamespace
             WHERE f.prosecdef AND n.nspname <> 'information_schema' AND n.nspname !~ '^pg_'
         ), finding AS (
             SELECT name, 'row security is not enabled' AS problem FROM t WHERE NOT relrowsecurity
             UNION ALL
             SELECT name, 'row security is not forced' FROM t WHERE NOT relforcerowsecurity
             UNION ALL
             SELECT name, 'no policy' FROM t
             WHERE NOT EXISTS (SELECT FROM pg_catalog.pg_policy AS p WHERE p.polrelid = t.oid)
             UNION ALL
             SELECT name, 'no policy covers all commands and roles' FROM t
             WHERE EXISTS (SELECT FROM pg_catalog.pg_policy AS p WHERE p.polrelid = t.oid)
               AND NOT EXISTS (
                   SELECT FROM policy AS p
                   WHERE p.name = t.name AND p.polcmd = '*' AND p.polroles = ARRAY[0::oid]
               )
             UNION ALL
             -- A policy for INSERT has no USING; its check does all the work.
             SELECT name, format('policy %s does not read by the tenant rule', polname)
             FROM policy
             WHERE polcmd <> 'a' AND rows_seen IS DISTINCT FROM $1
             UNION ALL
             SELECT name, format('policy %s does not write by the tenant rule', polname)
             FROM policy
             WHERE rows_written IS DISTINCT FROM $1 AND (polcmd = 'a' OR rows_written IS NOT NULL)
             UNION ALL
             SELECT t.name, format('%s does not start with tenant_id', k.relname)
             FROM t
             JOIN pg_catalog.pg_index AS i ON i.indrelid = t.oid AND i.indisunique
             JOIN pg_catalog.pg_class AS k ON k.oid = i.indexrelid
             WHERE i.indkey[0] <> t.tenant_column
             UNION ALL
             SELECT t.name, format('%s does not start with tenant_id', f.conname)
             FROM t
             JOIN pg_catalog.pg_constraint AS f ON f.conrelid = t.oid AND f.contype = 'f'
             WHERE f.conkey[1] <> t.tenant_column
             UNION ALL
             SELECT name, 'a table without tenant_id' FROM relation
             WHERE relkind IN ('r', 'p') AND nspname NOT IN ('directory', 'tenancy') AND tenant_column IS NULL
               AND name <> ALL ($2)
             UNION ALL
             SELECT name, 'refuses deletion, and tenancy.guarded does not say what becomes of it'
             FROM tenancy.undecided() AS u (name)
             UNION ALL
             SELECT name, 'a view that uses its owner''s rights' FROM relation
             WHERE relkind = 'v'
               AND NOT COALESCE(reloptions && ARRAY['security_invoker=true', 'security_invoker=on',
                                                    'security_invoker=1'], false)
             UNION ALL
             SELECT name, 'a materialized view or foreign table cannot have row security'
             FROM relation WHERE relkind IN ('m', 'f')
             UNION ALL
             SELECT name, 'a function that uses its owner''s rights and is not on the list'
             FROM definer WHERE name <> ALL ($3)
             UNION ALL
             SELECT name, 'uses its owner''s rights without a fixed search_path' FROM definer
             WHERE NOT EXISTS (SELECT FROM unnest(proconfig) AS c WHERE c LIKE 'search_path=%')
             UNION ALL
             SELECT name, 'uses its owner''s rights and everybody may call it' FROM definer
             WHERE EXISTS (
                 SELECT FROM pg_catalog.aclexplode(
                     COALESCE(proacl, pg_catalog.acldefault('f', proowner))) AS g
                 WHERE g.grantee = 0
             )
             UNION ALL
             SELECT r.name, format('role %s can reach it', who.rolname)
             FROM relation AS r
             JOIN pg_catalog.pg_class AS c ON c.oid = r.oid
             CROSS JOIN pg_catalog.pg_roles AS who
             WHERE (r.nspname = 'directory'
                    OR (r.nspname = 'tenancy' AND who.rolname <> 'lynerrum_console')
                    OR (r.nspname NOT IN ('directory', 'tenancy') AND who.rolname = 'lynerrum_console'
                        AND r.name <> ALL ($2)))
               AND NOT who.rolsuper
               AND who.rolname !~ '^pg_'
               AND NOT pg_catalog.pg_has_role(who.oid, c.relowner, 'MEMBER')
               AND ((who.rolname <> 'lynerrum_backup'
                        AND pg_catalog.has_any_column_privilege(who.oid, r.oid, 'SELECT'))
                    OR pg_catalog.has_any_column_privilege(who.oid, r.oid,
                        'INSERT, UPDATE, REFERENCES')
                    OR pg_catalog.has_table_privilege(who.oid, r.oid, 'DELETE, TRUNCATE, TRIGGER'))
         )
         SELECT name || ': ' || problem FROM finding ORDER BY (name || ': ' || problem) COLLATE \"C\"",
    )
    .bind(TENANT_RULE)
    .bind(TABLES_WITHOUT_TENANT)
    .bind(DEFINER_FUNCTIONS)
    .fetch_all(&mut *tx)
    .await?;
    tx.rollback().await?;
    Ok(findings)
}
