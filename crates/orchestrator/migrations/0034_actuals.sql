-- What a ticket's work actually took, to hold against its estimate (see `estimates::actuals`).
-- All nullable or defaulted: the previous release neither reads nor writes them.

-- The time Claude spent working in a run: the sum of its turns' `duration_ms`. Wall time between
-- a run's start and end includes idling and waiting; this does not.
alter table runs add column active_ms bigint;
-- The node's five-hour window as the run saw it: the utilization (0..1) of its first and last
-- `rate_limit_event`, and when that window resets. Shared by every run on the node at the time,
-- so only a run alone on its node says what it used.
alter table runs add column window_first float8;
alter table runs add column window_last float8;
alter table runs add column window_resets_at timestamptz;
-- What the run used of windows that reset while it ran (first to last reading of each).
alter table runs add column window_prior float8;

-- When a task finished (completed, or failed): `updated_at` moves on with any later edit.
alter table tasks add column finished_at timestamptz;

-- When a step of the checklist was ticked off, so the time a task took can be told apart by step.
alter table milestones add column done_at timestamptz;
