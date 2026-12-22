//! The capture check: whether what people ask of the owner is still being written down.
//!
//! Away (see `away`) taught the fleet this the hard way: a note in prose made the secretary stop
//! writing todos, and five days of messages to the owner went unrecorded before anyone noticed.
//! A stop in capture raises no error and fails no task, so the orchestrator watches for it
//! itself — never the session whose capture is in question — at three distances:
//!
//! - **The same day** ([`alert_if_due`]): once at least [`ALERT_MIN`] messages from people to the
//!   owner have waited [`ALERT_AFTER_SECS`] with nothing come of them (no todo, escalation or reply
//!   draft cites them, and the owner has not answered in that conversation), one post in the Inbox
//!   that sounds, naming who wrote; at most once a day, never twice about the same messages, and
//!   not before [`ALERT_FROM_HOUR`] in the owner's zone. `/status` shows the same list meanwhile
//!   ([`status_line`]).
//! - **The day after** ([`capture_days`], [`warn_capture`]): a day on which plenty reached the
//!   secretary and it wrote no todo is flagged in the Inbox the next morning, at the top of the
//!   retrospective's digest and in the catch-up after an away.
//! - **Why** ([`read_capture`], [`read_triage`], [`read_secretary`], [`trace`]): what the
//!   retrospective (and the brain) can read to trace a flagged day to its cause instead of guessing
//!   at it — each message to the owner with the secretary's decision and reason, the away
//!   setting through the day, the rules and notes the secretary works under, the open todos.
//!
//! Only people count. A direct message from an app (Jira, GitLab, Sentry: `feed_messages.from_bot`)
//! is a notification, not someone writing to the owner: it is counted apart, and never sets off
//! the alert or the flag. Messages stored before apps were told apart count as people.

use std::{collections::HashMap, sync::Arc};

use anyhow::{Context, Result};
use chrono::{DateTime, NaiveDate, Utc};
use serde_json::{Value, json};

use crate::{
    chat::{From, Notify, clip, esc},
    core::Orchestrator,
    secretary::PERSONAL_SQL,
};

/// A day is flagged by the capture check when the secretary wrote no todo while at least this
/// many messages from people to the owner personally reached it...
pub const CAPTURE_PERSONAL: i64 = 5;
/// ...or at least this many messages in all.
pub const CAPTURE_MESSAGES: i64 = 100;

/// The same-day alert needs at least this many messages from people left unanswered...
pub const ALERT_MIN: usize = 3;
/// ...each for at least this long. The secretary sees a personal message within ten minutes (an
/// hour at most, however the owner sets it: `inbox_context::Batching`) and acts in its next turn,
/// so two hours is slack enough for a busy afternoon and still the same day.
pub const ALERT_AFTER_SECS: i64 = 2 * 3600;

/// The alert is not posted before this hour in the owner's zone (see [`alert_if_due`]).
pub const ALERT_FROM_HOUR: i32 = 7;

/// When the alert last went out (`kv`): the owner's day, and the newest message it covered.
const ALERT_KEY: &str = "capture_alert";

/// The most messages one list reads: a flood is counted, not listed.
const LIST_LIMIT: i64 = 200;

/// A message's ref, over `feed_messages m`: the SQL twin of `feeds::msg_ref` (each part with `%`
/// and `:` percent-encoded, `%` first), so a message can be matched against the refs todos,
/// triage and reply drafts keep.
pub(crate) const REF_SQL: &str = "(replace(replace(m.source, '%', '%25'), ':', '%3A') || ':' || \
     replace(replace(m.channel_id, '%', '%25'), ':', '%3A') || ':' || \
     replace(replace(m.msg_id, '%', '%25'), ':', '%3A'))";

/// `r` is the owner's own answer to a message: they wrote it later in the same direct or group
/// conversation, or, elsewhere, in the same thread — a reply under the message itself counts,
/// and a channel's top level counts as one thread. Over `r`, `m` and its conversation `v`.
macro_rules! reply_sql {
    () => {
        "(r.source = m.source and r.channel_id = m.channel_id and r.from_owner and r.ts > m.ts
          and (coalesce(v.kind, 'channel') in ('direct', 'group')
               or r.thread_id is not distinct from m.thread_id or r.thread_id = m.msg_id))"
    };
}
pub(crate) const REPLY_SQL: &str = reply_sql!();

/// The owner answered a message themselves (see [`REPLY_SQL`]). Over `m` and its conversation `v`.
pub(crate) const ANSWERED_SQL: &str = concat!(
    "exists (select 1 from feed_messages r where ",
    reply_sql!(),
    ")"
);

/// A muted conversation counts only where it mentions the owner: the secretary is told to treat
/// the rest as low priority, which is the owner's own setting at work, not capture failing.
const HEEDED_SQL: &str = "(v.attention is distinct from 'muted' or m.mentions_owner)";

/// The refs something came of since `since` (an SQL expression): a todo, an escalation or a reply
/// draft cites them. A window, so the check is one anti-join rather than a scan of every array
/// for every message.
fn handled_cte(since: &str) -> String {
    format!(
        "handled as (
            select unnest(refs) as ref from todos where created_at >= {since}
            union select unnest(refs) from secretary_triage
                   where decision in ('todo', 'escalate') and at >= {since}
            union select payload->>'ref' from human_items
                   where kind = 'reply' and created_at >= {since} and payload->>'ref' is not null
        )"
    )
}

/// Nothing came of message `m`: neither the fleet (see [`handled_cte`], which the query must
/// define) nor the owner themselves.
fn unhandled_sql() -> String {
    format!("(not exists (select 1 from handled h where h.ref = {REF_SQL}) and not {ANSWERED_SQL})")
}

