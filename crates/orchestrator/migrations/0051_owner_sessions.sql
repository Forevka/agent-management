-- The owner's own Claude Code sessions joined to the fleet (see `sessions`): one row per join
-- request, from the node's report through the owner's approval to the session leaving or being
-- handed off to a fleet run.
--
-- Safe for the previous release after a rollback: a new table it never reads. A joined session
-- simply stops working there (that release sends no `SessionsWanted`, so nodes report no joins).
create table owner_sessions (
    id bigserial primary key,
    node_id text not null,
    -- The node's id for the request, echoed in its messages.
    request text not null unique,
    -- Where the session runs, and the `claude` process the node bound it to (with its start
    -- stamp, so a reused pid is never taken for it).
    cwd text not null,
    claude_pid bigint not null,
    pid_started bigint,
    -- Claude Code's session id and transcript, as the session reported them (hints, checked by
    -- the node: the transcript must exist under the owner's Claude projects folder).
    session_id text,
    transcript_path text,
    -- The four letters the session printed and the approval card shows.
    code text not null,
    state text not null default 'pending'
        check (state in ('pending', 'active', 'leaving', 'left', 'handed_off', 'refused', 'expired')),
    agent_id text,
    task_id text,
    run_id text,
    item_id bigint,
    -- The owner asked for a hand-off: once the interactive process exits, a fleet run resumes it.
    handoff boolean not null default false,
    created_at timestamptz not null default now(),
    ended_at timestamptz
);
create index owner_sessions_run on owner_sessions (run_id);
create index owner_sessions_task on owner_sessions (task_id);
create index owner_sessions_agent on owner_sessions (agent_id);
