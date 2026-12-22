-- SPDX-License-Identifier: AGPL-3.0-only
-- Tax rates are facts about a country, the same for every tenant, so there is no
-- tenant_id. Rates change: a change ends one row and begins another, and needs a
-- migration, not a new program.
CREATE TABLE pricing.tax_class (
    code     text PRIMARY KEY CHECK (code ~ '^[a-z_]{2,30}$'),
    name     text NOT NULL,
    position integer NOT NULL
);

CREATE TABLE pricing.tax_rate (
    tax_class  text NOT NULL REFERENCES pricing.tax_class (code),
    -- For classes whose rate depends on the price of one unit before tax: this rate
    -- applies above this many paise. 0 for the rest.
    over       bigint NOT NULL DEFAULT 0 CHECK (over >= 0),
    rate_bp    integer NOT NULL CHECK (rate_bp BETWEEN 0 AND 10000),
    valid_from date NOT NULL,
    -- The last day, or null while it applies.
    valid_to   date CHECK (valid_to >= valid_from),
    PRIMARY KEY (tax_class, over, valid_from)
);
GRANT SELECT ON pricing.tax_class, pricing.tax_rate TO lynerrum_app;

-- Source: Notification No. 9/2025-Central Tax (Rate) of 17 September 2025, in force
-- from 22 September 2025, which replaced the slabs of 5, 12, 18 and 28 per cent. The
-- notification gives the central half; these are the whole rates. Clothing and shoes:
-- 5 per cent up to 2,500 rupees for a piece or pair, 18 per cent above.
-- An accountant must confirm the class of each product.
INSERT INTO pricing.tax_class (code, name, position) VALUES
    ('standard',      'Standard: most goods, 18%', 1),
    ('merit',         'Everyday goods, 5%', 2),
    ('clothing',      'Clothing and shoes: 5% up to ₹2,500 each, 18% above', 3),
    ('exempt',        'Nil rated or exempt, 0%', 4),
    ('luxury',        'Luxury and harmful goods, 40%', 5),
    ('jewellery',     'Gold, silver and jewellery, 3%', 6),
    ('cut_diamonds',  'Cut diamonds, 1.5%', 7),
    ('rough_stones',  'Rough precious stones, 0.25%', 8);
INSERT INTO pricing.tax_rate (tax_class, over, rate_bp, valid_from) VALUES
    ('standard',      0,      1800, '2025-09-22'),
    ('merit',         0,       500, '2025-09-22'),
    ('clothing',      0,       500, '2025-09-22'),
    ('clothing',      250000, 1800, '2025-09-22'),
    ('exempt',        0,         0, '2025-09-22'),
    ('luxury',        0,      4000, '2025-09-22'),
    ('jewellery',     0,       300, '2025-09-22'),
    ('cut_diamonds',  0,       150, '2025-09-22'),
    ('rough_stones',  0,        25, '2025-09-22');
