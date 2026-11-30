-- Every estimate a ticket was given, newest last: by the planner, the brain, the owner or the
-- agent working on it. Keyed by the ticket, not by a sprint's roadmap item, so an estimate
-- follows a ticket from sprint to sprint and the first one stays to be compared with what the
-- work took. `roadmap_items.usage` stays the planner's number (a share of one five-hour window,
-- which the previous release reads) and is written with each estimate.
create table ticket_estimates (
    id          bigserial primary key,
    project     text not null,
    jira_key    text not null,
    -- planner | brain | owner | worker
    source      text not null,
    -- who: an agent id, 'orchestrator', 'owner'
    actor       text not null,
    -- the session that gave it (a planner's, or the worker's own task)
    task_id     text,
    -- how hard it is to understand, design and untangle (1 mechanical .. 5 unknowns)
    complexity  smallint check (complexity between 1 and 5),
    -- how long an agent works on it (1 up to half an hour .. 5 more than a day)
    effort      smallint check (effort between 1 and 5),
    -- story points: the Fibonacci number of complexity + effort (see `estimates::points`)
    points      smallint,
    -- forecast: fresh tokens (input, output, cache writes) and agent working minutes
    tokens      bigint,
    minutes     int,
    -- the share of one five-hour window the plan pours, in percent
    usage       int not null,
    -- low | medium | high
    confidence  text,
    rationale   text,
    created_at  timestamptz not null default now()
);
create index ticket_estimates_ticket on ticket_estimates (project, jira_key, id desc);
