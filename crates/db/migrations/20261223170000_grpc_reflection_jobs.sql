-- The same transient queue loads gRPC service definitions through reflection.
ALTER TABLE graphql_schema_jobs
    ADD COLUMN kind text NOT NULL DEFAULT 'graphql' CHECK (kind IN ('graphql', 'grpc'));
