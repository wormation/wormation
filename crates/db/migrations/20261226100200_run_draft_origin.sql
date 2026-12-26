-- Historical runs without a revision have unknown provenance. Comparing with
-- today's draft cannot tell whether the submitted graph was saved at the time.
ALTER TABLE runs ADD COLUMN unsaved_draft boolean;
