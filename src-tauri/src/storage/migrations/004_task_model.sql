-- 004_task_model — Task/Run/Item persistence (T 2.1, FR-SC-01).
--
-- Table mapping per domain/task-model.md §7:
--   DownloadTask      → task               (target/options/trigger serialized)
--   DownloadRun       → run                (statistics + terminal state)
--   DownloadItem      → run_item           (failure reason enum-coded)
--   IncrementalCursor → incremental_cursor ((task_id) → cursor value)
--
-- The incremental_cursor table is created now to complete the §7 mapping;
-- its read/write behavior lands with T 2.5 (游标只在 Run 终态时持久化).
-- ASSUMPTION (T 2.1): reserving the table keeps the §7 mapping complete
-- without pre-implementing TSK-14/15's dedup logic.
--
-- Trigger fields are reserved for Phase 3 (Interval/Idle): T 2.1 writes
-- 'manual' only and never constructs a scheduled trigger. schedule_json
-- stays NULL for manual tasks.
--
-- Pure SQL only: no BEGIN/COMMIT and no PRAGMA statements (the migration
-- runner owns the transaction). REFERENCES clauses are documentation —
-- SQLite enforces them only with PRAGMA foreign_keys=ON, which this app
-- does not set; the engine layer owns the invariants.
CREATE TABLE IF NOT EXISTS task (
    id               INTEGER PRIMARY KEY,
    created_at       TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    -- DownloadTarget (UL #5): kind + platform + identity. Nullable until
    -- the first run's parse resolves them — the J1 paste flow creates the
    -- task from a raw URL (source_url) before anything is parsed.
    target_kind      TEXT,
    platform         TEXT,
    target_work_id   TEXT,
    target_author_id TEXT,
    -- The raw input the task was created from (J1: the pasted URL).
    source_url       TEXT NOT NULL,
    -- DownloadOptions (UL #10): the frozen configuration snapshot, JSON.
    options_json     TEXT NOT NULL,
    -- Trigger (UL #7): 'manual' in T 2.1; Phase 3 adds interval/idle.
    trigger_kind     TEXT NOT NULL DEFAULT 'manual',
    -- Schedule parameters (Phase 3): NULL for manual tasks.
    schedule_json    TEXT,
    -- Task state machine (task-model §3.1): active / disabled.
    state            TEXT NOT NULL DEFAULT 'active' CHECK (state IN ('active', 'disabled'))
);

CREATE INDEX IF NOT EXISTS idx_task_state ON task(state);

CREATE TABLE IF NOT EXISTS run (
    id          INTEGER PRIMARY KEY,
    task_id     INTEGER NOT NULL REFERENCES task(id),
    queued_at   TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    -- Set when the run starts executing (queued → running).
    started_at  TEXT,
    -- Set when the run reaches a terminal state.
    finished_at TEXT,
    -- Run state machine (task-model §3.2).
    state       TEXT NOT NULL CHECK (state IN ('queued', 'running', 'finishing',
                                                'succeeded', 'partial', 'failed', 'cancelled')),
    -- Terminal failure reason (the errors.* code vocabulary) for failed
    -- runs: a run-level block (parse failure, …) or the judged terminal.
    failure_code TEXT,
    -- Statistics (§7: "run 含统计"), refreshed from run_item aggregation
    -- after every item transition; the aggregation is the source of truth.
    total_items     INTEGER NOT NULL DEFAULT 0,
    succeeded_count INTEGER NOT NULL DEFAULT 0,
    skipped_count   INTEGER NOT NULL DEFAULT 0,
    failed_count    INTEGER NOT NULL DEFAULT 0,
    rejected_count  INTEGER NOT NULL DEFAULT 0,
    -- Total item retry backjumps (failed → fetching_meta) inside this run:
    -- SUM(run_item.attempt_count). FR-SC-01: 重试计入 Run 统计.
    retry_count     INTEGER NOT NULL DEFAULT 0
);

-- TSK-02 (任务级互斥): at most one non-terminal run per task. The engine
-- checks-then-inserts under its spawn lock; this partial unique index is
-- the database-side backstop that makes the invariant hold even if a
-- future entry point forgets the lock.
CREATE UNIQUE INDEX IF NOT EXISTS idx_run_task_nonterminal
    ON run(task_id) WHERE state IN ('queued', 'running', 'finishing');

CREATE INDEX IF NOT EXISTS idx_run_task ON run(task_id);

CREATE TABLE IF NOT EXISTS run_item (
    id        INTEGER PRIMARY KEY,
    run_id    INTEGER NOT NULL REFERENCES run(id),
    -- The work's global key (UL #1): (platform, work_id).
    platform  TEXT NOT NULL,
    work_id   TEXT NOT NULL,
    -- Item state machine (task-model §3.3).
    state     TEXT NOT NULL CHECK (state IN ('pending', 'fetching_meta', 'downloading',
                                              'succeeded', 'skipped', 'rejected', 'failed')),
    -- How many times this item went failed → fetching_meta (the retry
    -- backjump counter; the item-level budget is 3 — task-model §3.3).
    attempt_count INTEGER NOT NULL DEFAULT 0,
    -- Failure reason (the errors.* code vocabulary) while the item is
    -- rejected/failed; NULL otherwise.
    failure_code  TEXT,
    created_at    TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE INDEX IF NOT EXISTS idx_run_item_run ON run_item(run_id);
-- One work appears at most once per run (a retry re-executes the existing
-- row; duplicates inside one run are an engine bug, not a state to store).
CREATE UNIQUE INDEX IF NOT EXISTS idx_run_item_work ON run_item(run_id, platform, work_id);

CREATE TABLE IF NOT EXISTS incremental_cursor (
    task_id      INTEGER PRIMARY KEY REFERENCES task(id),
    cursor_value TEXT NOT NULL,
    updated_at   TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
