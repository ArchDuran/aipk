-- The backfill of issue_descriptions_new was wrong: empty the new table and fill it again.
-- Nobody uses the new table yet.
BEGIN;
TRUNCATE TABLE issue_descriptions_new CASCADE;
INSERT INTO issue_descriptions_new (issue_id, body) SELECT id, description FROM issues;
COMMIT;
