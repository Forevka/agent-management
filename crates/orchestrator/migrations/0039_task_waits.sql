-- What a task waits on outside the fleet, from someone who is not the owner: a teammate's code
-- review, a business analyst's validation, a reply. The board's External approval column.
--
-- One row per task, replaced when it changes and deleted when it is cleared. A row only counts
-- while its task is open and was set after the task last finished (`tasks.finished_at`), so a
-- task that is finished and later resumed never shows a wait from its earlier round. A new table
-- with no backfill: the previous release never reads it.
create table task_waits (
    task_id text primary key references tasks(id) on delete cascade,
    -- `cr`, `ba`, `qa`, `merge`, `reply`, `access` or `other`. Text, like `task_links.kind`, so
    -- a kind added later needs no migration.
    kind    text not null,
    -- Whom and what for, in a line: "!940, Alice reviews".
    note    text not null default '',
    -- `owner`, `orchestrator`, or the agent's id.
    set_by  text not null,
    -- When the wait began. Kept while only the note changes.
    since   timestamptz not null default now()
);
