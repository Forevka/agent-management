//! The owner is away: on holiday, off sick, offline for the weekend.
//!
//! Away is a setting, never a note. A note in prose once told the secretary what the owner wanted
//! while on holiday, and it read "react only to very urgent things" as "stop writing todos": five
//! days of messages to the owner went unrecorded, which is exactly when the owner depends on that
//! record most. So what away means is decided here, in code, and nothing an agent reads can
//! change it:
//!
//! - **Pings are silenced.** Every message the fleet would have sounded with is still posted, but
//!   silently ([`Quiet`]), and reminders are not re-sent. Only [`Notify::Urgent`] sounds: the
//!   secretary's urgent escalations (at most [`URGENT_PER_DAY`] a day) and the catch-up on return.
//! - **No new work starts by itself.** Habits (both kinds), workflow ticks, the daily reflection and
//!   roadmap starts wait; the brain is told to create and propose nothing unless the owner asks
//!   or an urgent escalation warrants it. Tasks already running carry on.
//! - **Capture never stops.** The secretary keeps triaging and writing todos exactly as before;
//!   every batch says so in a line the orchestrator writes, and only escalation narrows (to what
//!   is urgent, with `--urgent`).
//! - **The way back is one post.** Clearing away (by hand, or when its end date passes) posts a
//!   catch-up: the todos written meanwhile, by project and sender, what urgent was acted on,
//!   and what waits.
//!
//! The capture check ([`capture_days`]) is the other half of the lesson: a day on which the
//! secretary read plenty addressed to the owner and wrote no todo is flagged, in the
//! retrospective's digest, in the Inbox the next morning and in the catch-up, so a silent stop in
//! capture is seen within a day instead of after five.

use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, RwLock},
};

use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    chat::{Button, Chat, Deleted, From, Keyboard, Notify, clip, esc},
    core::Orchestrator,
};

/// Where the setting is kept (`kv`): present while the owner is away.
pub const KEY: &str = "owner_away";

/// An away that has ended and whose catch-up has not been posted yet (`kv`), so a failed post is
/// tried again rather than lost.
const PENDING_KEY: &str = "owner_away_catch_up";

/// How many urgent escalations may sound on the owner's phone per day while they are away. Past
/// that the secretary writes a todo, which the owner reads on return.
pub const URGENT_PER_DAY: i64 = 5;

/// The longest away the owner can set in one go (a year). A typo of a duration should not
/// silence the fleet for a century.
const MAX_AWAY_DAYS: i64 = 366;

/// A day is flagged by the capture check when the secretary wrote no todo while at least this
/// many messages to the owner personally reached it...
pub const CAPTURE_PERSONAL: i64 = 5;
/// ...or at least this many messages in all.
pub const CAPTURE_MESSAGES: i64 = 100;

/// The owner's away setting.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Away {
    pub since: DateTime<Utc>,
    /// When it ends by itself; `None` until the owner says they are back.
    #[serde(default)]
    pub until: Option<DateTime<Utc>>,
    /// Who set it, as audited ("owner", "owner (via brain)").
    #[serde(default)]
    pub by: String,
}

impl Away {
    /// Whether it still holds at `now` (an end date that has passed no longer does, even before
    /// housekeeping clears it).
    pub fn active(&self, now: DateTime<Utc>) -> bool {
        self.until.is_none_or(|u| u > now)
    }
}

/// The setting as the process knows it, read on every message the fleet sends (see [`Quiet`]),
/// so it lives in memory and the database is its record. Never held across an `.await`.
#[derive(Default)]
pub struct State(RwLock<Option<Away>>);

impl State {
    pub fn get(&self) -> Option<Away> {
        self.0.read().unwrap().clone()
    }

    /// The setting, if it holds now.
    pub fn current(&self) -> Option<Away> {
        self.get().filter(|a| a.active(Utc::now()))
    }

    pub fn is_away(&self) -> bool {
        self.current().is_some()
    }

    fn put(&self, away: Option<Away>) {
        *self.0.write().unwrap() = away;
    }
}

/// Reads the stored setting into memory. Called once at start, before anything is sent.
pub async fn load(o: &Orchestrator) -> Result<()> {
    let stored = o
        .kv_get(KEY)
        .await?
        .filter(|v| !v.is_null())
        .map(serde_json::from_value::<Away>)
        .transpose()
        .context("the stored away setting is unreadable")?;
    o.away.put(stored);
    Ok(())
}

// ---------------------------------------------------------------- the quiet chat

