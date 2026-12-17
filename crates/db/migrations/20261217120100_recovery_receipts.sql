CREATE TABLE recovery_receipts (
    archive_id uuid PRIMARY KEY REFERENCES recovery_operations(id),
    source_id uuid NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    retain_until timestamptz NOT NULL DEFAULT clock_timestamp()+interval '7 days',
    file_size bigint NOT NULL CHECK (file_size>0),
    digest bytea NOT NULL CHECK (octet_length(digest)=32),
    manifest jsonb NOT NULL
);
