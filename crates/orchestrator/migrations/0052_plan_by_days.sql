-- The roadmap plans by days, per project, instead of in the fleet's own sprints (see `roadmap`).
--
-- A ticket has one live row on the roadmap (`sprint_id` null), placed on a day and a window of
-- that day (`plan_on`, `plan_session`) and, once it starts, where it started (`started_on`,
-- `started_session`). How far ahead a project plans is its own setting (`projects.roadmap_days`,
-- null or 0: planning off). A feature's ticket may wait for a day the owner set
-- (`feature_members.not_before`).
--
-- Add-only, and safe for the previous release after a rollback: every new column is nullable, and
-- `sprint_id` only loses its `not null`. That release reads the roadmap one fleet sprint at a time
-- (`where sprint_id = $1`), so it never sees a live row: its own sync suggests the owner's tickets
-- again in its sprint as `new`, and nothing starts until the owner approves them again. The old
-- columns stay, unused, so it still finds them.
--
-- This touches existing rows (dry-run it against a copy of the live database first):
-- 1. projects with a Jira and rows on the roadmap plan 7 days ahead; every other project's
--    planning is off;
-- 2. each ticket's row in an open fleet sprint (the current one or a later one) becomes its live
--    row: the started one if one started, else one the owner approved (or a feature holds), else
--    the current sprint's, else the newest; a placement
--    by hand (`pinned_day`, `pinned_session`) becomes a date and a window, and one the owner
--    approved into a later sprint without placing it goes on that sprint's first window, two a
--    day from its first day, so it does not start before that sprint would have begun. Where a row started is
--    worked out when it is read, from `started_at` in the fleet's own windows, since the window
--    count is configuration (`FLEET_ROADMAP_SESSIONS`) this file cannot know. Rows of sprints
--    that are over, and the other rows of a ticket that had two, stay as they were: history;
-- 3. a feature's ticket the owner moved into a later sprint waits for that sprint's first day,
--    and one its plan put in a later sprint (and nobody moved) waits for that sprint's first day,
--    counted in sprints as long as the one its plan was approved in (14 days when that one is
--    gone), unless the owner moved it, or for its Jira sprint's
--    first day when that comes sooner (as before: the sooner of the two). One whose Jira sprint is
--    active now waits for nothing. The Jira sprint is read from the fleet's copy of Jira
--    (`jira_issues`, `jira_sprints`), which is what the release before this one read too;
-- 4. open sprint plan cards are withdrawn: the owner plans tickets on the roadmap page now.
--
-- "Today" is the fleet's own day, in Europe/Kyiv: the zone is configuration (`FLEET_TIMEZONE`),
-- which a migration cannot read, and this is the zone the fleet runs in.

alter table projects add column roadmap_days integer;
comment on column projects.roadmap_days is
    'How many days ahead the roadmap plans this project; null or 0: planning off.';

alter table roadmap_items alter column sprint_id drop not null;
alter table roadmap_items add column plan_on date;
alter table roadmap_items add column plan_session integer;
alter table roadmap_items add column started_on date;
alter table roadmap_items add column started_session integer;

alter table feature_members add column not_before date;

-- 1.
update projects p set roadmap_days = 7
 where p.jira_key is not null
   and exists (select 1 from roadmap_items r where r.project = p.slug);

-- 2.
with live as (
    select distinct on (r.jira_key) r.id, s.starts_on
      from roadmap_items r join sprints s on s.id = r.sprint_id
     where s.ends_on > (now() at time zone 'Europe/Kyiv')::date
     order by r.jira_key, (r.state = 'started') desc, (r.state in ('approved', 'held')) desc,
              (s.starts_on <= (now() at time zone 'Europe/Kyiv')::date) desc, s.starts_on desc,
              r.id desc
),
-- Approved into a later sprint and not placed: from that sprint's first day on, two a day in its
-- first window (a placement is booked whatever the window holds, so a sprint's worth placed on one
-- window would all start together), in the order they waited in.
ahead as (
    select live.id,
           row_number() over (partition by live.starts_on order by r.position, r.id) as rn
      from live join roadmap_items r on r.id = live.id
     where r.state = 'approved' and r.feature_task is null
       and (r.pinned_day is null or r.pinned_session is null)
       and live.starts_on > (now() at time zone 'Europe/Kyiv')::date
)
update roadmap_items r
   set sprint_id = null,
       plan_on = case when r.pinned_day is not null and r.pinned_session is not null
                      then live.starts_on + r.pinned_day
                      when ahead.id is not null
                      then live.starts_on + ((ahead.rn - 1) / 2)::int end,
       plan_session = case when r.pinned_day is not null and r.pinned_session is not null
                           then r.pinned_session
                           when ahead.id is not null then 0 end
  from live left join ahead on ahead.id = live.id
 where r.id = live.id;

create unique index roadmap_items_live on roadmap_items (jira_key) where sprint_id is null;

-- 3.
update feature_members set not_before = sprint_pin
 where sprint_pin is not null and sprint_pin > (now() at time zone 'Europe/Kyiv')::date
   and state not in ('done', 'dropped');
with due as (
    select m.feature_task, m.jira_key,
           case when sp.state = 'future' and sp.starts_at is not null
                then least((f.approved_sprint_start + m.sprint_target * len.days)::date,
                           (sp.starts_at at time zone 'Europe/Kyiv')::date)
                else (f.approved_sprint_start + m.sprint_target * len.days)::date end as day
      from feature_members m
      join features f on f.task_id = m.feature_task
      -- The sprints' length, from the sprint the plan was approved in (14 days when it is gone).
      cross join lateral (
          select coalesce((select s.ends_on - s.starts_on from sprints s
                            where s.starts_on = f.approved_sprint_start limit 1), 14) as days) len
      left join jira_issues i on i.project = m.project and i.jira_key = m.jira_key
                             and i.gone_at is null
      left join jira_sprints sp on sp.site = i.site and sp.sprint_id = i.sprint_id
     where m.not_before is null
       -- One the owner moved (into the current sprint, say) is where they put it.
       and m.sprint_pin is null
       and f.approved_sprint_start is not null and m.sprint_target is not null
       and m.state not in ('done', 'dropped', 'built', 'started')
       and sp.state is distinct from 'active'
)
update feature_members m set not_before = due.day
  from due
 where m.feature_task = due.feature_task and m.jira_key = due.jira_key
   and due.day > (now() at time zone 'Europe/Kyiv')::date;

-- 4.
update human_items
   set state = 'cancelled',
       answer = coalesce(answer, '{}'::jsonb)
                || jsonb_build_object('cancelled', 'the roadmap no longer uses sprint plans')
 where kind = 'sprint_plan' and state = 'open';

comment on table sprints is
    'Unused since 0052: the fleet''s old two-week sprints, kept for history and the previous release.';
comment on column roadmap_items.sprint_id is
    'The old fleet sprint of a history row; null on the live row (one per ticket) since 0052.';
comment on column roadmap_items.pinned_day is 'Unused since 0052 (plan_on).';
comment on column roadmap_items.pinned_session is 'Unused since 0052 (plan_session).';
comment on column roadmap_items.started_cell is 'Unused since 0052 (started_on, started_session).';
comment on column feature_members.sprint_target is 'Unused since 0052: waves name no sprint.';
comment on column feature_members.sprint_pin is 'Unused since 0052 (not_before).';
comment on column features.approved_sprint_start is 'Unused since 0052: waves name no sprint.';
