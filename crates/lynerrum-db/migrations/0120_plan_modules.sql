-- SPDX-License-Identifier: AGPL-3.0-only
-- The modules of a plan now count. Until now nothing read them, so the plan of an own
-- installation, which has no limits, did not name any. A trial still has none: strangers
-- open those shops, and an extension is code that runs on this server.
UPDATE tenancy.plan SET modules = '{extensions,reviews,trade}'
WHERE code = 'own' AND modules = '{}';

-- Whether the plan of this shop includes a module.
CREATE FUNCTION tenancy.has_module(what text)
RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = ''
AS $$
    SELECT EXISTS (
        SELECT FROM tenancy.shop AS s JOIN tenancy.plan AS p ON p.code = s.plan
        WHERE s.tenant_id = directory.current_tenant() AND what = ANY (p.modules))
$$;
REVOKE ALL ON FUNCTION tenancy.has_module(text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION tenancy.has_module(text) TO lynerrum_app;
