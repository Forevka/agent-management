-- Snoozing an agent's open request (see `snooze`): the owner says it can wait, and its reminders
-- stay quiet until then. `snooze_told` is whether its agent was told it waits (once per item);
-- `reminder_msg` is its latest reminder, the one that carries the snooze buttons (an earlier
-- one loses them when a new one is sent, and the latest is retired with the request's copies).
--
-- Safe for the previous release after a rollback: every column is nullable or defaulted, and an
-- older release ignores them. A snooze in force still holds there, since a snooze moves
-- `reminded_at`, which the older reminder query honours.
alter table human_items add column snoozed_until timestamptz;
alter table human_items add column snooze_told boolean not null default false;
alter table human_items add column reminder_msg bigint;
