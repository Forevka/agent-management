-- What the secretary needs to see what the owner already dealt with.
--
-- Why it settled a todo, in its words: shown on the todo's card and in the next digest, so the
-- owner can tell whether to reopen it. Null for one the owner settled, and for older ones.
alter table todos add column settled_why text;
-- The newest message of the owner's (feed_messages.id) in the todo's conversations that the
-- secretary was shown with it: only a newer one makes it check the todo again. Null: none yet, so
-- the todos open now are checked once against everything the owner wrote since.
alter table todos add column evidence_id bigint;
-- When the owner last reopened it: only something newer settles it again.
alter table todos add column reopened_at timestamptz;
-- When the secretary last changed what it says.
alter table todos add column edited_at timestamptz;
-- The newest of the owner's messages (feed_messages.id) shown to the secretary as an answer to
-- this one, when it was handed over: a todo written from it starts from there.
alter table feed_messages add column replies_seen bigint;

-- What the owner wrote in a conversation after a given moment, looked up every few seconds.
create index feed_messages_owner_wrote on feed_messages (source, channel_id, ts) where from_owner;