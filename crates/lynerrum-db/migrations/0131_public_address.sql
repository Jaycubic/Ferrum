-- SPDX-License-Identifier: AGPL-3.0-only
-- Where buyers see the shop, if another website shows it. Links in mails about orders
-- begin with it. NULL means the shop's own host, as before.
ALTER TABLE storefront.shop
    ADD COLUMN public_address text
        CHECK (length(public_address) <= 300 AND public_address LIKE 'https://%');

-- The worker writes some of those mails.
GRANT USAGE ON SCHEMA storefront TO lynerrum_worker;
GRANT SELECT (tenant_id, public_address) ON storefront.shop TO lynerrum_worker;
