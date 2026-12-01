-- Conversations shared with one task, beyond the channels mapped to its project.
--
-- An agent reads only the feed channels mapped to its project (`feed_channels.project`), and no
-- direct message is ever mapped: an agent asked to answer a colleague's DM could not read it, nor
-- propose a reply there (2026-12-01). The orchestrator shares the conversation with the task
-- instead (`create-task --feed`, `feed share`), for that task only: its agent reads it and may
-- propose a reply into it, which the owner still approves word for word.
--
-- A new table, nothing backfilled: an older release ignores it, and agents then read what they
-- read before.
create table task_feeds (
    task_id         text not null references tasks(id) on delete cascade,
    source          text not null,
    conversation_id text not null,
    shared_by       text not null,
    created_at      timestamptz not null default now(),
    primary key (task_id, source, conversation_id)
);
