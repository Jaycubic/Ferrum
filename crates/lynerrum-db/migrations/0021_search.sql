-- SPDX-License-Identifier: AGPL-3.0-only
-- Product search. PostgreSQL cannot use a text index under row security, because
-- the text operators are not marked leakproof. So one function, owned by a role
-- that may bypass row security and may read only the table below, does the search.
-- It takes the tenant from the transaction, like the policies do, never from its
-- caller.
--
-- Both extensions are "trusted", so the owner of the database may create them.
CREATE EXTENSION IF NOT EXISTS pg_trgm WITH SCHEMA public;
CREATE EXTENSION IF NOT EXISTS btree_gin WITH SCHEMA public;

-- One row for each product, written together with it.
CREATE TABLE catalog.search (
    tenant_id    uuid NOT NULL,
    product_id   uuid NOT NULL,
    state        text NOT NULL,
    created_at   timestamptz NOT NULL,
    brand        text,
    -- The lowest price of an active variant on the base list, in minor units. Null
    -- when nothing can be bought, and then the shop does not list the product.
    price_from   bigint CHECK (price_from >= 0),
    category_ids uuid[] NOT NULL,
    -- Attributes and options, as "Name:Value".
    tags         text[] NOT NULL,
    -- Title, brand and SKUs, for near matches.
    names        text NOT NULL,
    document     tsvector NOT NULL,
    PRIMARY KEY (tenant_id, product_id),
    FOREIGN KEY (tenant_id, product_id) REFERENCES catalog.product (tenant_id, id)
);
-- New entries go straight into the index. Otherwise they wait in a list that every
-- search must read, and after a large import that costs more than reading the table.
CREATE INDEX search_words ON catalog.search
    USING gin (tenant_id, document) WITH (fastupdate = off);
CREATE INDEX search_names ON catalog.search
    USING gin (tenant_id, names public.gin_trgm_ops) WITH (fastupdate = off);
CREATE INDEX search_categories ON catalog.search
    USING gin (tenant_id, category_ids) WITH (fastupdate = off);
ALTER TABLE catalog.search ENABLE ROW LEVEL SECURITY;
ALTER TABLE catalog.search FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON catalog.search
    USING (tenant_id = (SELECT NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid));
GRANT SELECT, INSERT, UPDATE ON catalog.search TO lynerrum_app;

-- Finds products by words; if no product has all of them, by likeness, which
-- forgives typing mistakes and finds parts of a SKU. Without words it lists all.
--
-- p_tags holds the wanted values of each attribute: {"Size": ["Size:M", "Size:L"]}.
-- A product must have one value of each. The count beside a facet's value ignores
-- the filters on that same facet, so the other choices stay visible.
--
-- Every sort is one number, largest first, with the id to break ties. A page starts
-- after the number and id of the last product of the page before.
CREATE FUNCTION catalog.search_products(
    p_words      text,
    p_states     text[],
    p_priced     boolean,
    p_categories uuid[],
    p_brands     text[],
    p_min        bigint,
    p_max        bigint,
    p_only       uuid[],
    p_tags       jsonb,
    p_sort       text,
    p_after_key  bigint,
    p_after_id   uuid,
    p_limit      integer,
    p_facets     boolean
)
RETURNS jsonb
-- Compiling the plan takes longer than running it. The table is small and mostly in
-- memory, so reading by an index costs little more than reading in order. Every query
-- names the tenant, so there is always an index for it, and reading the rows of all
-- tenants is never right, whatever the statistics say at the moment.
LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path = '' SET jit = off SET random_page_cost = 1.1
SET enable_seqscan = off
AS $$
DECLARE
    v_tenant uuid := NULLIF(current_setting('lynerrum.tenant_id', true), '')::uuid;
    v_query  tsquery;
    v_ids    uuid[];
    v_ranks  real[];
    v_result jsonb;
