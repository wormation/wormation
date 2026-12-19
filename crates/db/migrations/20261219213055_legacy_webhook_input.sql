-- Raw /hooks JSON can itself have all five Webhook request fields.
-- Record the ingress decision once, including across worker reclaims.
ALTER TABLE runs ADD COLUMN legacy_webhook_input boolean NOT NULL DEFAULT false;
