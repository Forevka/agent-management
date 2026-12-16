-- Refinement: a board per task where the owner and its agent gather what a piece of work needs
-- before it is planned (tickets, files, notes, a chat), the questionnaires the agent asks from it,
-- and the decisions the owner's answers make. All new tables and one nullable column, so the
-- previous release runs on this schema unchanged: it never reads them.

create table refine_boards (
    task_id    text primary key references tasks(id) on delete cascade,
    -- open | closed. A closed board stays readable.
    state      text not null default 'open',
    -- How many rounds of questions were started.
    round      integer not null default 0,
    opened_by  text not null,
    opened_at  timestamptz not null default now(),
    closed_at  timestamptz
);

-- What is on a board, where. `ref` names what a card shows (a ticket key, A-n, Q-n, D-n); a note
-- and an area have none. Positions are world coordinates of the canvas.
create table refine_cards (
    id         bigserial primary key,
    task_id    text not null references refine_boards(task_id) on delete cascade,
    -- ticket | attachment | item | decision | note | area
    kind       text not null,
    ref        text,
    title      text,
    body       text,
    x          real not null default 0,
    y          real not null default 0,
    w          real not null default 240,
    h          real not null default 120,
    area_id    bigint references refine_cards(id) on delete set null,
    -- owner | agent | orchestrator
    by         text not null,
    created_at timestamptz not null default now(),
    -- Taken off the board by the owner; kept so a sync does not put it back.
    removed_at timestamptz
);
create index refine_cards_task on refine_cards(task_id);
create unique index refine_cards_ref on refine_cards(task_id, ref) where ref is not null;

-- The chat beside the board: the owner's words to the agent, and the agent's replies.
create table refine_messages (
    id         bigserial primary key,
    task_id    text not null references refine_boards(task_id) on delete cascade,
    from_owner boolean not null,
    text       text not null,
    mentions   jsonb not null default '[]',
    round      integer not null default 0,
    created_at timestamptz not null default now()
);
create index refine_messages_task on refine_messages(task_id, id);

-- Each Start refinement, and the questionnaire it brought.
create table refine_rounds (
    id          bigserial primary key,
    task_id     text not null references refine_boards(task_id) on delete cascade,
    n           integer not null,
    started_at  timestamptz not null default now(),
    started_by  text not null,
    item_id     bigint references human_items(id) on delete set null,
    finished_at timestamptz,
    unique (task_id, n)
);

-- What the owner decided, one row per answered question (D-n). A change is a new row that the old
-- one points to (`superseded_by`): nothing is overwritten, so what an agent was told stays true
-- of its time.
create table decisions (
    id            bigserial primary key,
    task_id       text not null references tasks(id) on delete cascade,
    project       text not null,
    round         integer,
    item_id       bigint references human_items(id) on delete set null,
    q_index       integer,
    question      text not null,
    answer        text not null,
    option_label  text,
    recommended   boolean not null default false,
    by            text not null,
    note          text,
    superseded_by bigint references decisions(id) on delete set null,
    created_at    timestamptz not null default now()
);
create index decisions_task on decisions(task_id, id);

-- A questionnaire's answers in progress, kept on the server so they survive a reload or another
-- device. Null for every other item.
alter table human_items add column draft jsonb;