/// The orchestrator's [`Chat`]: the real one, except that while the owner is away a message that
/// would sound is sent silently. One place, so no caller that pings can forget about away.
pub struct Quiet {
    inner: Arc<dyn Chat>,
    state: Arc<State>,
}

impl Quiet {
    pub fn new(inner: Arc<dyn Chat>, state: Arc<State>) -> Self {
        Self { inner, state }
    }
}

/// What a message sounds like given the owner's away setting.
pub fn effective(notify: Notify, away: bool) -> Notify {
    match notify {
        Notify::Sound if away => Notify::Silent,
        other => other,
    }
}

#[async_trait]
impl Chat for Quiet {
    async fn create_topic(&self, name: &str) -> Result<i64> {
        self.inner.create_topic(name).await
    }
    async fn rename_topic(&self, topic: i64, name: &str) -> Result<()> {
        self.inner.rename_topic(topic, name).await
    }
    async fn close_topic(&self, topic: i64) -> Result<()> {
        self.inner.close_topic(topic).await
    }
    async fn reopen_topic(&self, topic: i64) -> Result<()> {
        self.inner.reopen_topic(topic).await
    }
    async fn delete_topic(&self, topic: i64) -> Result<Deleted> {
        self.inner.delete_topic(topic).await
    }
    async fn send(
        &self,
        from: From,
        topic: Option<i64>,
        html: &str,
        keyboard: Keyboard,
        reply_to: Option<i64>,
        notify: Notify,
    ) -> Result<i64> {
        let notify = effective(notify, self.state.is_away());
        self.inner
            .send(from, topic, html, keyboard, reply_to, notify)
            .await
    }
    async fn react(&self, message_id: i64, emoji: &str) -> Result<()> {
        self.inner.react(message_id, emoji).await
    }
    async fn typing(&self, from: From, topic: Option<i64>) -> Result<()> {
        self.inner.typing(from, topic).await
    }
    async fn edit(
        &self,
        from: From,
        message_id: i64,
        html: &str,
        keyboard: Keyboard,
    ) -> Result<()> {
        self.inner.edit(from, message_id, html, keyboard).await
    }
    async fn send_file(
        &self,
        from: From,
        topic: Option<i64>,
        name: &str,
        bytes: Vec<u8>,
        caption: &str,
    ) -> Result<i64> {
        self.inner
            .send_file(from, topic, name, bytes, caption)
            .await
    }
    async fn inspect_bot(&self, token: &str) -> Result<(i64, String)> {
        self.inner.inspect_bot(token).await
    }
    async fn add_bot(&self, bot_id: i64, token: &str) -> Result<()> {
        self.inner.add_bot(bot_id, token).await
    }
    async fn set_bot_profile(&self, bot_id: i64, name: &str, description: &str) -> Result<()> {
        self.inner.set_bot_profile(bot_id, name, description).await
    }
    async fn remove_bot(&self, bot_id: i64) {
        self.inner.remove_bot(bot_id).await
    }
    /// A private message that always sounds, for something that can wait: while the owner is
    /// away it is not sent (the agent works as the orchestrator meanwhile), and asked for again
    /// on a later day.
    async fn request_bot(&self, name: &str, username: &str) -> Result<()> {
        if self.state.is_away() {
            return Ok(());
        }
        self.inner.request_bot(name, username).await
    }
}

// ---------------------------------------------------------------- when it ends

/// What the owner wrote after `/away` (or the brain proposed): nothing, a date, a duration or an
/// exact time.
#[derive(Debug, Clone, PartialEq)]
pub enum Until {
    /// Until the owner says they are back.
    Open,
    /// The end of that day, in the owner's time zone.
    Day(NaiveDate),
    /// From now, in seconds.
    For(i64),
    At(DateTime<Utc>),
}

/// Parses `/away`'s argument: empty, `2026-12-07`, `7d`/`36h`, or an RFC 3339 time, optionally
/// after the word "until".
pub fn parse_until(arg: &str) -> Result<Until> {
    let arg = arg.trim();
    let arg = arg
        .strip_prefix("until ")
        .map(str::trim)
        .unwrap_or(if arg == "until" { "" } else { arg });
    if arg.is_empty() {
        return Ok(Until::Open);
    }
    if let Ok(day) = NaiveDate::parse_from_str(arg, "%Y-%m-%d") {
        return Ok(Until::Day(day));
    }
    if let Ok(at) = DateTime::parse_from_rfc3339(arg) {
        return Ok(Until::At(at.with_timezone(&Utc)));
    }
    let secs = crate::wakeups::parse_interval(arg).map_err(|_| {
        anyhow::anyhow!(
            "{arg:?} is not an end: give a date (2026-12-07, the end of that day), a duration \
             (7d, 36h) or nothing (until you send /back)"
        )
    })?;
    Ok(Until::For(secs))
}

