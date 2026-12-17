ALTER TABLE assistant_jobs
    DROP CONSTRAINT assistant_jobs_kind_check,
    ADD CONSTRAINT assistant_jobs_kind_check CHECK (kind IN ('flow', 'color_scheme', 'guide')),
    ADD CONSTRAINT assistant_jobs_guide_readonly CHECK (kind <> 'guide' OR NOT allow_patch);
