-- Add host battery level (0 to 1) to metrics history. Null for hosts without a
-- battery or older agents.

ALTER TABLE host_samples ADD COLUMN battery REAL;
ALTER TABLE host_samples_5m ADD COLUMN battery REAL;
ALTER TABLE host_samples_5m ADD COLUMN battery_n INTEGER NOT NULL DEFAULT 0;
ALTER TABLE host_samples_5m ADD COLUMN battery_max REAL;
