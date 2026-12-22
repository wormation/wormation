ALTER TABLE credential_jobs ADD COLUMN model_list_purpose text
    CHECK (model_list_purpose IS NULL OR
           (kind = 'models' AND model_list_purpose IN ('chat', 'embedding', 'decision')));
