-- A separate migration so the review survives a refused cutover. No values.
CREATE VIEW kv_pending_review AS
SELECT t.tenant_id, t.key, t.revision AS test_revision, l.revision AS live_revision
FROM kv_entries t LEFT JOIN kv_entries l
  ON l.tenant_id=t.tenant_id AND l.key=t.key AND NOT l.manual
  AND (l.expires_at IS NULL OR l.expires_at > statement_timestamp())
WHERE t.manual AND (t.expires_at IS NULL OR t.expires_at > statement_timestamp());

CREATE TABLE kv_reviewed (
    tenant_id uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    key text COLLATE "C" NOT NULL,
    test_revision uuid NOT NULL,
    live_revision uuid,
    PRIMARY KEY (tenant_id, key)
);
