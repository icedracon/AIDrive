-- Run by AIDrive Desktop after db/bootstrap.sql on every start: bootstrap.sql
-- sets aidrive_app's password only when it creates the role, and the app keeps
-- the password in its own data folder, so a lost or replaced file still works.
\set ON_ERROR_STOP 1
\getenv app_password AIDRIVE_APP_PASSWORD
ALTER ROLE aidrive_app PASSWORD :'app_password';