/// When away ends, as a time; checked to be in the future and within [`MAX_AWAY_DAYS`]. A day
/// ends at 23:59 in the owner's time zone (so it reads as the day they typed everywhere it is
/// shown), which Postgres works out, as everywhere else.
///
/// The end is measured on the process's clock, because that is the clock that later decides
/// whether away still holds ([`Away::active`], on every message sent); the database's clock is
/// for what is compared with database rows (`since`, the windows), see [`db_now`].
pub async fn resolve(o: &Orchestrator, until: &Until) -> Result<Option<DateTime<Utc>>> {
    let now = Utc::now();
    let at = match until {
        Until::Open => return Ok(None),
        Until::At(at) => *at,
        Until::For(secs) => {
            ensure!(
                *secs <= MAX_AWAY_DAYS * 86_400,
                "away is at most {MAX_AWAY_DAYS} days at a time"
            );
            now + chrono::Duration::seconds(*secs)
        }
        Until::Day(day) => {
            sqlx::query_scalar::<_, DateTime<Utc>>(
                "select (($1::date + time '23:59')::timestamp at time zone $2)",
            )
            .bind(day)
            .bind(&o.cfg.secretary.timezone)
            .fetch_one(&o.db)
            .await?
        }
    };
    ensure!(at > now, "that is in the past");
    ensure!(
        at <= now + chrono::Duration::days(MAX_AWAY_DAYS),
        "away is at most {MAX_AWAY_DAYS} days at a time"
    );
    Ok(Some(at))
}

/// The database's clock. Everything away is compared with (todos, triage, batches) is stamped by
/// Postgres's `now()`, so `since` and the windows are taken from the same clock rather than the
/// host's, which may drift from it.
async fn db_now(o: &Orchestrator) -> Result<DateTime<Utc>> {
    Ok(sqlx::query_scalar("select now()").fetch_one(&o.db).await?)
}

/// A time as the owner reads it: in their zone, to the minute.
async fn local(o: &Orchestrator, at: DateTime<Utc>) -> String {
    sqlx::query_scalar::<_, String>("select to_char($1 at time zone $2, 'YYYY-MM-DD HH24:MI')")
        .bind(at)
        .bind(&o.cfg.secretary.timezone)
        .fetch_one(&o.db)
        .await
        .unwrap_or_else(|_| at.format("%Y-%m-%d %H:%M UTC").to_string())
}

/// "until 2026-12-07 23:59" or "until you are back".
async fn until_text(o: &Orchestrator, until: Option<DateTime<Utc>>) -> String {
    match until {
        Some(u) => format!("until {}", local(o, u).await),
        None => "until you are back".into(),
    }
}

/// One line for `/status` and the web: where away stands, or `None` when the owner is here.
pub async fn status_line(o: &Orchestrator) -> Option<String> {
    let a = o.away.current()?;
    Some(format!(
        "away since {} {}",
        local(o, a.since).await,
        until_text(o, a.until).await
    ))
}

// ---------------------------------------------------------------- setting and clearing

