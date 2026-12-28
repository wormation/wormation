-- Installation metadata only. A worker capable of recording detailed usage
-- sets this once, even when there have been no requests. Legacy writes are
-- detected separately per tenant and month.
CREATE TABLE ai_reporting_cutover (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    started_at timestamptz NOT NULL DEFAULT now()
);
