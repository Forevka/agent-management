-- Standing rules for agents (see `agent_rules`): how the owner wants the work done, for one
-- project or for every project, given to every agent session in its instructions. Before this
-- the brain had nowhere to keep "always resolve the MR threads you finished", and made a daily
-- job of it (Q-120).
--
-- A new table only: the previous release never reads it.
create table agent_rules (
    id          bigserial primary key,
    -- null: every project.
    project     text,
    text        text not null,
    -- The owner's own words the rule was recorded from, when the brain recorded it.
    source      text,
    -- owner | owner (via brain) | owner (approved)
    added_by    text not null,
    created_at  timestamptz not null default now(),
    removed_at  timestamptz,
    removed_by  text,
    -- The orchestrator's post that showed the owner a rule the brain recorded, with its Undo.
    tg_msg      bigint
);
create index agent_rules_active on agent_rules (project) where removed_at is null;