/// Marks the owner away (or moves the end of an away already set; `since` stays). `by` is the
/// audit name of who did it. Returns what to tell the owner, as plain text.
pub async fn set(o: &Arc<Orchestrator>, by: &str, until: Option<DateTime<Utc>>) -> Result<String> {
    let lock = o.task_lock("away");
    let _held = lock.lock().await;
    let now = db_now(o).await?;
    // An away whose end has passed but that housekeeping has not cleared yet is ended properly
    // first, with its catch-up, rather than silently replaced by this one.
    if let Some(old) = o.away.get()
        && !old.active(Utc::now())
    {
        end(o, old, "orchestrator (away ended)").await?;
    }
    let already = o.away.current();
    let away = Away {
        since: already.as_ref().map_or(now, |a| a.since),
        until,
        by: by.to_owned(),
    };
    o.kv_set(KEY, serde_json::to_value(&away)?).await?;
    o.away.put(Some(away.clone()));
    o.audit(
        by,
        "away.set",
        json!({"since": away.since, "until": away.until, "extended": already.is_some()}),
    )
    .await;
    let until_s = until_text(o, until).await;
    // Both standing sessions are told in so many words; neither needs to work out what away
    // means, and neither can change it.
    tell_secretary(
        o,
        format!(
            "[The owner is away from {} {}] This is a setting the orchestrator enforces, not a \
             wish to interpret. While they are away: keep triaging every message and keep writing \
             a todo for everything addressed to them, exactly as when they are here: they read the \
             list when they are back, and a todo you do not write is lost. Escalate only what is \
             very urgent, with `fleet agent escalate --urgent` (at most {URGENT_PER_DAY} a day; \
             each one sounds on their phone); anything else you would have escalated becomes a \
             todo.",
            local(o, away.since).await,
            until_s
        ),
    )
    .await;
    o.tell_brain(format!(
        "[Owner away] The owner is away from {} {} (set by {by}). The orchestrator now holds \
         their pings (silent), habits, workflow ticks and roadmap starts; running tasks continue \
         and the secretary keeps writing todos. Until they are back, create no task and propose \
         nothing (tasks, replies, admin changes) unless the owner asks you themselves or an \
         [Urgent escalation] cannot wait. Do not relay this as a secretary-note: the secretary \
         has been told. When the owner says they are back, propose `fleet agent admin back`.",
        local(o, away.since).await,
        until_s
    ));
    Ok(if already.is_some() {
        format!("🏖 Still away, now {until_s}.")
    } else {
        format!(
            "🏖 Away {until_s}. Your phone stays silent except for urgent escalations (at most \
             {URGENT_PER_DAY} a day); habits, workflow ticks and roadmap starts wait; the \
             secretary keeps writing todos. /back ends it, with a catch-up."
        )
    })
}

/// Ends away and posts the catch-up. `by`: the audit name of who ended it. Returns what to tell
/// the owner (the catch-up itself is a post of its own).
pub async fn clear(o: &Arc<Orchestrator>, by: &str) -> Result<String> {
    let lock = o.task_lock("away");
    let _held = lock.lock().await;
    let Some(away) = o.away.get() else {
        bail!("you are not away");
    };
    end(o, away, by).await
}

/// Housekeeping: ends an away whose end date has passed, and posts a catch-up that could not be
/// posted before. Decided under the same lock as `set`, so an away the owner has just set again
/// is never the one ended here.
pub async fn expire_if_due(o: &Arc<Orchestrator>) -> Result<()> {
    let pending = o.kv_get(PENDING_KEY).await?.filter(|v| !v.is_null());
    if o.away.get().is_none() && pending.is_none() {
        return Ok(());
    }
    let lock = o.task_lock("away");
    let _held = lock.lock().await;
    if let Some(a) = o.away.get()
        && !a.active(Utc::now())
    {
        end(o, a, "orchestrator (away ended)").await?;
    } else if let Some(p) = o.kv_get(PENDING_KEY).await?.filter(|v| !v.is_null()) {
        // The way back is the one post the owner was promised: tried again until it goes out.
        let away: Away = serde_json::from_value(p).context("the pending catch-up is unreadable")?;
        deliver_catch_up(o, &away).await?;
    }
    Ok(())
}

/// Posts the catch-up for `away` and forgets it as pending once it went out.
async fn deliver_catch_up(o: &Arc<Orchestrator>, away: &Away) -> Result<()> {
    catch_up(o, away).await?;
    sqlx::query("delete from kv where key = $1")
        .bind(PENDING_KEY)
        .execute(&o.db)
        .await?;
    Ok(())
}