// ---------------------------------------------------------------- the day after

/// One day of the secretary's work, in the owner's time zone.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CaptureDay {
    pub day: String,
    /// Messages handed to the secretary.
    pub messages: i64,
    /// Of them, from apps, wherever they were posted.
    pub app_messages: i64,
    /// Messages for the secretary from people to the owner personally (direct, a small group, a
    /// mention), handed over or still waiting.
    pub personal: i64,
    /// The same, from apps: notifications, counted apart.
    pub apps: i64,
    /// Of `personal`, those the owner answered themselves: they need no todo.
    pub answered: i64,
    /// Of `personal`, those nothing came of (see [`unhandled_sql`]) after [`ALERT_AFTER_SECS`].
    pub unanswered: i64,
    /// Todos the secretary wrote.
    pub todos: i64,
    /// Todos it brought up to date or closed instead: work too.
    pub updated: i64,
}

impl CaptureDay {
    /// Whether capture looks stopped: plenty arrived and nothing was written down. Apps' messages
    /// do not count as plenty: a day of Jira notifications is not a day of people writing.
    pub fn stalled(&self) -> bool {
        self.todos == 0
            && self.updated == 0
            && (self.personal - self.answered >= CAPTURE_PERSONAL
                || self.messages - self.app_messages - self.answered >= CAPTURE_MESSAGES)
    }

    pub fn line(&self) -> String {
        format!(
            "{}: {} message(s){}, {} to the owner personally{}, {} new todo(s){}{}{}",
            self.day,
            self.messages,
            if self.app_messages > 0 {
                format!(" ({} from apps)", self.app_messages)
            } else {
                String::new()
            },
            self.personal,
            self.apps_part(),
            self.todos,
            if self.updated > 0 {
                format!(", {} updated or closed", self.updated)
            } else {
                String::new()
            },
            if self.unanswered > 0 {
                format!(", {} from people left unanswered", self.unanswered)
            } else {
                String::new()
            },
            if self.stalled() {
                " ⚠️ capture may have stopped"
            } else {
                ""
            }
        )
    }

    pub fn warning(&self) -> String {
        format!(
            "Capture check: on {} the secretary read {} message(s), {} of them from people to you \
             personally{}, and wrote no todo. If that is not right, tell it in the Inbox.",
            self.day,
            self.messages,
            self.personal,
            self.apps_part()
        )
    }

    fn apps_part(&self) -> String {
        if self.apps > 0 {
            format!(" (+{} from apps)", self.apps)
        } else {
            String::new()
        }
    }
}

/// The secretary's days from `from` to `to` (every local day the window touches; a window that
/// ends at midnight does not touch the day that starts there), oldest first.
pub async fn capture_days(
    o: &Orchestrator,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<Vec<CaptureDay>> {
    type Row = (String, i64, i64, i64, i64, i64, i64, i64, i64);
    let rows: Vec<Row> = sqlx::query_as(&format!(
        "with {handled},
         d as (
            select generate_series(($1 at time zone $3)::date, (($2 - interval '1 microsecond') at time zone $3)::date, interval '1 day')::date as day
         ),
         b as (
            select (at at time zone $3)::date as day, sum(messages)::int8 as n
              from secretary_batches where at >= $1 and at < $2 group by 1
         ),
         a as (
            select (created_at at time zone $3)::date as day, count(*) as n
              from feed_messages
             where secretary = 'sent' and from_bot and created_at >= $1 and created_at < $2
             group by 1
         ),
         p as (
            select (m.created_at at time zone $3)::date as day,
                   count(*) filter (where m.from_bot is not true) as people,
                   count(*) filter (where m.from_bot) as apps,
                   count(*) filter (where m.from_bot is not true and {ANSWERED_SQL}) as answered,
                   count(*) filter (where m.from_bot is not true and {HEEDED_SQL} and m.text <> ''
                                      and m.created_at <= now() - make_interval(secs => $4)
                                      and {unhandled}) as unanswered
              from feed_messages m
              left join feed_conversations v on v.source = m.source and v.conversation_id = m.channel_id
             where m.secretary is not null and m.created_at >= $1 and m.created_at < $2 and {PERSONAL_SQL}
               and m.from_owner is not true
             group by 1
         ),
         t as (
            select (created_at at time zone $3)::date as day, count(*) as n
              from todos where created_by = 'secretary' and created_at >= $1 and created_at < $2 group by 1
         ),
         u as (
            select (at at time zone $3)::date as day, count(distinct detail->>'todo') as n
              from audit_log
             where actor = 'secretary' and action in ('todo.update', 'todo.status') and at >= $1 and at < $2
             group by 1
         )
         select to_char(d.day, 'YYYY-MM-DD'), coalesce(b.n, 0)::int8, coalesce(a.n, 0)::int8,
                coalesce(p.people, 0)::int8, coalesce(p.apps, 0)::int8, coalesce(p.unanswered, 0)::int8,
                coalesce(t.n, 0)::int8, coalesce(p.answered, 0)::int8, coalesce(u.n, 0)::int8
           from d left join b using (day) left join a using (day) left join p using (day)
                left join t using (day) left join u using (day)
          order by d.day",
        handled = handled_cte("$1"),
        unhandled = unhandled_sql(),
    ))
    .bind(from)
    .bind(to)
    .bind(&o.cfg.secretary.timezone)
    .bind(ALERT_AFTER_SECS as f64)
    .fetch_all(&o.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(
                day,
                messages,
                app_messages,
                personal,
                apps,
                unanswered,
                todos,
                answered,
                updated,
            )| CaptureDay {
                day,
                messages,
                app_messages,
                personal,
                apps,
                answered,
                unanswered,
                todos,
                updated,
            },
        )
        .collect())
}

