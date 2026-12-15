-- Buttons the owner taps instead of typing (Telegram).
--
-- The ticks of a pick-several question an agent asked (`fleet agent ask --multi`) or a single
-- multiple-choice `AskUserQuestion`, kept while the owner ticks and unticks before Submit. Null
-- until the first tick; an older release never reads it.
alter table human_items add column picked int[];

-- Choices under the orchestrator's own messages (`fleet agent reply --option`): one tap, or ticks
-- and Submit with `multi`, reaching the brain as the owner's message. A table of its own, which an
-- older release ignores after a rollback (its buttons then answer "unknown button").
create table owner_choices (
    id          bigserial primary key,
    -- Where it was posted: null is General; a project's "needs you" names the project.
    project     text,
    tg_msg      bigint,
    -- The message as posted (HTML), shown again with what was picked once it is answered.
    html        text not null,
    options     jsonb not null,
    multi       boolean not null default false,
    picked      int[] not null default '{}',
    -- open, answered, expired, or failed (Telegram refused the message).
    state       text not null default 'open',
    created_at  timestamptz not null default now(),
    answered_at timestamptz
);
