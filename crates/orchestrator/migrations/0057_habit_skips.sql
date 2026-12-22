-- How many plans of its job a `decide` habit has left to the owner since it last approved one (or
-- was resumed). A habit that always stands aside looks healthy — active, checked today — so at
-- three in a row the owner is told once, with the reason. Being away and the daily cap do not
-- count: neither says anything about whether the habit works. See docs/plan.md ("Habits").
alter table habits add column skipped_in_a_row integer not null default 0;
-- Whether the owner has been told, since it last acted.
alter table habits add column idle_told boolean not null default false;
