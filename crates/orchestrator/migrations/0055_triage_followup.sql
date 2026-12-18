-- A follow-up on review work already underway ("I resolved the comments on !1223") is its own
-- triage decision: routed to the open task that reviews it, so the re-review is not left to the
-- owner's memory (see `followups.rs`). Recorded apart from `escalate`, which the escalation caps
-- count.
--
-- The new check is added under a name of its own before the old one goes, so applying this twice
-- fails loudly ("already exists") instead of silently doing it again.
alter table secretary_triage add constraint secretary_triage_decision_kinds
    check (decision in ('ignore', 'note', 'todo', 'escalate', 'followup'));
alter table secretary_triage drop constraint secretary_triage_decision_check;
