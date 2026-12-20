-- The last TOTP time step accepted for the user; a code is only good once.
ALTER TABLE users ADD COLUMN last_totp_step INTEGER;
