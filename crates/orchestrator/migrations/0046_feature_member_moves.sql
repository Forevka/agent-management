-- The owner moves a feature's tickets between sprints (the feature's page, or the roadmap), starts
-- one without waiting for its blockers, or takes one off the plan (`features::owner_move`).
--
-- `sprint_pin`: the first day of the fleet sprint the owner put the ticket in, which outranks
-- both the plan's sprint and the ticket's Jira sprint. `start_now`: released as soon as it is on
-- the current sprint, whatever it waits on. Both are new and nullable or defaulted, so the
-- previous release, which neither reads nor writes them, still inserts members after a rollback
-- (it then places tickets by the plan's sprints alone). No row changes here, and nothing holds a
-- credential.
alter table feature_members add column sprint_pin date;
alter table feature_members add column start_now boolean not null default false;
