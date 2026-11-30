-- Whether an app or integration wrote a message rather than a person (a Slack app such as Jira
-- Cloud, a webhook, Slackbot, a Google Chat bot). The capture check counts direct messages from
-- apps apart from people writing to the owner, and the same-day alert looks at people only. Null
-- for messages stored before this: unknown, so they count as people, as they always did.
-- Add-only; the previous release ignores it.
alter table feed_messages add column from_bot boolean;

-- The same-day capture check reads the last day of messages meant for the secretary on every
-- housekeeping tick (and on /status); without this it would read the whole retained history.
create index feed_messages_for_secretary_created on feed_messages (created_at)
    where secretary is not null;