/// Yesterday's capture check, in the owner's zone, posted silently in the Inbox when it is
/// flagged: the orchestrator says it itself rather than trusting the secretary (whose capture is
/// what is in question) to mention it in its digest.
pub async fn warn_capture(o: &Arc<Orchestrator>) -> Result<()> {
    let (from, to): (DateTime<Utc>, DateTime<Utc>) = sqlx::query_as(
        "select ((now() at time zone $1)::date - 1)::timestamp at time zone $1,
                (now() at time zone $1)::date::timestamp at time zone $1",
    )
    .bind(&o.cfg.secretary.timezone)
    .fetch_one(&o.db)
    .await?;
    for day in capture_days(o, from, to).await? {
        if day.stalled() {
            let topic = crate::topics::inbox(o).await?;
            o.chat
                .send(
                    From::Orchestrator,
                    Some(topic),
                    &format!("⚠️ {}", esc(&day.warning())),
                    vec![],
                    None,
                    Notify::Silent,
                )
                .await?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- the same day

/// A message from a person to the owner that nothing came of.
#[derive(Debug, Clone, PartialEq)]
pub struct Unanswered {
    pub id: i64,
    pub msg_ref: String,
    /// Untrusted: a name the source reported.
    pub sender: String,
    /// The conversation's kind (direct, group, channel...).
    pub kind: String,
    /// Whether it was handed to the secretary (otherwise it still waits for a batch).
    pub handed: bool,
    /// The secretary's latest decision about it, and its reason, if it made one.
    pub decision: Option<String>,
    pub reason: Option<String>,
}

/// Messages from people to the owner, from the last day and at least `after_secs` old, that
/// nothing came of: oldest first, at most [`LIST_LIMIT`].
pub async fn unanswered(o: &Orchestrator, after_secs: i64) -> Result<Vec<Unanswered>> {
    unanswered_after(o, after_secs, 0).await
}

/// [`unanswered`], only messages newer than `after_id`: what an alert has not covered yet. The
/// bound is applied before the limit, so in a long outage the messages already alerted on, which
/// still wait, cannot crowd the new ones out of the list.
async fn unanswered_after(
    o: &Orchestrator,
    after_secs: i64,
    after_id: i64,
) -> Result<Vec<Unanswered>> {
    type Row = (
        i64,
        String,
        String,
        String,
        bool,
        Option<String>,
        Option<String>,
    );
    let rows: Vec<Row> = sqlx::query_as(&format!(
        "with {handled}
         select m.id, {REF_SQL}, coalesce(nullif(m.author, ''), m.author_id, 'someone'),
                coalesce(v.kind, 'channel'), m.secretary = 'sent', d.decision, d.note
           from feed_messages m
           left join feed_conversations v on v.source = m.source and v.conversation_id = m.channel_id
           left join lateral (select t.decision, t.note from secretary_triage t
                               where t.at >= m.created_at and {REF_SQL} = any(t.refs)
                               order by t.id desc limit 1) d on true
          where m.secretary is not null and m.id > $3
            and m.created_at >= now() - interval '1 day'
            and m.created_at <= now() - make_interval(secs => $1)
            and {PERSONAL_SQL} and m.from_bot is not true and m.from_owner is not true
            and {HEEDED_SQL} and m.text <> ''
            and {unhandled}
          order by m.id
          limit $2",
        handled = handled_cte("now() - interval '1 day'"),
        unhandled = unhandled_sql(),
    ))
    .bind(after_secs as f64)
    .bind(LIST_LIMIT)
    .bind(after_id)
    .fetch_all(&o.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(id, msg_ref, sender, kind, handed, decision, reason)| Unanswered {
                id,
                msg_ref,
                sender,
                kind,
                handed,
                decision,
                reason,
            },
        )
        .collect())
}

/// Who wrote, with how many each, most first (then in the order they first wrote).
pub fn senders(list: &[Unanswered]) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = Vec::new();
    for u in list {
        match out.iter_mut().find(|(s, _)| *s == u.sender) {
            Some((_, n)) => *n += 1,
            None => out.push((u.sender.clone(), 1)),
        }
    }
    // Stable, so equal counts keep the order they first wrote in.
    out.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    out
}

/// "Victoria (2), Bob (1) and 3 more", plain text, each name clipped.
fn senders_text(list: &[Unanswered], max: usize) -> String {
    let all = senders(list);
    let mut parts: Vec<String> = all
        .iter()
        .take(max)
        .map(|(s, n)| format!("{} ({n})", clip(s, 40)))
        .collect();
    if all.len() > max {
        parts.push(format!("and {} more", all.len() - max));
    }
    parts.join(", ")
}

/// The alert's text, as HTML: the messages it is about (`list`, none alerted on before), and how
/// many it alerted on before are still waiting.
fn alert_html(list: &[Unanswered], before: usize) -> String {
    let hours = ALERT_AFTER_SECS / 3600;
    let mut s = format!(
        "⚠️ <b>Capture check:</b> {} message(s) to you from people have waited over {hours} h \
         with no todo, escalation or reply draft: {}.",
        list.len(),
        esc(&senders_text(list, 8))
    );
    if before > 0 {
        s.push_str(&format!(
            "\n{before} more from before are still waiting (/status)."
        ));
    }
    let waiting = list.iter().filter(|u| !u.handed).count();
    if waiting > 0 {
        s.push_str(&format!(
            "\n{waiting} of them never reached the secretary: its session may be down."
        ));
    }
    // What the secretary decided instead, where it decided anything: the reason is what tells a
    // stale rule or note from a message that really was nothing.
    let reasons: Vec<String> = list
        .iter()
        .filter_map(|u| {
            let d = u.decision.as_deref()?;
            let why = u.reason.as_deref().unwrap_or("").trim();
            Some(format!(
                "{}: {}{}",
                esc(&clip(&u.sender, 40)),
                esc(d),
                if why.is_empty() {
                    String::new()
                } else {
                    format!(" (“{}”)", esc(&clip(why, 120)))
                }
            ))
        })
        .take(3)
        .collect();
    if !reasons.is_empty() {
        s.push_str(&format!(
            "\nThe secretary set aside: {}.",
            reasons.join("; ")
        ));
    }
    s.push_str("\nIf any of them needs doing, reply to this post and the secretary takes it up.");
    s
}

/// Housekeeping: the same-day alert, when it is due (see the module doc and [`alert`]). It waits
/// for [`ALERT_FROM_HOUR`] in the owner's zone: the day's one alert may already have gone out
/// when more messages are left unanswered in the evening, and those should reach the owner in the
/// morning, not sound at midnight when the day turns.
pub async fn alert_if_due(o: &Arc<Orchestrator>) -> Result<bool> {
    let hour: i32 = sqlx::query_scalar("select extract(hour from now() at time zone $1)::int")
        .bind(&o.cfg.secretary.timezone)
        .fetch_one(&o.db)
        .await?;
    if hour < ALERT_FROM_HOUR {
        return Ok(false);
    }
    alert(o).await
}

/// The alert itself, whatever the hour: posted by the orchestrator, with a sound (silent while
/// the owner is away, like every ping), at most once a day, and about messages it has not alerted
/// on before — at least [`ALERT_MIN`] of them; those it alerted on before and that still wait are
/// counted, not listed again. The post cites the messages, so the owner can reply to it and the
/// secretary gets them as context.
pub async fn alert(o: &Arc<Orchestrator>) -> Result<bool> {
    // Cheap first: today's alert may have gone out already, and then nothing needs the query.
    let today: String = sqlx::query_scalar("select to_char(now() at time zone $1, 'YYYY-MM-DD')")
        .bind(&o.cfg.secretary.timezone)
        .fetch_one(&o.db)
        .await?;
    let last = o.kv_get(ALERT_KEY).await?;
    let last_v = last.clone().unwrap_or(Value::Null);
    if last_v["day"].as_str() == Some(today.as_str()) {
        return Ok(false);
    }
    let last_id = last_v["last_id"].as_i64().unwrap_or(0);
    let fresh = unanswered_after(o, ALERT_AFTER_SECS, last_id).await?;
    if fresh.len() < ALERT_MIN {
        return Ok(false);
    }
    // Those an earlier alert named and that still wait: counted, not listed again. Oldest first,
    // so they lead the list and the count holds up to its limit.
    let before: Vec<Unanswered> = unanswered(o, ALERT_AFTER_SECS)
        .await?
        .into_iter()
        .filter(|u| u.id <= last_id)
        .collect();
    // Claimed before it is posted, so the audit record failing afterwards cannot post it again;
    // a post that fails gives the claim back, so the next tick tries again. (Should only keeping
    // its refs fail, after Telegram took it, that repeats the post: the database is failing then,
    // and giving the claim back most likely fails with it.)
    let newest = fresh.iter().map(|u| u.id).max().unwrap_or(last_id);
    o.kv_set(ALERT_KEY, json!({"day": today, "last_id": newest}))
        .await?;
    let refs: Vec<String> = fresh.iter().map(|u| u.msg_ref.clone()).collect();
    if let Err(e) =
        crate::secretary::post_about(o, alert_html(&fresh, before.len()), &refs, Notify::Sound)
            .await
    {
        let back = match last {
            Some(v) => o.kv_set(ALERT_KEY, v).await,
            None => sqlx::query("delete from kv where key = $1")
                .bind(ALERT_KEY)
                .execute(&o.db)
                .await
                .map(drop)
                .map_err(Into::into),
        };
        if let Err(b) = back {
            tracing::warn!("giving back the capture alert's claim failed: {b:#}");
        }
        return Err(e);
    }
    o.audit(
        "orchestrator",
        "capture.alert",
        json!({
            "messages": fresh.len(),
            "still_waiting_from_before": before.len(),
            "never_handed": fresh.iter().filter(|u| !u.handed).count(),
            "senders": senders(&fresh).len(),
        }),
    )
    .await;
    Ok(true)
}

/// One line for `/status`, as plain text: who has waited over [`ALERT_AFTER_SECS`] with nothing
/// come of it, or `None` when nobody has.
pub async fn status_line(o: &Orchestrator) -> Result<Option<String>> {
    let list = unanswered(o, ALERT_AFTER_SECS).await?;
    if list.is_empty() {
        return Ok(None);
    }
    Ok(Some(format!(
        "{} message(s) to you from people with no todo, escalation or reply for over {} h: {}",
        list.len(),
        ALERT_AFTER_SECS / 3600,
        senders_text(&list, 5)
    )))
}

/// The same for `admin show status`.
pub async fn status_json(o: &Orchestrator) -> Result<Value> {
    let list = unanswered(o, ALERT_AFTER_SECS).await?;
    Ok(json!({
        "messages": list.len(),
        "older_than_hours": ALERT_AFTER_SECS / 3600,
        "never_reached_the_secretary": list.iter().filter(|u| !u.handed).count(),
        "senders": senders(&list).into_iter().map(|(s, n)| json!({"name": s, "messages": n})).collect::<Vec<_>>(),
    }))
}

// ---------------------------------------------------------------- why: the reads

/// One of the owner's days: its name and its bounds. `day` is `YYYY-MM-DD`, or today when absent.
async fn day_window(
    o: &Orchestrator,
    day: Option<&str>,
) -> Result<(String, DateTime<Utc>, DateTime<Utc>)> {
    let day = day
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(|d| {
            NaiveDate::parse_from_str(d, "%Y-%m-%d")
                .with_context(|| format!("{d:?} is not a day: give it as 2026-11-30"))
        })
        .transpose()?;
    Ok(sqlx::query_as(
        "select to_char(d, 'YYYY-MM-DD'), d::timestamp at time zone $2, (d + 1)::timestamp at time zone $2
           from (select coalesce($1::date, (now() at time zone $2)::date) as d) x",
    )
    .bind(day)
    .bind(&o.cfg.secretary.timezone)
    .fetch_one(&o.db)
    .await?)
}

/// A time as the owner reads it, to the minute.
const LOCAL: &str = "'YYYY-MM-DD HH24:MI'";

/// Whether the owner was away when `from` began, and every time it was set or ended up to `to`.
async fn away_timeline(
    o: &Orchestrator,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<(bool, Vec<Value>)> {
    let before: Option<String> = sqlx::query_scalar(
        "select action from audit_log where action in ('away.set', 'away.clear') and at < $1
          order by at desc, id desc limit 1",
    )
    .bind(from)
    .fetch_optional(&o.db)
    .await?;
    let events: Vec<(String, String, String, Value)> = sqlx::query_as(&format!(
        "select to_char(at at time zone $3, {LOCAL}), action, actor, detail from audit_log
          where action in ('away.set', 'away.clear') and at >= $1 and at < $2
          order by at, id limit 50"
    ))
    .bind(from)
    .bind(to)
    .bind(&o.cfg.secretary.timezone)
    .fetch_all(&o.db)
    .await?;
    Ok((
        before.as_deref() == Some("away.set"),
        events
            .into_iter()
            .map(|(at, action, by, detail)| {
                json!({
                    "at": at,
                    "what": if action == "away.set" { "set" } else { "ended" },
                    "by": by,
                    "until": detail.get("until").cloned().unwrap_or(Value::Null),
                })
            })
            .collect(),
    ))
}

/// The away setting through a day, in words: "on all day", "set at 10:02 by owner", "off".
fn away_words(at_start: bool, events: &[Value]) -> String {
    if events.is_empty() {
        return if at_start {
            "on all day"
        } else {
            "off all day"
        }
        .into();
    }
    let mut parts: Vec<String> = vec![if at_start {
        "on at the start of the day".into()
    } else {
        "off at the start of the day".into()
    }];
    for e in events {
        parts.push(format!(
            "{} at {} by {}",
            e["what"].as_str().unwrap_or("?"),
            e["at"].as_str().unwrap_or("?"),
            e["by"].as_str().unwrap_or("?")
        ));
    }
    parts.join(", then ")
}

/// A message to the owner personally on a day, with what came of it.
struct ToOwner {
    msg_ref: String,
    sender: String,
    kind: String,
    conversation: String,
    app: bool,
    handed: bool,
    at: String,
    todo: Option<String>,
    escalated: bool,
    reply: Option<String>,
    answered: bool,
    triage: Value,
    /// Whether it counts as the alert counts: a person's (not an app's), not in a muted
    /// conversation unless it mentions the owner, and not deleted at its source.
    counted: bool,
}

impl ToOwner {
    /// What came of it, or `None` when nothing did.
    fn outcome(&self) -> Option<String> {
        if let Some(t) = &self.todo {
            Some(format!("todo {t}"))
        } else if self.escalated {
            Some("escalated".into())
        } else if let Some(q) = &self.reply {
            Some(format!("reply draft {q}"))
        } else if self.answered {
            Some("the owner answered".into())
        } else {
            None
        }
    }

    /// The latest decision the secretary recorded about it, as "ignore: reason".
    fn last_decision(&self) -> Option<(String, String)> {
        let last = self.triage.as_array()?.last()?;
        Some((
            last["decision"].as_str().unwrap_or("?").to_owned(),
            last["reason"].as_str().unwrap_or("").to_owned(),
        ))
    }
}

/// Every message to the owner personally in `[from, to)` that was for the secretary, with what
/// came of it: newest first, at most `limit` (a flood keeps its latest).
async fn to_owner(
    o: &Orchestrator,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    limit: i64,
) -> Result<Vec<ToOwner>> {
    type Row = (
        String,
        String,
        String,
        String,
        bool,
        bool,
        String,
        Option<String>,
        bool,
        Option<String>,
        bool,
        Value,
        bool,
    );
    let rows: Vec<Row> = sqlx::query_as(&format!(
        "select {REF_SQL}, coalesce(nullif(m.author, ''), m.author_id, 'someone'),
                coalesce(v.kind, 'channel'), coalesce(nullif(v.name, ''), m.channel_id),
                coalesce(m.from_bot, false), m.secretary = 'sent',
                to_char(m.created_at at time zone $3, 'HH24:MI'),
                (select 'T-' || t.id from todos t
                  where t.created_at >= m.created_at and {REF_SQL} = any(t.refs) order by t.id limit 1),
                exists (select 1 from secretary_triage t
                         where t.decision = 'escalate' and t.at >= m.created_at and {REF_SQL} = any(t.refs)),
                (select 'Q-' || h.id from human_items h
                  where h.kind = 'reply' and h.created_at >= m.created_at and h.payload->>'ref' = {REF_SQL}
                  order by h.id limit 1),
                {ANSWERED_SQL},
                coalesce((select jsonb_agg(jsonb_build_object('decision', t.decision, 'reason', t.note) order by t.id)
                            from secretary_triage t
                           where t.at >= m.created_at and {REF_SQL} = any(t.refs)), '[]'::jsonb),
                {HEEDED_SQL} and m.text <> '' and m.from_bot is not true
           from feed_messages m
           left join feed_conversations v on v.source = m.source and v.conversation_id = m.channel_id
          where m.secretary is not null and m.created_at >= $1 and m.created_at < $2 and {PERSONAL_SQL}
          order by m.id desc
          limit $4"
    ))
    .bind(from)
    .bind(to)
    .bind(&o.cfg.secretary.timezone)
    .bind(limit)
    .fetch_all(&o.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(
                msg_ref,
                sender,
                kind,
                conversation,
                app,
                handed,
                at,
                todo,
                escalated,
                reply,
                answered,
                triage,
                counted,
            )| ToOwner {
                msg_ref,
                sender,
                kind,
                conversation,
                app,
                handed,
                at,
                todo,
                escalated,
                reply,
                answered,
                triage,
                counted,
            },
        )
        .collect())
}

/// How many decisions of each kind the secretary recorded in `[from, to)`.
async fn decisions(o: &Orchestrator, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<Value> {
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "select decision, count(*) from secretary_triage where at >= $1 and at < $2
          group by 1 order by 1",
    )
    .bind(from)
    .bind(to)
    .fetch_all(&o.db)
    .await?;
    Ok(Value::Object(
        rows.into_iter().map(|(d, n)| (d, json!(n))).collect(),
    ))
}

/// A note to the secretary, as the orchestrator writes it: a line of its own starting with one of
/// these. A text that starts a run carries the texts that waited for it, so a note can be any line
/// of what was sent; batches put every third-party message on a JSON line of its own, so no line a
/// third party wrote starts like this.
const NOTE_LINE: &str =
    r"(?:^|\n)(\[(?:Note from the orchestrator|The owner is away|The owner is back)[^\n]*)";

/// The notes the secretary was told — the owner's wishes the brain relayed (`secretary-note`), and
/// the orchestrator's own word that the owner went away or came back — in `[from, to)`, newest
/// first, one line each. They stay in its session until `/secretary_reset`.
async fn notes(
    o: &Orchestrator,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    limit: i64,
) -> Result<Vec<(String, String)>> {
    Ok(sqlx::query_as(&format!(
        "select to_char(e.at at time zone $3, {LOCAL}), n.m[1]
           from task_events e, lateral regexp_matches(e.data, $6, 'g') as n(m)
          where e.task_id = $4 and e.kind = 'in' and e.at >= $1 and e.at < $2
          order by e.at desc, e.id desc limit $5"
    ))
    .bind(from)
    .bind(to)
    .bind(&o.cfg.secretary.timezone)
    .bind(crate::model::SECRETARY_TASK)
    .bind(limit)
    .bind(NOTE_LINE)
    .fetch_all(&o.db)
    .await?)
}

/// `admin show capture [day]`: one of the owner's days as the secretary lived it — the away
/// setting through it, its batches and decisions, and every message to the owner personally with
/// what came of it and the secretary's decisions and reasons. Read-only; the names, reasons and
/// titles in it are untrusted text.
pub async fn read_capture(o: &Orchestrator, day: Option<&str>) -> Result<Value> {
    let (day, from, to) = day_window(o, day).await?;
    let (away_at_start, away_events) = away_timeline(o, from, to).await?;
    let check = capture_days(o, from, to).await?.into_iter().next();
    let (batches, handed): (i64, i64) = sqlx::query_as(
        "select count(*), coalesce(sum(messages), 0)::int8 from secretary_batches
          where at >= $1 and at < $2",
    )
    .bind(from)
    .bind(to)
    .fetch_one(&o.db)
    .await?;
    let messages = to_owner(o, from, to, LIST_LIMIT).await?;
    let notes = notes(o, from, to, 20).await?;
    Ok(json!({
        "day": day,
        "timezone": o.cfg.secretary.timezone,
        "away": {"at_start_of_day": away_at_start, "changes": away_events},
        "secretary": {
            "batches": batches,
            "messages_handed_over": handed,
            "decisions": decisions(o, from, to).await?,
            "notes_told_that_day": notes.len(),
        },
        "check": check.as_ref().map(|d| json!({
            "line": d.line(),
            "stalled": d.stalled(),
            "to_owner_from_people": d.personal,
            "to_owner_from_apps": d.apps,
            "unanswered_from_people": d.unanswered,
            "new_todos": d.todos,
        })),
        "to_owner": messages.iter().map(|m| json!({
            "ref": m.msg_ref,
            "from": m.sender,
            "app": m.app,
            "conversation": m.conversation,
            "kind": m.kind,
            "at": m.at,
            "reached_the_secretary": m.handed,
            "outcome": m.outcome(),
            "triage": m.triage,
            // An app's, muted without a mention, or deleted at its source: listed, but the alert
            // and the unanswered count leave it out.
            "counts_for_the_alert": m.counted,
        })).collect::<Vec<_>>(),
        "to_owner_listed": messages.len(),
        "more": format!(
            "Each message's conversation: `fleet agent feed read --ref <ref>`. The away setting, \
             rules, notes and open todos: `fleet agent admin show secretary`. Every decision of \
             the day: `fleet agent admin show triage {day}`."
        ),
    }))
}

/// `admin show triage [day]`: the secretary's decisions on that day as it logged them, newest
/// first, at most 300 (and how many in all).
pub async fn read_triage(o: &Orchestrator, day: Option<&str>) -> Result<Value> {
    let (day, from, to) = day_window(o, day).await?;
    let total: i64 =
        sqlx::query_scalar("select count(*) from secretary_triage where at >= $1 and at < $2")
            .bind(from)
            .bind(to)
            .fetch_one(&o.db)
            .await?;
    let rows: Vec<(String, Vec<String>, String, String)> = sqlx::query_as(
        "select to_char(at at time zone $3, 'HH24:MI'), refs, decision, note from secretary_triage
          where at >= $1 and at < $2 order by id desc limit 300",
    )
    .bind(from)
    .bind(to)
    .bind(&o.cfg.secretary.timezone)
    .fetch_all(&o.db)
    .await?;
    Ok(json!({
        "day": day,
        "decisions_in_all": total,
        "by_decision": decisions(o, from, to).await?,
        "decisions": rows.iter().map(|(at, refs, decision, note)| json!({
            "at": at,
            "decision": decision,
            "reason": note,
            "refs": refs.iter().take(20).collect::<Vec<_>>(),
            "refs_in_all": refs.len(),
        })).collect::<Vec<_>>(),
    }))
}

/// `admin show secretary`: what the secretary works under now — the away setting and its changes
/// over the last two weeks, the active rules, the notes it was told, the open todos — and who has
/// waited for an answer today.
pub async fn read_secretary(o: &Orchestrator) -> Result<Value> {
    let (since, now): (DateTime<Utc>, DateTime<Utc>) =
        sqlx::query_as("select now() - interval '14 days', now()")
            .fetch_one(&o.db)
            .await?;
    let (away_at_start, away_events) = away_timeline(o, since, now).await?;
    let rules: Vec<(i64, String, String, Option<String>, String)> = sqlx::query_as(&format!(
        "select id, text, source, cited, to_char(created_at at time zone $1, {LOCAL})
           from secretary_rules where active order by id"
    ))
    .bind(&o.cfg.secretary.timezone)
    .fetch_all(&o.db)
    .await?;
    let notes = notes(o, since, now, 30).await?;
    let open: i64 = sqlx::query_scalar("select count(*) from todos where status = 'open'")
        .fetch_one(&o.db)
        .await?;
    let todos: Vec<(i64, String, String)> = sqlx::query_as(&format!(
        "select id, title, to_char(created_at at time zone $1, {LOCAL}) from todos
          where status = 'open' order by id desc limit 100"
    ))
    .bind(&o.cfg.secretary.timezone)
    .fetch_all(&o.db)
    .await?;
    let away = o.away.current();
    Ok(json!({
        "away": {
            "now": away.map(|a| json!({"since": a.since, "until": a.until, "by": a.by})),
            "away_14_days_ago": away_at_start,
            "changes_in_14_days": away_events,
        },
        "rules": rules.iter().map(|(id, text, source, cited, at)| json!({
            "id": format!("R-{id}"),
            "text": text,
            "added_by": source,
            "because": cited,
            "added": at,
        })).collect::<Vec<_>>(),
        "notes_in_14_days": notes.iter().map(|(at, text)| json!({
            "at": at,
            "text": clip(text, 600),
        })).collect::<Vec<_>>(),
        "notes_stay": "A note stays in the secretary's session until /secretary_reset starts a fresh one.",
        "open_todos": open,
        "open_todo_titles": todos.iter().map(|(id, title, at)| json!({
            "id": format!("T-{id}"),
            "title": title,
            "created": at,
        })).collect::<Vec<_>>(),
        "unanswered_now": status_json(o).await?,
    }))
}

/// For the retrospective's digest: why a flagged day may have gone quiet, as far as the record
/// shows — the away setting through it, what the secretary did and was told, and the messages
/// from people nothing came of, each with the secretary's decision. Names and reasons are
/// JSON-quoted: they are untrusted text.
pub async fn trace(o: &Orchestrator, day: &str) -> Result<String> {
    let (day, from, to) = day_window(o, Some(day)).await?;
    let (away_at_start, away_events) = away_timeline(o, from, to).await?;
    let (batches,): (i64,) =
        sqlx::query_as("select count(*) from secretary_batches where at >= $1 and at < $2")
            .bind(from)
            .bind(to)
            .fetch_one(&o.db)
            .await?;
    let decided: HashMap<String, i64> =
        serde_json::from_value(decisions(o, from, to).await?).unwrap_or_default();
    let mut by: Vec<String> = decided.iter().map(|(d, n)| format!("{n} {d}")).collect();
    by.sort();
    let rules: i64 = sqlx::query_scalar("select count(*) from secretary_rules where active")
        .fetch_one(&o.db)
        .await?;
    let told = notes(o, from, to, 50).await?.len();
    let all = to_owner(o, from, to, LIST_LIMIT).await?;
    // A flood is read from its latest messages only, and says so.
    let among = if all.len() as i64 >= LIST_LIMIT {
        format!(" (among the latest {LIST_LIMIT} to the owner)")
    } else {
        String::new()
    };
    let people: Vec<ToOwner> = all
        .into_iter()
        .filter(|m| !m.app && m.counted && m.outcome().is_none())
        .collect();
    let q = |s: &str, n: usize| serde_json::to_string(&clip(s, n)).unwrap_or_default();
    let mut s = format!(
        "- Why, as far as the record shows ({day}): away was {}; the secretary had {batches} \
         batch(es) and recorded {}; {rules} rule(s) are active now; it was told {told} note(s) \
         that day.\n",
        away_words(away_at_start, &away_events),
        if by.is_empty() {
            "no decisions".to_owned()
        } else {
            format!("decisions {}", by.join(", "))
        }
    );
    if people.is_empty() {
        // Only as sure as what was read: a flood is read from its latest messages.
        s.push_str(&format!(
            "  Every message from people to the owner that day{among} came to something.\n"
        ));
    } else {
        s.push_str(&format!(
            "  From people to the owner, nothing came of {}{among}:\n",
            people.len()
        ));
        for m in people.iter().take(10) {
            let what = if !m.handed {
                "never reached the secretary".to_owned()
            } else {
                match m.last_decision() {
                    Some((d, why)) if why.trim().is_empty() => format!("triaged {d}, no reason"),
                    Some((d, why)) => format!("triaged {d}: {}", q(&why, 160)),
                    None => "no triage decision recorded".to_owned(),
                }
            };
            s.push_str(&format!(
                "  - {} ({}, {}): {what}\n",
                q(&m.sender, 40),
                m.kind,
                m.at
            ));
        }
        if people.len() > 10 {
            s.push_str(&format!("  - and {} more\n", people.len() - 10));
        }
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_capture_check() {
        let day = |messages, personal, todos| CaptureDay {
            day: "2026-11-24".into(),
            messages,
            personal,
            todos,
            ..Default::default()
        };
        // The day that started this: plenty to the owner, nothing written down.
        assert!(day(240, 30, 0).stalled());
        assert!(day(120, 0, 0).stalled());
        assert!(day(40, 5, 0).stalled());
        // A quiet day is a quiet day, and any todo at all means capture is working.
        assert!(!day(30, 2, 0).stalled());
        assert!(!day(240, 30, 1).stalled());
        // Nor is it stopped when the owner answered the messages, or old todos took them in.
        let worked = |answered, updated| CaptureDay {
            answered,
            updated,
            ..day(40, 8, 0)
        };
        assert!(worked(3, 0).stalled());
        assert!(!worked(4, 0).stalled() && !worked(0, 1).stalled());
        assert!(
            !CaptureDay {
                answered: 100,
                ..day(120, 100, 0)
            }
            .stalled()
        );
        assert!(day(240, 30, 0).line().contains("capture may have stopped"));
        assert!(!day(3, 0, 0).line().contains("capture"));
    }

    #[test]
    fn apps_are_counted_apart_and_never_flag_a_day() {
        // The day that prompted this: most of the "personal" messages were Jira notifications.
        let d = CaptureDay {
            day: "2026-11-30".into(),
            messages: 160,
            app_messages: 70,
            personal: 2,
            apps: 25,
            unanswered: 1,
            ..Default::default()
        };
        assert!(
            !d.stalled(),
            "a day of app notifications is not a day of people writing"
        );
        assert_eq!(
            d.line(),
            "2026-11-30: 160 message(s) (70 from apps), 2 to the owner personally (+25 from apps), \
             0 new todo(s), 1 from people left unanswered"
        );
        // Plenty from people anywhere still flags it, without counting the apps.
        assert!(
            CaptureDay {
                app_messages: 60,
                ..d.clone()
            }
            .stalled()
        );
        assert!(
            d.warning()
                .contains("2 of them from people to you personally (+25 from apps)")
        );
        let people = CaptureDay {
            personal: 27,
            ..d.clone()
        };
        assert!(people.stalled());
        assert!(people.line().ends_with("⚠️ capture may have stopped"));
    }

    fn u(id: i64, sender: &str, handed: bool, decision: Option<(&str, &str)>) -> Unanswered {
        Unanswered {
            id,
            msg_ref: format!("slack:D1:{id}"),
            sender: sender.into(),
            kind: "direct".into(),
            handed,
            decision: decision.map(|(d, _)| d.into()),
            reason: decision.map(|(_, r)| r.into()),
        }
    }

    #[test]
    fn senders_are_counted_most_first() {
        let list = vec![
            u(1, "Bob", true, None),
            u(2, "Victoria", true, None),
            u(3, "Victoria", true, None),
            u(4, "Ann", true, None),
        ];
        assert_eq!(
            senders(&list),
            [
                ("Victoria".to_string(), 2),
                ("Bob".to_string(), 1),
                ("Ann".to_string(), 1)
            ]
        );
        assert_eq!(senders_text(&list, 2), "Victoria (2), Bob (1), and 1 more");
    }

    #[test]
    fn the_alert_names_people_and_says_why_without_trusting_them() {
        let list = vec![
            u(1, "Victoria <b>", true, None),
            u(2, "Bob", false, None),
            u(3, "Ann", true, Some(("ignore", "small talk & thanks"))),
        ];
        let html = alert_html(&list, 0);
        assert!(html.contains("3 message(s) to you from people"), "{html}");
        assert!(!html.contains("from before"), "{html}");
        assert!(alert_html(&list, 2).contains("2 more from before are still waiting"));
        assert!(html.contains("Victoria &lt;b&gt; (1)"), "{html}");
        assert!(!html.contains("<b>Victoria") && !html.contains("Victoria <b>"));
        assert!(
            html.contains("1 of them never reached the secretary"),
            "{html}"
        );
        assert!(
            html.contains("Ann: ignore (“small talk &amp; thanks”)"),
            "{html}"
        );
        assert!(html.contains("reply to this post"));
    }

    #[test]
    fn away_through_a_day_in_words() {
        assert_eq!(away_words(false, &[]), "off all day");
        assert_eq!(away_words(true, &[]), "on all day");
        let set = json!({"at": "2026-11-30 10:02", "what": "set", "by": "owner"});
        assert_eq!(
            away_words(false, &[set]),
            "off at the start of the day, then set at 2026-11-30 10:02 by owner"
        );
    }
}