BEGIN
    IF v_tenant IS NULL THEN
        RETURN '{"items": [], "total": 0, "facets": []}';
    END IF;

    IF p_words IS NOT NULL THEN
        v_query := plainto_tsquery('pg_catalog.english', p_words)
                || plainto_tsquery('pg_catalog.simple', p_words);
        SELECT array_agg(s.product_id), array_agg(ts_rank(s.document, v_query))
        INTO v_ids, v_ranks
        FROM catalog.search AS s
        WHERE s.tenant_id = v_tenant AND s.document @@ v_query;
        IF v_ids IS NULL THEN
            SELECT array_agg(s.product_id),
                   array_agg(public.word_similarity(p_words, s.names))
            INTO v_ids, v_ranks
            FROM catalog.search AS s
            WHERE s.tenant_id = v_tenant AND s.names OPERATOR(public.%>) p_words;
        END IF;
    ELSIF p_categories IS NOT NULL THEN
        SELECT array_agg(s.product_id), array_agg(0::real)
        INTO v_ids, v_ranks
        FROM catalog.search AS s
        WHERE s.tenant_id = v_tenant AND s.category_ids && p_categories;
    ELSE
        SELECT array_agg(s.product_id), array_agg(0::real)
        INTO v_ids, v_ranks
        FROM catalog.search AS s
        WHERE s.tenant_id = v_tenant;
    END IF;

    WITH hit AS MATERIALIZED (
        SELECT s.product_id, s.brand, s.tags,
               CASE p_sort
                   WHEN 'relevance' THEN (c.rank * 1000000)::bigint
                   WHEN 'price' THEN -coalesce(s.price_from, 0)
                   WHEN '-price' THEN coalesce(s.price_from, 0)
                   ELSE (extract(epoch FROM s.created_at) * 1000000)::bigint
               END AS sort_key,
               -- The names of the facets whose filter this product does not pass.
               CASE WHEN p_tags = '{}' THEN '{}'::text[] ELSE ARRAY(
                   SELECT f.key FROM jsonb_each(p_tags) AS f
                   WHERE NOT s.tags && ARRAY(SELECT jsonb_array_elements_text(f.value))
               ) END
               || CASE WHEN p_brands IS NULL OR s.brand = ANY (p_brands) THEN '{}'::text[]
                       ELSE '{brand}'::text[] END AS missed
        FROM unnest(v_ids, v_ranks) AS c (id, rank)
        JOIN catalog.search AS s ON s.tenant_id = v_tenant AND s.product_id = c.id
        WHERE s.state = ANY (p_states)
          AND (NOT p_priced OR s.price_from IS NOT NULL)
          AND (p_min IS NULL OR s.price_from >= p_min)
          AND (p_max IS NULL OR s.price_from <= p_max)
          AND (p_categories IS NULL OR s.category_ids && p_categories)
          AND (p_only IS NULL OR s.product_id = ANY (p_only))
    ), page AS (
        SELECT h.product_id, h.sort_key FROM hit AS h
        WHERE h.missed = '{}'
          AND (p_after_id IS NULL OR (h.sort_key, h.product_id) < (p_after_key, p_after_id))
        ORDER BY h.sort_key DESC, h.product_id DESC
        LIMIT p_limit
    ), value AS (
        SELECT split_part(t.tag, ':', 1) AS name,
               substr(t.tag, strpos(t.tag, ':') + 1) AS value,
               count(*) AS products
        FROM hit AS h CROSS JOIN LATERAL unnest(h.tags) AS t (tag)
        WHERE p_facets AND h.missed <@ ARRAY[split_part(t.tag, ':', 1)]
        GROUP BY t.tag
        UNION ALL
        SELECT 'brand', h.brand, count(*)
        FROM hit AS h
        WHERE p_facets AND h.brand IS NOT NULL AND h.missed <@ '{brand}'
        GROUP BY h.brand
    ), ranked AS (
        SELECT v.*, row_number() OVER (PARTITION BY v.name ORDER BY v.products DESC, v.value) AS n
        FROM value AS v
    ), facet AS (
        SELECT r.name, max(r.products) AS best,
               jsonb_agg(jsonb_build_object('value', r.value, 'count', r.products) ORDER BY r.n)
                   AS list
        FROM ranked AS r
        WHERE r.n <= 30
        GROUP BY r.name
        ORDER BY r.name <> 'brand', best DESC, r.name
        LIMIT 20
    )
    SELECT jsonb_build_object(
        'items', coalesce((
            SELECT jsonb_agg(jsonb_build_object('id', p.product_id, 'key', p.sort_key)
                             ORDER BY p.sort_key DESC, p.product_id DESC)
            FROM page AS p), '[]'),
        'total', (SELECT count(*) FROM hit AS h WHERE h.missed = '{}'),
        'facets', coalesce((
            SELECT jsonb_agg(jsonb_build_object('name', f.name, 'values', f.list)
                             ORDER BY f.name <> 'brand', f.best DESC, f.name)
            FROM facet AS f), '[]')
    ) INTO v_result;
    RETURN v_result;
END
$$;
REVOKE ALL ON FUNCTION catalog.search_products(
    text, text[], boolean, uuid[], text[], bigint, bigint, uuid[], jsonb, text, bigint, uuid,
    integer, boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION catalog.search_products(
    text, text[], boolean, uuid[], text[], bigint, bigint, uuid[], jsonb, text, bigint, uuid,
    integer, boolean) TO lynerrum_app;

GRANT USAGE ON SCHEMA catalog TO lynerrum_search;
GRANT SELECT ON catalog.search TO lynerrum_search;
-- To own the function the role needs CREATE for a moment.
GRANT CREATE ON SCHEMA catalog TO lynerrum_search;
ALTER FUNCTION catalog.search_products(
    text, text[], boolean, uuid[], text[], bigint, bigint, uuid[], jsonb, text, bigint, uuid,
    integer, boolean) OWNER TO lynerrum_search;
REVOKE CREATE ON SCHEMA catalog FROM lynerrum_search;
