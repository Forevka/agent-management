-- Claude accounts per project (see `accounts`): which login a project's workers and planner run
-- under, a primary and an optional fallback, switched by the orchestrator as limits come and go.
--
-- Safe for the previous release after a rollback: new tables and nullable columns only. That
-- release knows none of this and runs every project under the node's own login, as it always
-- did; a node on this release refuses a run of a project that needs an account and is given none
-- (`ProjectAccounts`), which is what keeps a client's project off the owner's personal login.

create table claude_accounts (
    id bigserial primary key,
    name text not null unique,
    -- `personal`: the node's own login (one row, seeded below; no secret, limits per node).
    -- `token`: a `claude setup-token` OAuth token. `api_key`: an Anthropic API key.
    kind text not null check (kind in ('personal', 'token', 'api_key')),
    -- The token or key, sealed with the vault. Never read back by anyone but the spawn.
    secret bytea,
    -- What the board's chip says, and in which of the project colours.
    label text,
    color text,
    -- `ok`, `failing` (it refused a run: a bad or expired token), or `disabled` by the owner.
    state text not null default 'ok' check (state in ('ok', 'failing', 'disabled')),
    -- Out of usage (or of API credit) until then; fleet-wide, since a seat's limit is the
    -- account's, not the machine's. Unused for `personal`, whose limits stay per node.
    limited_until timestamptz,
    limited_at timestamptz,
    -- Why it is limited: `usage` or `credit`.
    limited_why text,
    -- Claude's last `rate_limit_info` for it, and when.
    usage jsonb,
    usage_at timestamptz,
    last_error text,
    -- Its own usage windows for the roadmap ("07:00,12:00,17:00" and their length); null: the
    -- fleet's (`FLEET_ROADMAP_SESSIONS`, `FLEET_ROADMAP_WINDOW_MINUTES`).
    sessions text,
    window_minutes int,
    created_at timestamptz not null default now(),
    updated_at timestamptz not null default now()
);
comment on column claude_accounts.secret is
    'fleet:no-read: a Claude OAuth token or API key, sealed; only a spawn decrypts it';

insert into claude_accounts (name, kind, label) values ('Personal', 'personal', 'Personal');

-- The project's primary account (null: Personal, as before) and its fallback (null: none; the
-- project's work waits when its primary is out). A row in use cannot be deleted.
alter table projects add column claude_account bigint references claude_accounts (id) on delete restrict;
alter table projects add column claude_fallback bigint references claude_accounts (id) on delete restrict;

-- The account a run signed in with (null: the node's own login, or a run before this release).
alter table runs add column claude_account bigint;
