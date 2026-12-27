-- An account from before alert emails need a verified email keeps getting them.
-- No one has proved an email at 0, so 0 is an email that is assumed and never proved.
UPDATE user
SET email_verified = 0
WHERE email_verified IS NULL;
