-- Feature owners (`features`): an agent that takes a feature ticket (an epic, or a story whose
-- work is split into tickets), proposes a plan the owner approves once (members, dependencies,
-- waves, parallelism, branching), and from then on runs, steers and reviews those tickets.
--
-- A feature is its feature owner's task (`tasks.kind = 'feature'`), so these tables hang off the
-- task. Everything here is new: the previous release neither reads nor writes these tables, and
-- the columns added to existing tables are nullable, so its inserts that do not name them still
-- work after a rollback. Nothing here holds a credential.

create table features (
    task_id text primary key references tasks(id) on delete cascade,
    project text not null,
    -- The feature's own ticket (`BIOINS-6248`).
    root_key text not null,
    -- planning: its plan not approved yet; active: running its tickets; dormant: its tickets
    -- done, asleep as the owner of its area until work is routed to it; retired: stopped.
    state text not null default 'planning',
    -- What part of the system it owns, in words and paths, for routing work to it.
    area text not null default '',
    code_paths text[] not null default '{}',
    labels text[] not null default '{}',
    -- How its tickets land: one MR each, or a feature branch (its approved plan's).
    branching jsonb,
    -- The approved plan (`features::Spec`), its version, and the draft awaiting approval.
    plan jsonb,
    plan_version integer not null default 0,
    draft jsonb,
    draft_at timestamptz,
    -- The plan item the owner approved it with, and the first day of the fleet sprint that was
    -- current then: a plan names sprints from there (`current`, `next`, `+N`).
    approved_item bigint,
    approved_at timestamptz,
    approved_sprint_start date,
    created_by text not null default 'owner',
    created_at timestamptz not null default now(),
    updated_at timestamptz not null default now(),
    retired_at timestamptz
);

-- Every plan it has had: approved by the owner, re-planned by itself (same tickets), or a
-- change the owner approved (tickets added or dropped). What its page shows as history.
create table feature_plans (
    id bigserial primary key,
    feature_task text not null references features(task_id) on delete cascade,
    version integer not null,
    spec jsonb not null,
    kind text not null,
    by_whom text not null,
    item_id bigint,
    at timestamptz not null default now()
);
create index feature_plans_of on feature_plans (feature_task, version);

-- Its tickets. `mine`: assigned to the owner's own Jira account, so the feature owner may run
-- it (worked out by the orchestrator, never taken from the agent). A ticket belongs to one live
-- feature at a time.
create table feature_members (
    feature_task text not null references features(task_id) on delete cascade,
    project text not null,
    jira_key text not null,
    mine boolean not null default false,
    wave integer not null default 0,
    position integer not null default 0,
    -- Which fleet sprint the plan puts it in: 0 the current one, 1 the next, and so on.
    sprint_target integer,
    -- planned (in the plan, not placed yet), held (on the roadmap, waiting for its blockers),
    -- released (its blockers done, free to start in its window), started, done, dropped.
    state text not null default 'planned',
    task_id text,
    why text not null default '',
    added_item bigint,
    updated_at timestamptz not null default now(),
    primary key (feature_task, jira_key)
);
create unique index feature_members_one_feature on feature_members (project, jira_key)
    where state <> 'dropped';

-- What waits on what, with the reason. `outside`: the blocker is someone else's ticket.
create table feature_deps (
    feature_task text not null references features(task_id) on delete cascade,
    jira_key text not null,
    on_key text not null,
    why text not null default '',
    outside boolean not null default false,
    primary key (feature_task, jira_key, on_key)
);

-- Others' tickets it waits on, watched rather than worked.
create table feature_outside (
    feature_task text not null references features(task_id) on delete cascade,
    jira_key text not null,
    who text not null default '',
    why text not null default '',
    last_status text,
    nudged_at timestamptz,
    primary key (feature_task, jira_key)
);

-- A member's request held for its feature owner (decided in a later release): stored with
-- `route = 'triage'`, so a release that does not know this column shows it to the owner as any
-- triage item it never decided.
alter table human_items add column feature_task text;
alter table human_items add column feature_passed_at timestamptz;

-- A roadmap ticket placed by a feature's plan.
alter table roadmap_items add column feature_task text;
