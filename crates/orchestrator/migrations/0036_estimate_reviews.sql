-- The planner reviews its own estimate once the ticket's work is over (see `planner`): the
-- orchestrator's measured numbers, its mechanical verdict, and the planner's words on why planned
-- and actual differ. A new table only: the previous release never reads it.
create table estimate_reviews (
    id                   bigserial primary key,
    project              text not null,
    jira_key             text not null,
    -- the implementation task whose work is measured, reviewed once
    impl_task_id         text not null unique,
    -- the planner's estimate task, whose session is resumed for the review
    planner_task_id      text,
    -- the estimate the work started from: the newest one given before it started
    baseline_id          bigint references ticket_estimates (id),
    -- what the work took, as `estimates::actuals` measured it when the review was made
    actual               jsonb not null,
    -- on | under | over | mixed, from the tokens and the active time; null when the estimate
    -- named neither
    verdict              text,
    -- pending | sent | done | failed
    state                text not null default 'pending',
    attempts             int not null default 0,
    sent_at              timestamptz,
    -- the planner's own words
    reason               text,
    lesson               text,
    -- scope | codebase | tooling | unclear_ticket | owner_waits | estimate_off | other
    cause                text,
    hindsight_complexity smallint check (hindsight_complexity between 1 and 5),
    hindsight_effort     smallint check (hindsight_effort between 1 and 5),
    reviewed_at          timestamptz,
    created_at           timestamptz not null default now()
);
create index estimate_reviews_ticket on estimate_reviews (project, jira_key);
create index estimate_reviews_planner on estimate_reviews (planner_task_id);