/// Ends `away` (held under the "away" lock by the caller): forgets it, tells both sessions, and
/// posts the catch-up. Returns what to tell the owner.
async fn end(o: &Arc<Orchestrator>, away: Away, by: &str) -> Result<String> {
    // The record first, in one transaction: memory and the database never disagree about whether
    // the owner is away, and the catch-up it owes stays pending until it has been posted.
    let mut tx = o.db.begin().await?;
    sqlx::query(
        "insert into kv (key, value) values ($1, $2) on conflict (key) do update set value = $2",
    )
    .bind(PENDING_KEY)
    .bind(serde_json::to_value(&away)?)
    .execute(&mut *tx)
    .await?;
    sqlx::query("delete from kv where key = $1")
        .bind(KEY)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    o.away.put(None);
    // What waited on the owner meanwhile is in the catch-up: the reminders it would otherwise
    // set off all at once, on top of it, start counting again from now.
    if let Err(e) =
        sqlx::query("update human_items set reminded_at = now() where state = 'open' and blocking")
            .execute(&o.db)
            .await
    {
        tracing::warn!("restarting reminders after away failed: {e:#}");
    }
    o.audit(
        by,
        "away.clear",
        json!({"since": away.since, "until": away.until}),
    )
    .await;
    tell_secretary(
        o,
        "[The owner is back] Away has ended: triage and escalate as usual again.".into(),
    )
    .await;
    o.tell_brain(
        "[Owner back] The owner is back: habits, workflow ticks and roadmap starts run again and \
         their pings sound as usual. They were sent a catch-up of what was captured meanwhile."
            .into(),
    );
    // The catch-up is what makes coming back cheap; failing to post it is not fatal, since away
    // has ended either way, and housekeeping tries it again (`expire_if_due`).
    Ok(match deliver_catch_up(o, &away).await {
        Ok(()) => "👋 Welcome back. Your catch-up is in General.".into(),
        Err(e) => {
            tracing::warn!("posting the catch-up failed, retried by housekeeping: {e:#}");
            format!(
                "👋 Welcome back. The catch-up could not be posted yet ({}); it is tried again \
                 every few minutes, and the Inbox has every todo.",
                clip(&format!("{e:#}"), 200)
            )
        }
    })
}

/// Tells the secretary, if the fleet has one (a fleet without feeds has nothing to capture, and
/// telling it would start a session for nothing). A failure is logged: each batch says the same
/// in its own words anyway (see `secretary::batch_text`).
async fn tell_secretary(o: &Arc<Orchestrator>, text: String) {
    if let Err(e) = crate::secretary::tell(o, text).await {
        tracing::warn!("telling the secretary about away failed: {e:#}");
    }
}

// ---------------------------------------------------------------- the catch-up

/// Posts what happened while the owner was away, in General, with a sound: they are back, and
/// this is the one message that should reach them.
pub async fn catch_up(o: &Arc<Orchestrator>, away: &Away) -> Result<i64> {
    let html = catch_up_html(o, away).await?;
    let keyboard: Keyboard = match crate::web::magic_link(o, "/inbox").await {
        Ok(url) => vec![vec![Button::url("📋 Open the Inbox", url)]],
        Err(e) => {
            tracing::warn!("a link to the Inbox for the catch-up failed: {e:#}");
            vec![]
        }
    };
    o.chat
        .send(
            From::Orchestrator,
            None,
            &html,
            keyboard,
            None,
            Notify::Urgent,
        )
        .await
}

/// One todo written while away, with where it came from.
struct Captured {
    title: String,
    open: bool,
    project: Option<String>,
    sender: Option<String>,
}

/// Groups todos by project (those with none last), then by sender, keeping their order.
fn group(todos: Vec<Captured>) -> BTreeMap<(bool, String), BTreeMap<String, Vec<(String, bool)>>> {
    let mut out: BTreeMap<(bool, String), BTreeMap<String, Vec<(String, bool)>>> = BTreeMap::new();
    for t in todos {
        let project = match t.project {
            Some(p) => (false, p),
            None => (true, "no project".into()),
        };
        out.entry(project)
            .or_default()
            .entry(t.sender.unwrap_or_else(|| "someone unknown".into()))
            .or_default()
            .push((t.title, t.open));
    }
    out
}

