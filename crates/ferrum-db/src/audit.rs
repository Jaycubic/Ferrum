// SPDX-License-Identifier: AGPL-3.0-only

use sqlx::PgConnection;

use crate::DbError;

/// Checks the live schema for tables that could leak between tenants. Returns one
/// line per rule broken, so an empty list means the schema is sound.
///
/// Every table with a `tenant_id` column, outside `directory`, must have row
/// security enabled and forced, at least one policy, and `tenant_id` first in
/// every primary, unique and foreign key.
pub async fn audit(conn: &mut PgConnection) -> Result<Vec<String>, DbError> {
    let findings = sqlx::query_scalar(
        "WITH t AS (
             SELECT c.oid, c.relrowsecurity, c.relforcerowsecurity,
                    a.attnum AS tenant_column,
                    format('%I.%I', n.nspname, c.relname) AS name
             FROM pg_catalog.pg_class AS c
             JOIN pg_catalog.pg_namespace AS n ON n.oid = c.relnamespace
             JOIN pg_catalog.pg_attribute AS a
               ON a.attrelid = c.oid AND a.attname = 'tenant_id' AND NOT a.attisdropped
             WHERE c.relkind IN ('r', 'p')
               AND n.nspname NOT IN ('directory', 'information_schema')
               AND n.nspname !~ '^pg_'
         ), finding AS (
             SELECT name, 'row security is not enabled' AS problem FROM t WHERE NOT relrowsecurity
             UNION ALL
             SELECT name, 'row security is not forced' FROM t WHERE NOT relforcerowsecurity
             UNION ALL
             SELECT name, 'no policy' FROM t
             WHERE NOT EXISTS (SELECT FROM pg_catalog.pg_policy AS p WHERE p.polrelid = t.oid)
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
         )
         SELECT name || ': ' || problem FROM finding ORDER BY (name || ': ' || problem) COLLATE \"C\"",
    )
    .fetch_all(conn)
    .await?;
    Ok(findings)
}
