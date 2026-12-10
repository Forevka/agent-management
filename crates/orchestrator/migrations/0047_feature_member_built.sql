-- A feature's ticket its feature owner built itself, in the feature's branch (`fleet agent feature
-- built`): state `built`, with where and at which commit, as the agent says (a claim the
-- orchestrator cannot check, like a link). The roadmap starts no task for it, what waits on it goes
-- ahead, and it is `done` once its Jira ticket is.
--
-- Add-only and nullable, so the release before still inserts and updates these rows after a
-- rollback; it leaves a `built` ticket where it is (it neither releases nor finishes it), and
-- `feature_plans.kind` gains the value `branching`, which it only ever reads back as text.
-- Nothing here holds a credential.

alter table feature_members add column built_at timestamptz;
alter table feature_members add column built_repo text;
alter table feature_members add column built_branch text;
alter table feature_members add column built_commit text;
alter table feature_members add column built_note text;