/// The catch-up's text: within Telegram's limit, whole lines only.
pub async fn catch_up_html(o: &Orchestrator, away: &Away) -> Result<String> {
    let since = away.since;
    let now = db_now(o).await?;
    let days = ((now - since).num_hours() as f64 / 24.0).max(0.0);
    let mut lines: Vec<String> = vec![format!(
        "👋 <b>Welcome back.</b> While you were away (since {}, {:.1} day(s)):",
        esc(&local(o, since).await),
        days
    )];

    // The todos, by project and sender: what the owner most needs, so first.
    let todos: Vec<(String, String, Vec<String>)> =
        sqlx::query_as("select title, status, refs from todos where created_at >= $1 order by id")
            .bind(since)
            .fetch_all(&o.db)
            .await?;
    let first_refs: Vec<String> = todos
        .iter()
        .filter_map(|(_, _, refs)| refs.first().cloned())
        .collect();
    let by_ref = crate::secretary::messages_by_ref(o, &first_refs).await?;
    let mapped: HashMap<(String, String), String> = sqlx::query_as::<_, (String, String, String)>(
        "select source, channel_id, project from feed_channels where project is not null",
    )
    .fetch_all(&o.db)
    .await?
    .into_iter()
    .map(|(s, c, p)| ((s, c), p))
    .collect();
    let open = todos.iter().filter(|(_, s, _)| s == "open").count();
    let captured: Vec<Captured> = todos
        .into_iter()
        .map(|(title, status, refs)| {
            let m = refs.first().and_then(|r| by_ref.get(r));
            Captured {
                title,
                open: status == "open",
                project: m.and_then(|m| {
                    mapped
                        .get(&(m.source.clone(), m.conversation_id.clone()))
                        .cloned()
                }),
                sender: m.and_then(|m| m.author.clone()),
            }
        })
        .collect();
    if captured.is_empty() {
        lines.push("📋 No todos were written for you.".into());
    } else {
        lines.push(format!(
            "📋 <b>{} todo(s)</b> for you, {open} still open (✅ = settled since):",
            captured.len()
        ));
        for ((_, project), senders) in group(captured) {
            lines.push(format!("<b>{}</b>", esc(&project)));
            for (sender, titles) in senders {
                let list: Vec<String> = titles
                    .iter()
                    .map(|(t, open)| format!("{}{}", if *open { "" } else { "✅ " }, clip(t, 80)))
                    .collect();
                lines.push(format!(
                    "  · {} ({}): {}",
                    esc(&clip(&sender, 40)),
                    titles.len(),
                    esc(&clip(&list.join(" · "), 400))
                ));
            }
        }
    }

    // What was urgent enough to sound, and so went to the orchestrator: counted in full, the
    // first ten shown.
    let (urgent_n, urgent): (i64, Vec<String>) = sqlx::query_as(
        "select count(*), coalesce((array_agg(note order by id))[1:10], '{}')
           from secretary_triage where decision = 'escalate' and at >= $1",
    )
    .bind(since)
    .fetch_one(&o.db)
    .await?;
    if urgent_n > 0 {
        lines.push(format!(
            "🚨 <b>Urgent, passed to the orchestrator</b> ({urgent_n}):"
        ));
        for u in &urgent {
            lines.push(format!("  · {}", esc(&clip(u, 200))));
        }
    }
    // New work, which away holds unless the owner asked or something urgent called for it: the
    // tasks created meanwhile (work already running before away is not news). A planner's
    // estimate session is not work.
    let started: Vec<(String, String)> = sqlx::query_as(
        "select id, title from tasks where created_at >= $1 and id <> all($2)
           and kind is distinct from 'estimate' order by created_at",
    )
    .bind(since)
    .bind(crate::model::BUILTIN_TASKS)
    .fetch_all(&o.db)
    .await?;
    if !started.is_empty() {
        lines.push(format!(
            "🛠 <b>New tasks</b> ({}): {}",
            started.len(),
            esc(&clip(
                &started
                    .iter()
                    .map(|(id, t)| format!("{id} {}", clip(t, 60)))
                    .collect::<Vec<_>>()
                    .join(" · "),
                600
            ))
        ));
    }
    let (messages, waiting, habits, workflows): (i64, i64, i64, i64) = sqlx::query_as(
        "select (select coalesce(sum(messages), 0)::int8 from secretary_batches where at >= $1),
                (select count(*) from human_items where state = 'open'),
                (select count(*) from habits where active),
                (select count(*) from workflows where enabled and schedule is not null)",
    )
    .bind(since)
    .fetch_one(&o.db)
    .await?;
    if habits + workflows > 0 || o.cfg.roadmap.enabled {
        let mut held = vec![];
        if habits > 0 {
            held.push(format!("{habits} habit(s)"));
        }
        if workflows > 0 {
            held.push(format!("{workflows} scheduled workflow(s)"));
        }
        if o.cfg.roadmap.enabled {
            held.push("roadmap starts".into());
        }
        lines.push(format!(
            "⏸ Held while you were away, running again now: {}.",
            held.join(", ")
        ));
    }
    if waiting > 0 {
        lines.push(format!("⏳ <b>{waiting}</b> item(s) wait on you (/queue)."));
    }
    lines.push(format!("📨 The secretary read {messages} message(s)."));
    for day in capture_days(o, since, now).await? {
        if day.stalled() {
            lines.push(format!("⚠️ {}", esc(&day.warning())));
        }
    }
    Ok(fit(&lines, 3900))
}

