-- The owner's Google Calendar: the calendars on their list and the events of the ones they show,
-- a copy `calendar` keeps from Google (see `calendar.rs`). New tables only, so the previous
-- release runs on this schema unchanged: it never reads them.
--
-- Both are kept from the brain's database reads (`db_read`): the owner's meetings, guests and
-- notes are theirs, and no agent reads them until the owner decides one should.

create table gcal_calendars (
    -- Google's calendar id (the owner's address for their own calendar).
    id                 text primary key,
    name               text not null default '',
    -- Google's colour for it, `#rrggbb`.
    color              text,
    -- owner | writer | reader | freeBusyReader
    role               text not null default 'reader',
    is_primary         boolean not null default false,
    -- Shown on the Calendar page and read from Google. Off, its events are dropped from the copy.
    chosen             boolean not null default true,
    -- The last read of its events, the last that worked, and the last that read everything in the
    -- window (the only kind that may drop an event the copy has and Google no longer lists).
    last_sync_at       timestamptz,
    last_ok_at         timestamptz,
    last_full_sync_at  timestamptz,
    last_error         text,
    -- Whether the last full read stopped at the cap, so nothing it did not see was dropped.
    truncated          boolean not null default false,
    created_at         timestamptz not null default now()
);
comment on table gcal_calendars is 'fleet:no-read: the owner''s own calendars; no agent reads them';

create table gcal_events (
    calendar_id        text not null references gcal_calendars(id) on delete cascade,
    -- Google's event id; an occurrence of a recurring event has its own (`<series>_<when>`).
    id                 text not null,
    etag               text,
    -- confirmed | tentative (cancelled events are dropped, never kept)
    status             text not null default 'confirmed',
    title              text not null default '',
    location           text,
    -- Plain text: Google's HTML descriptions are turned into text before they are kept.
    description        text,
    -- The text kept lost something of Google's own (formatting, a link, its end), so writing it
    -- back would lose that too: the page sends notes only when the owner changed them.
    description_lossy  boolean not null default false,
    -- A timed event's start and end; an all-day event's days instead, `end_date` the day after its
    -- last, as Google has it. Exactly one pair is set.
    start_at           timestamptz,
    end_at             timestamptz,
    start_date         date,
    end_date           date,
    time_zone          text,
    -- The series an occurrence belongs to.
    recurring_event_id text,
    -- [{email, name, response, self, organizer}]
    attendees          jsonb not null default '[]',
    organizer_email    text,
    organizer_self     boolean not null default false,
    -- The owner's answer when they are a guest: needsAction | accepted | tentative | declined.
    my_response        text,
    -- https links only.
    html_link          text,
    meet_link          text,
    -- When Google last changed it.
    updated_at         timestamptz,
    synced_at          timestamptz not null default now(),
    primary key (calendar_id, id)
);
comment on table gcal_events is 'fleet:no-read: the owner''s meetings, guests and notes; no agent reads them';

create index gcal_events_start_at on gcal_events (start_at) where start_at is not null;
create index gcal_events_start_date on gcal_events (start_date) where start_date is not null;
create index gcal_events_series on gcal_events (calendar_id, recurring_event_id)
    where recurring_event_id is not null;
