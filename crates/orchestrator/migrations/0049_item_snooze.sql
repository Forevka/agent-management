-- Snoozing an agent's open item (see `snooze`): the owner says it can wait, and its reminders
-- stay quiet until then. `snooze_told` is whether its agent was told it waits (once per item).
--
-- Safe for the previous release after a rollback: both columns are nullable or defaulted, and an
-- older release simply ignores them (it reminds of a snoozed item as before).
alter table human_items add column snoozed_until timestamptz;
alter table human_items add column snooze_told boolean not null default false;
