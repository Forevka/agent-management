-- What a triage event stands for, for the code that takes it back when triage never reads it: a
-- `jira` event names its roadmap item and move, so the roadmap makes the fixed move itself while
-- triage is off or cannot run (see `triage::jira_back`).
--
-- A nullable column only: the previous release neither writes nor reads it.
alter table triage_events add column data jsonb;
