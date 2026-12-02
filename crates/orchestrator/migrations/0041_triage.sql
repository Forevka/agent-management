-- Telegram as a channel to one orchestrator: the triage session that stands between agents and the
-- owner, its standing orders, and the cards it composes (see `triage.rs`, `policy.rs`,
-- `speech.rs`). Additions only: the previous release runs on this schema and ignores all of it.

-- Who decides an item: 'triage' when the triage session does (it answers it or composes a card);
-- null when it goes straight to the owner, as every item did before.
alter table human_items add column route text;
-- When a card first showed it to the owner.
alter table human_items add column carded_at timestamptz;
-- The task an item is about when it belongs to none, so that the task ending leaves it open (an
-- agent's proposed reply, merge request reply or deliverable).
alter table human_items add column about_task text;
create index human_items_triage_open
    on human_items (id) where state = 'open' and route = 'triage';

-- A card the triage session composed for the owner: one or more items, its own words, and the
-- options it offers, each mapping items to answers.
create table triage_cards (
    id bigserial primary key,
    project text not null,
    items bigint[] not null,
    text text not null default '',
    options jsonb not null default '[]',
    -- open, answered, closed (every item settled otherwise), withdrawn
    state text not null default 'open',
    tg_msg bigint,
    -- 'triage', or 'fallback' when the orchestrator carded an item triage had not decided in time
    created_by text not null default 'triage',
    reminded_at timestamptz,
    reminders int not null default 0,
    answer jsonb,
    created_at timestamptz not null default now(),
    closed_at timestamptz
);

-- What the triage session is told, in order: built into one batch when it is next sent, and marked
-- sent only once delivered.
create table triage_events (
    id bigserial primary key,
    kind text not null,
    item_id bigint,
    card_id bigint,
    project text,
    text text not null default '',
    created_at timestamptz not null default now(),
    sent_at timestamptz
);
create index triage_events_unsent on triage_events (id) where sent_at is null;

-- The owner's standing orders: what the triage session may settle without them. One fleet-wide
-- ('' scope) and one per project (its slug).
create table triage_policy (
    scope text primary key,
    text text not null default '',
    updated_at timestamptz not null default now(),
    updated_by text not null default 'owner'
);
create table triage_policy_log (
    id bigserial primary key,
    scope text not null,
    before text not null,
    after text not null,
    by text not null,
    item_id bigint,
    at timestamptz not null default now()
);
