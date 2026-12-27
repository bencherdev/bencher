UPDATE user
SET email_verified = NULL
WHERE email_verified = 0;
