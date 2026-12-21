-- SPDX-License-Identifier: AGPL-3.0-only
CREATE SCHEMA platform;
GRANT USAGE ON SCHEMA platform TO ferrum_app, ferrum_worker;

CREATE TABLE platform.setting (
    tenant_id uuid NOT NULL REFERENCES directory.tenant (id),
    key       text NOT NULL,
    value     jsonb NOT NULL,
    PRIMARY KEY (tenant_id, key)
);
ALTER TABLE platform.setting ENABLE ROW LEVEL SECURITY;
ALTER TABLE platform.setting FORCE ROW LEVEL SECURITY;
CREATE POLICY tenant ON platform.setting
    USING (tenant_id = (SELECT NULLIF(current_setting('ferrum.tenant_id', true), '')::uuid));
GRANT SELECT, INSERT, UPDATE, DELETE ON platform.setting TO ferrum_app;
