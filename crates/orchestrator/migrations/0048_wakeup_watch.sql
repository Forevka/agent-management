-- Watches (see `wakeups`): a wakeup the node checks instead of the agent. Its spec (the command,
-- where it runs, the conditions, how often) is `watch`; `kind` is 'watch'.
--
-- Safe for the previous release after a rollback: the column is nullable, and the kind check is
-- only widened. That release reads a 'watch' row as a condition with no script, which it never
-- fires, so the row waits until it expires and then wakes its agent as any expired wakeup does.
alter table wakeups add column watch jsonb;

alter table wakeups drop constraint wakeups_kind_check;
alter table wakeups add constraint wakeups_kind_check
    check (kind in ('timer', 'script', 'watch'));
