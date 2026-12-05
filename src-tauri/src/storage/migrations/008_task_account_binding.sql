-- 008_task_account_binding — the task→account binding column (T 3.4 /
-- FR-AC-07, FR-DL-05/06).
--
-- The `task` row gains `account_id`: the account whose session a
-- login-bound target (`my_likes` / `my_collections` /
-- `following_selection`) executes with — the DownloadTarget's identity
-- reference for the account kinds (task-model §2: 需登录态的目标种类).
--
-- NULL = unbound: every manual/public-caliber task (`single_work`,
-- `author_*`) and every task the account-deletion flow unbinds
-- (FR-AC-04-A2: 解绑后置 NULL, the task itself survives). The column
-- carries no foreign key: SQLite enforces REFERENCES only with
-- PRAGMA foreign_keys=ON (off here, same as 004), and the account row
-- lives in the Identity context's own table — the acquisition context
-- owns the reference, the deletion flow owns keeping it honest.
--
-- Pure SQL only: no BEGIN/COMMIT and no PRAGMA statements (the migration
-- runner owns the transaction).
ALTER TABLE task ADD COLUMN account_id TEXT;

-- The account-deletion preview scans by account_id (FR-AC-04-A2's
-- 受影响任务 list); user-scale row counts keep the plain index enough.
CREATE INDEX IF NOT EXISTS idx_task_account ON task(account_id);