/// Joins whole lines while they fit in `max` characters, saying how many were left out.
fn fit(lines: &[String], max: usize) -> String {
    let mut out = String::new();
    for (i, line) in lines.iter().enumerate() {
        let more = lines.len() - i;
        // Room for this line and, if it is not the last, the note about the rest.
        let note = format!("\n… and {more} more line(s): the Inbox has every todo.");
        if out.chars().count() + line.chars().count() + 1 + note.chars().count() > max {
            out.push_str(&note);
            return out;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(line);
    }
    out
}

// ---------------------------------------------------------------- the capture check

/// One day of the secretary's work, in the owner's time zone.
#[derive(Debug, Clone, PartialEq)]
pub struct CaptureDay {
    pub day: String,
    /// Messages handed to the secretary.
    pub messages: i64,
    /// Of them, to the owner personally (direct, a small group, a mention).
    pub personal: i64,
    /// Todos the secretary wrote.
    pub todos: i64,
}

impl CaptureDay {
    /// Whether capture looks stopped: plenty arrived and nothing was written down.
    pub fn stalled(&self) -> bool {
        self.todos == 0 && (self.personal >= CAPTURE_PERSONAL || self.messages >= CAPTURE_MESSAGES)
    }

    pub fn line(&self) -> String {
        format!(
            "{}: {} message(s), {} to the owner personally, {} new todo(s){}",
            self.day,
            self.messages,
            self.personal,
            self.todos,
            if self.stalled() {
                " ⚠️ capture may have stopped"
            } else {
                ""
            }
        )
    }

    pub fn warning(&self) -> String {
        format!(
            "Capture check: on {} the secretary read {} message(s), {} of them to you \
             personally, and wrote no todo. If that is not right, tell it in the Inbox.",
            self.day, self.messages, self.personal
        )
    }
}

/// The secretary's days from `from` to `to` (every local day the window touches; a window that
/// ends at midnight does not touch the day that starts there), oldest first.
pub async fn capture_days(
    o: &Orchestrator,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<Vec<CaptureDay>> {
    let rows: Vec<(String, i64, i64, i64)> = sqlx::query_as(&format!(
        "with d as (
            select generate_series(($1 at time zone $3)::date, (($2 - interval '1 microsecond') at time zone $3)::date, interval '1 day')::date as day
         ),
         b as (
            select (at at time zone $3)::date as day, sum(messages)::int8 as n
              from secretary_batches where at >= $1 and at < $2 group by 1
         ),
         p as (
            select (m.created_at at time zone $3)::date as day, count(*) as n
              from feed_messages m
              left join feed_conversations v on v.source = m.source and v.conversation_id = m.channel_id
             where m.secretary = 'sent' and m.created_at >= $1 and m.created_at < $2 and {}
             group by 1
         ),
         t as (
            select (created_at at time zone $3)::date as day, count(*) as n
              from todos where created_by = 'secretary' and created_at >= $1 and created_at < $2 group by 1
         )
         select to_char(d.day, 'YYYY-MM-DD'), coalesce(b.n, 0)::int8, coalesce(p.n, 0)::int8, coalesce(t.n, 0)::int8
           from d left join b using (day) left join p using (day) left join t using (day)
          order by d.day",
        crate::secretary::PERSONAL_SQL
    ))
    .bind(from)
    .bind(to)
    .bind(&o.cfg.secretary.timezone)
    .fetch_all(&o.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(day, messages, personal, todos)| CaptureDay {
            day,
            messages,
            personal,
            todos,
        })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::fake::FakeChat;

    #[test]
    fn parses_the_end() {
        assert_eq!(parse_until("").unwrap(), Until::Open);
        assert_eq!(parse_until("  ").unwrap(), Until::Open);
        assert_eq!(parse_until("until").unwrap(), Until::Open);
        assert_eq!(
            parse_until("2026-12-07").unwrap(),
            Until::Day(NaiveDate::from_ymd_opt(2026, 12, 7).unwrap())
        );
        assert_eq!(
            parse_until("until 2026-12-07").unwrap(),
            Until::Day(NaiveDate::from_ymd_opt(2026, 12, 7).unwrap())
        );
        assert_eq!(parse_until("7d").unwrap(), Until::For(7 * 86_400));
        assert_eq!(parse_until("36h").unwrap(), Until::For(36 * 3600));
        assert!(matches!(
            parse_until("2026-12-07T10:00:00Z").unwrap(),
            Until::At(_)
        ));
        assert!(parse_until("next week").is_err());
        assert!(parse_until("2026-13-40").is_err());
        // What the owner may type in any language is an error, never a panic.
        for odd in ["тиждень", "7д", "1 tydzień", "🏖", "99999999999999999d"] {
            assert!(parse_until(odd).is_err(), "{odd}");
        }
    }

    #[test]
    fn away_ends_by_itself() {
        let now = Utc::now();
        let a = Away {
            since: now,
            until: Some(now + chrono::Duration::hours(1)),
            by: "owner".into(),
        };
        assert!(a.active(now));
        assert!(!a.active(now + chrono::Duration::hours(2)));
        let open = Away { until: None, ..a };
        assert!(open.active(now + chrono::Duration::days(400)));
    }

    #[test]
    fn only_urgent_sounds_while_away() {
        assert_eq!(effective(Notify::Sound, true), Notify::Silent);
        assert_eq!(effective(Notify::Urgent, true), Notify::Urgent);
        assert_eq!(effective(Notify::Silent, true), Notify::Silent);
        assert_eq!(effective(Notify::Sound, false), Notify::Sound);
        assert_eq!(effective(Notify::Urgent, false), Notify::Urgent);
    }

    #[tokio::test]
    async fn the_quiet_chat_silences_pings_only_while_away() {
        let fake = Arc::new(FakeChat::default());
        let state = Arc::new(State::default());
        let quiet = Quiet::new(fake.clone(), state.clone());
        quiet
            .send(From::Orchestrator, None, "one", vec![], None, Notify::Sound)
            .await
            .unwrap();
        state.put(Some(Away {
            since: Utc::now(),
            until: None,
            by: "owner".into(),
        }));
        quiet
            .send(From::Orchestrator, None, "two", vec![], None, Notify::Sound)
            .await
            .unwrap();
        quiet
            .send(
                From::Orchestrator,
                None,
                "three",
                vec![],
                None,
                Notify::Urgent,
            )
            .await
            .unwrap();
        assert_eq!(fake.notify_of("one"), Some(Notify::Sound));
        assert_eq!(fake.notify_of("two"), Some(Notify::Silent));
        assert_eq!(fake.notify_of("three"), Some(Notify::Urgent));
        // An away whose end has passed holds no more, before anything clears it.
        state.put(Some(Away {
            since: Utc::now() - chrono::Duration::days(2),
            until: Some(Utc::now() - chrono::Duration::hours(1)),
            by: "owner".into(),
        }));
        quiet
            .send(
                From::Orchestrator,
                None,
                "four",
                vec![],
                None,
                Notify::Sound,
            )
            .await
            .unwrap();
        assert_eq!(fake.notify_of("four"), Some(Notify::Sound));
    }

    #[test]
    fn the_capture_check() {
        let day = |messages, personal, todos| CaptureDay {
            day: "2026-11-24".into(),
            messages,
            personal,
            todos,
        };
        // The day that started this: plenty to the owner, nothing written down.
        assert!(day(240, 30, 0).stalled());
        assert!(day(120, 0, 0).stalled());
        assert!(day(40, 5, 0).stalled());
        // A quiet day is a quiet day, and any todo at all means capture is working.
        assert!(!day(30, 2, 0).stalled());
        assert!(!day(240, 30, 1).stalled());
        assert!(day(240, 30, 0).line().contains("capture may have stopped"));
        assert!(!day(3, 0, 0).line().contains("capture"));
    }

    #[test]
    fn todos_group_by_project_then_sender() {
        let t = |title: &str, project: Option<&str>, sender: Option<&str>| Captured {
            title: title.into(),
            open: true,
            project: project.map(Into::into),
            sender: sender.map(Into::into),
        };
        let g = group(vec![
            t("a", Some("dap"), Some("Bob")),
            t("b", None, Some("Ann")),
            t("c", Some("bioins"), Some("Ann")),
            t("d", Some("dap"), Some("Bob")),
            t("e", Some("dap"), None),
        ]);
        let projects: Vec<&str> = g.keys().map(|(_, p)| p.as_str()).collect();
        // Projects by name, the ones with none last.
        assert_eq!(projects, ["bioins", "dap", "no project"]);
        let dap = &g[&(false, "dap".to_string())];
        assert_eq!(dap["Bob"].len(), 2);
        assert_eq!(dap["someone unknown"].len(), 1);
    }

    #[test]
    fn the_catch_up_keeps_whole_lines() {
        let lines: Vec<String> = (0..100)
            .map(|i| format!("line {i} {}", "x".repeat(80)))
            .collect();
        let s = fit(&lines, 1000);
        assert!(s.chars().count() <= 1000);
        assert!(s.contains("more line(s)"));
        assert!(
            s.lines()
                .all(|l| l.starts_with("line ") || l.starts_with("…"))
        );
        assert_eq!(fit(&lines[..2], 1000), lines[..2].join("\n"));
    }
}
