-- Planner sessions (see `planner`): a read-only Claude session per roadmap ticket that reads the
-- ticket and the project's code and estimates it. All nullable or defaulted, with no backfill:
-- the previous release neither reads nor writes any of it.

-- What kind of work a task is: null for the fleet's ordinary work, `estimate` for a planner's
-- session. An estimate task has no Telegram topic, no F-key and no ticket link, and is left out
-- of every list of work.
alter table tasks add column kind text;

-- One planner session per ticket. A request waits here (`pending`) until a node level with this
-- release and the project's planner are both free, and only then becomes a task: a queued task
-- would be run by an older release as an ordinary worker, unsealed.
create table estimate_sessions (
    project    text not null,
    jira_key   text not null,
    -- the estimate task, once there is one
    task_id    text unique,
    -- pending | running | done | failed | brain (handed to the orchestrator's brain instead)
    state      text not null default 'pending',
    -- how many runs it was given (the first, and at most one nudge)
    attempts   int not null default 0,
    created_at timestamptz not null default now(),
    updated_at timestamptz not null default now(),
    primary key (project, jira_key)
);
