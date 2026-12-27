-- The Incus project of the instance a job is about. Null: `default`, or the
-- job is about no instance.
ALTER TABLE jobs ADD COLUMN project TEXT;
