-- Asking for a ticket's estimate, and whether an answer came (see `estimates::ask`). One row per
-- ticket: its latest ask. Lets the page say a ticket is being estimated (and for how long), lets
-- the fleet ask again when nobody answered, and stops it asking about the same ticket twice.
create table estimate_requests (
    project      text not null,
    jira_key     text not null,
    -- asked | done | failed (asked a few times, no answer) | dropped (the ticket left the roadmap)
    state        text not null default 'asked',
    -- planner | brain
    asked_of     text not null,
    -- owner (the page's button) | roadmap (a ticket new to the roadmap) | retry
    requested_by text not null,
    -- how many times it was asked since the last ask the owner (or the roadmap) started
    attempts     int not null default 1,
    asked_at     timestamptz not null default now(),
    answered_at  timestamptz,
    primary key (project, jira_key)
);
create index estimate_requests_open on estimate_requests (asked_at) where state = 'asked';
