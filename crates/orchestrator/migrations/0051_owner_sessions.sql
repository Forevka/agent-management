-- The owner's own Claude Code sessions joined to the fleet (see `sessions`): one row per join
-- request, from the node's report through the owner's approval to the session leaving or being
-- handed off to a fleet run.
--
-- Safe for the previous release after a rollback. It never reads this table, and sends no
-- `SessionsWanted`, so its nodes report no joins and nothing new is bound. What a joined session
-- leaves behind in the tables it does read is kept harmless to it:
--  - a task the session held once it left (or was stopped) has no agent (`tasks.agent_id` null,
--    the holder kept here in `holds`), so the older release can neither deliver to it nor start a
--    run of it, let alone `--resume` the owner's interactive Claude session as a worker;
--  - the owner's Claude session id is never written into `tasks.session_id` while a session holds
--    the task (only a hand-off puts it there, to resume it on purpose), so a task an older release
--    takes for lost resumes at most the fleet's own earlier session of it, never the owner's.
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
    -- the node: the transcript must be a real file under the owner's Claude projects folder).
    session_id text,
    transcript_path text,
    -- The four letters the node made up for the request, shown on the approval card and printed
    -- by the session.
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
    ended_at timestamptz,
    -- The task made for the session when it joined, before it said what it works on: the only
    -- task `fleet session scope` may ever delete (and only while it holds nothing worth keeping).
    placeholder_task text,
    -- The agent the task had before the session took it over, given it back when the session
    -- moves on to other work.
    took_over_from text,
    -- The session left (or was stopped) and its task waits for the owner to come back to it: the
    -- task's own `agent_id` is cleared then, and this says who holds it.
    holds boolean not null default false,
    -- The fleet run that resumed the session after a hand-off, so its folder is used once.
    handoff_run text,
    -- A task whose fleet run the session's take-over stopped: scoping onto it again completes
    -- the take-over the owner already allowed, without asking again.
    cleared_task text
);
create index owner_sessions_run on owner_sessions (run_id);
create index owner_sessions_task on owner_sessions (task_id);
create index owner_sessions_agent on owner_sessions (agent_id);
