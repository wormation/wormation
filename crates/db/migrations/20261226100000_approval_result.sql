-- Commit the new enum value before the constraints that consume it.
ALTER TYPE approval_status ADD VALUE 'custom';
