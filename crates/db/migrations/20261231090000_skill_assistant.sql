ALTER TABLE assistant_jobs
    DROP CONSTRAINT assistant_jobs_kind_check,
    ADD CONSTRAINT assistant_jobs_kind_check CHECK (kind IN ('flow', 'color_scheme', 'guide', 'skill')),
    ADD CONSTRAINT assistant_jobs_skill_readonly CHECK (kind <> 'skill' OR (flow_id IS NULL AND NOT allow_patch));
