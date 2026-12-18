//! The owner's Google Calendar in the fleet: a copy of their calendars and the events of the ones
//! they show, read from Google on a timer, and the changes they make on the Calendar page
//! (create, edit, delete, answer an invitation), written to Google first and then into the copy
//! from Google's answer.
//!
//! **Reading.** Every `FLEET_GCAL_SYNC_MINUTES` the calendar list is read, and each shown calendar
//! reads what changed in its window (`FLEET_GCAL_PAST_DAYS` back to `FLEET_GCAL_FUTURE_DAYS`
//! ahead) since its last good read, deletions included (`updatedMin`, with a margin, so a gap
//! misses nothing). Every `FLEET_GCAL_FULL_SYNC_HOURS`, or when the owner asks, it reads the whole
//! window again, which is the only read that may drop an event the copy has and Google no longer
//! lists, and never one that stopped at the cap. Recurring events are read as their occurrences
//! (`singleEvents`), so the copy needs no recurrence rules. A read of changes lists only events in
//! the window, so one moved out of it (or occurrences a shortened series lost) stay in the copy
//! until the next full read, which also drops everything outside the window. A write upserts an event only when it
//! is at least as new as the row (Google's `updated`), so a read that overlaps a change can never
//! put an older version back.
//!
//! **Changing.** Only the owner, from the web page (`api`, as `Actor::Owner`): never the brain or
//! an agent. A change to one event carries the `etag` the page showed (`If-Match`), so an event
//! someone changed meanwhile is refused and shown as it is now. Whether guests are told is the
//! owner's choice every time (`sendUpdates`); the page asks. A series is changed as a whole only
//! in its words (title, place, notes): its times are changed one occurrence at a time, since
//! moving a whole series means rewriting its rule, which Google's own editor does better.
//!
//! **Privacy.** The tables are kept from `db_read` (`fleet:no-read`), and the audit records which
//! calendar and event changed, never their words.

use std::sync::{Arc, LazyLock};

use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Duration, NaiveDate, Utc};
use fleet_feeds::{GoogleCredentials, google::GoogleAuth};
use serde_json::{Value, json};
use sqlx::{FromRow, PgPool};

use crate::{
    config::CalendarConfig,
    core::Orchestrator,
    gcal::{self, CalendarEntry, EventQuery, Failure, Google, Listed, Notify, Wall, When},
};

/// Minutes added to the window of a read of changes, so a read that ran late misses nothing.
const MARGIN_MINUTES: i64 = 5;
/// The page asks for a read of changes when the copy is older than this.
const PAGE_FRESH_SECS: i64 = 60;
/// The longest range the page may ask for at once.
const MAX_RANGE_DAYS: i64 = 400;
/// Days kept clear of a full read's edges when it drops what it did not list: Google decides
/// whether an all-day event is in the window by the calendar's zone, which can be a day off UTC.
const EDGE_DAYS: i64 = 2;
const LOCK: &str = "~gcal-sync";
const KV_STATE: &str = "gcal_sync";

/// The window a read covers.
#[derive(Debug, Clone, Copy)]
pub struct Window {
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
}

impl Window {
    pub fn around(now: DateTime<Utc>, cfg: &CalendarConfig) -> Self {
        Self {
            from: now - Duration::days(cfg.past_days),
            to: now + Duration::days(cfg.future_days),
        }
    }
}

#[derive(Debug, Clone, FromRow)]
struct CalRow {
    id: String,
    last_ok_at: Option<DateTime<Utc>>,
    last_full_sync_at: Option<DateTime<Utc>>,
}

// ---------------------------------------------------------------- the copy

/// Keeps the calendar list as Google has it: names, colours and access change, a calendar the
/// owner left goes (with its events), and one new to the list is shown unless all it gives is
/// free/busy.
pub async fn store_calendars(db: &PgPool, list: &[CalendarEntry]) -> Result<()> {
    let mut tx = db.begin().await?;
    for c in list {
        sqlx::query(
            "insert into gcal_calendars (id, name, color, role, is_primary, chosen)
             values ($1, $2, $3, $4, $5, $4 <> 'freeBusyReader')
             on conflict (id) do update set name = excluded.name, color = excluded.color,
                 role = excluded.role, is_primary = excluded.is_primary",
        )
        .bind(&c.id)
        .bind(&c.name)
        .bind(&c.color)
        .bind(&c.role)
        .bind(c.primary)
        .execute(&mut *tx)
        .await?;
    }
    let ids: Vec<String> = list.iter().map(|c| c.id.clone()).collect();
    sqlx::query("delete from gcal_calendars where not (id = any($1))")
        .bind(&ids)
        .execute(&mut *tx)
        .await?;
    // A calendar the owner hid keeps no events here.
    sqlx::query(
        "delete from gcal_events e using gcal_calendars c
         where c.id = e.calendar_id and not c.chosen",
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Puts one event in the copy, unless the copy already has a newer version of it.
async fn upsert(conn: &mut sqlx::PgConnection, calendar: &str, e: &gcal::Event) -> Result<()> {
    let (start_at, start_date) = split(e.start);
    let (end_at, end_date) = split(e.end);
    sqlx::query(
        "insert into gcal_events (calendar_id, id, etag, status, title, location, description,
             start_at, end_at, start_date, end_date, time_zone, recurring_event_id, attendees,
             organizer_email, organizer_self, my_response, html_link, meet_link, updated_at,
             description_lossy)
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18,
                 $19, $20, $21)
         on conflict (calendar_id, id) do update set
             etag = excluded.etag, status = excluded.status, title = excluded.title,
             location = excluded.location, description = excluded.description,
             start_at = excluded.start_at, end_at = excluded.end_at,
             start_date = excluded.start_date, end_date = excluded.end_date,
             time_zone = excluded.time_zone, recurring_event_id = excluded.recurring_event_id,
             attendees = excluded.attendees, organizer_email = excluded.organizer_email,
             organizer_self = excluded.organizer_self, my_response = excluded.my_response,
             html_link = excluded.html_link, meet_link = excluded.meet_link,
             updated_at = excluded.updated_at, description_lossy = excluded.description_lossy,
             synced_at = now()
         where gcal_events.updated_at is null or excluded.updated_at is null
            or excluded.updated_at >= gcal_events.updated_at",
    )
    .bind(calendar)
    .bind(&e.id)
    .bind(&e.etag)
    .bind(&e.status)
    .bind(&e.title)
    .bind(&e.location)
    .bind(&e.description)
    .bind(start_at)
    .bind(end_at)
    .bind(start_date)
    .bind(end_date)
    .bind(&e.time_zone)
    .bind(&e.recurring_event_id)
    .bind(e.attendees_json())
    .bind(&e.organizer_email)
    .bind(e.organizer_self)
    .bind(e.my_response())
    .bind(&e.html_link)
    .bind(&e.meet_link)
    .bind(e.updated)
    .bind(e.description_lossy)
    .execute(conn)
    .await?;
    Ok(())
}

fn split(w: When) -> (Option<DateTime<Utc>>, Option<NaiveDate>) {
    match w {
        When::At(t) => (Some(t), None),
        When::Day(d) => (None, Some(d)),
    }
}

/// What one calendar's read did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ReadOutcome {
    pub stored: usize,
    pub dropped: usize,
    /// A full read that stopped at the cap, so it dropped nothing.
    pub truncated: bool,
}

/// One calendar's read: everything in the window (`full`), or what changed since `since`. Stored
/// in one transaction; recorded on the calendar either way.
///
/// `advance`: whether a read that worked moves the calendar's mark of what it has read
/// (`last_ok_at`, where the next read of changes starts). A read for one purpose (a series after
/// the owner changed it) does not, nor does a read of changes that stopped at the cap: the changes
/// before its start would be skipped for good.
pub async fn read_calendar(
    db: &PgPool,
    g: &Google,
    calendar: &str,
    window: Window,
    since: Option<DateTime<Utc>>,
    max_events: usize,
    advance: bool,
) -> Result<ReadOutcome> {
    let began = Utc::now();
    let full = since.is_none();
    let outcome = read_calendar_inner(db, g, calendar, window, since, max_events, began).await;
    let error = outcome
        .as_ref()
        .err()
        .map(|e| crate::chat::clip(&format!("{e:#}"), 400));
    let advance = advance && outcome.as_ref().is_ok_and(|o| full || !o.truncated);
    sqlx::query(
        "update gcal_calendars set last_sync_at = now(),
             last_ok_at = case when $2::text is null and $6 then $3 else last_ok_at end,
             last_full_sync_at = case when $2::text is null and $4 then $3 else last_full_sync_at end,
             truncated = case when $2::text is null and $4 then $5 else truncated end,
             last_error = $2
         where id = $1",
    )
    .bind(calendar)
    .bind(&error)
    .bind(began)
    .bind(full)
    .bind(outcome.as_ref().is_ok_and(|o| o.truncated))
    .bind(advance)
    .execute(db)
    .await?;
    outcome
}

async fn read_calendar_inner(
    db: &PgPool,
    g: &Google,
    calendar: &str,
    window: Window,
    since: Option<DateTime<Utc>>,
    max_events: usize,
    began: DateTime<Utc>,
) -> Result<ReadOutcome> {
    let q = EventQuery {
        time_min: window.from,
        time_max: window.to,
        updated_min: since,
    };
    let mut listed = Vec::new();
    let mut page: Option<String> = None;
    let mut truncated = false;
    loop {
        let p = g.events(calendar, &q, page.as_deref()).await?;
        listed.extend(p.items.iter().filter_map(gcal::parse));
        page = p.next;
        if page.is_none() {
            break;
        }
        if listed.len() >= max_events {
            truncated = true;
            break;
        }
    }
    let mut out = ReadOutcome {
        truncated,
        ..Default::default()
    };
    let mut tx = db.begin().await?;
    let mut seen = Vec::new();
    for item in &listed {
        match item {
            Listed::Event(e) => {
                upsert(&mut tx, calendar, e).await?;
                seen.push(e.id.clone());
                out.stored += 1;
            }
            Listed::Cancelled(id) => {
                out.dropped += sqlx::query(
                    "delete from gcal_events where calendar_id = $1 and (id = $2 or recurring_event_id = $2)",
                )
                .bind(calendar)
                .bind(id)
                .execute(&mut *tx)
                .await?
                .rows_affected() as usize;
            }
        }
    }
    // Only a whole read of the window knows that what it did not list is gone, and only well
    // inside the window's edges; never what the owner wrote while it read. It also lets go of
    // what lies outside the window, which no read keeps up to date.
    if since.is_none() && !truncated {
        out.dropped += sqlx::query(
            "delete from gcal_events where calendar_id = $1 and synced_at < $5 and (
                 (not (id = any($2))
                  and coalesce(start_at, start_date::timestamp at time zone 'UTC') < $4
                  and coalesce(end_at, end_date::timestamp at time zone 'UTC') > $3)
              or coalesce(end_at, end_date::timestamp at time zone 'UTC') < $6
              or coalesce(start_at, start_date::timestamp at time zone 'UTC') > $7)",
        )
        .bind(calendar)
        .bind(&seen)
        .bind(window.from + Duration::days(EDGE_DAYS))
        .bind(window.to - Duration::days(EDGE_DAYS))
        .bind(began)
        .bind(window.from - Duration::days(EDGE_DAYS))
        .bind(window.to + Duration::days(EDGE_DAYS))
        .execute(&mut *tx)
        .await?
        .rows_affected() as usize;
    }
    tx.commit().await?;
    Ok(out)
}

/// The whole sync: the calendar list, then each shown calendar, in full when it is due (or
/// `force_full`). One calendar that fails does not stop the others; the list failing stops all,
/// since it says which calendars there are.
pub async fn sync(
    db: &PgPool,
    g: &Google,
    cfg: &CalendarConfig,
    force_full: bool,
    now: DateTime<Utc>,
) -> Result<Value> {
    let list = g.calendars().await.context("reading the calendar list")?;
    store_calendars(db, &list).await?;
    let rows: Vec<CalRow> = sqlx::query_as(
        "select id, last_ok_at, last_full_sync_at from gcal_calendars where chosen order by id",
    )
    .fetch_all(db)
    .await?;
    let window = Window::around(now, cfg);
    let mut errors = Vec::new();
    let mut events = 0;
    for c in rows {
        let full = force_full
            || c.last_ok_at.is_none()
            || c.last_full_sync_at
                .is_none_or(|at| now - at >= Duration::hours(cfg.full_sync_hours));
        let since = (!full)
            .then(|| {
                c.last_ok_at
                    .map(|at| at - Duration::minutes(MARGIN_MINUTES))
            })
            .flatten();
        let mut read = read_calendar(db, g, &c.id, window, since, cfg.max_events, true).await;
        // Google lists changes only from so far back: a calendar whose last read is older than
        // that is read whole instead.
        if since.is_some()
            && matches!(
                read.as_ref()
                    .err()
                    .and_then(|e| e.downcast_ref::<Failure>()),
                Some(Failure::Api { status: 410, .. })
            )
        {
            read = read_calendar(db, g, &c.id, window, None, cfg.max_events, true).await;
        }
        match read {
            Ok(o) => events += o.stored,
            Err(e) => {
                // A refused credential is the same for every calendar: say it once.
                if matches!(e.downcast_ref::<Failure>(), Some(Failure::Refused(_))) {
                    return Err(e);
                }
                errors.push(format!("{}: {e:#}", c.id));
            }
        }
    }
    Ok(json!({"calendars": list.len(), "events": events, "errors": errors}))
}

// ---------------------------------------------------------------- the owner's sign-in

/// The calendar API as the owner, kept while the credential stays the same: its access token and
/// its connections to Google outlive one sync.
static GOOGLE: LazyLock<std::sync::Mutex<Option<(GoogleCredentials, Google)>>> =
    LazyLock::new(Default::default);

/// The owner's calendar credential, when all three keys are set.
async fn credentials(o: &Orchestrator) -> Result<Option<GoogleCredentials>> {
    let id = o.secret(gcal::FOLDER, gcal::CLIENT_ID_KEY).await?;
    let secret = o.secret(gcal::FOLDER, gcal::CLIENT_SECRET_KEY).await?;
    let refresh = o.secret(gcal::FOLDER, gcal::REFRESH_TOKEN_KEY).await?;
    Ok(match (id, secret, refresh) {
        (Some(i), Some(s), Some(r)) => Some(GoogleCredentials::new(i.trim(), s.trim(), r.trim())),
        _ => None,
    })
}

/// The calendar API as the owner, or `None` while the credential is not set. The sign-in (and
/// its access token) is kept while the credential stays the same, so a sync every few minutes
/// does not ask Google for a new token each time.
pub async fn google(o: &Orchestrator) -> Result<Option<Google>> {
    let Some(creds) = credentials(o).await? else {
        return Ok(None);
    };
    let mut slot = GOOGLE
        .lock()
        .map_err(|_| anyhow::anyhow!("calendar sign-in poisoned"))?;
    if let Some((c, g)) = &*slot
        && c.client_id == creds.client_id
        && c.client_secret == creds.client_secret
        && c.refresh_token == creds.refresh_token
    {
        return Ok(Some(g.clone()));
    }
    let g = Google::new(
        Arc::new(GoogleAuth::new(creds.clone())),
        gcal::DEFAULT_BASE_URL,
    )?;
    *slot = Some((creds, g.clone()));
    Ok(Some(g))
}

async fn need_google(o: &Orchestrator) -> Result<Google> {
    google(o)
        .await?
        .context("Google Calendar is not connected: set its credential on the Integrations page")
}

// ---------------------------------------------------------------- syncing

/// From housekeeping: starts a sync in the background when one is due. Nothing starts while one
/// runs, and nothing at all while the credential is not set.
pub fn tick(o: &Arc<Orchestrator>) {
    let o = o.clone();
    tokio::spawn(async move {
        let lock = o.task_lock(LOCK);
        let Ok(_held) = lock.try_lock() else {
            return;
        };
        let due = match last_sync(&o).await {
            Ok(at) => at
                .is_none_or(|at| Utc::now() - at >= Duration::minutes(o.cfg.calendar.sync_minutes)),
            Err(e) => {
                tracing::warn!("reading when the calendar was last read failed: {e:#}");
                return;
            }
        };
        if due {
            run_sync(&o, false).await;
        }
    });
}

/// A sync now, in the background: the owner's Refresh (in full), or the page finding the copy
/// stale. `false` when one is running already.
pub fn sync_soon(o: &Arc<Orchestrator>, full: bool) -> bool {
    let lock = o.task_lock(LOCK);
    let Ok(held) = lock.try_lock_owned() else {
        return false;
    };
    let o = o.clone();
    tokio::spawn(async move {
        let _held = held;
        run_sync(&o, full).await;
    });
    true
}

fn syncing(o: &Orchestrator) -> bool {
    o.task_lock(LOCK).try_lock().is_err()
}

async fn last_sync(o: &Orchestrator) -> Result<Option<DateTime<Utc>>> {
    Ok(o.kv_get(KV_STATE)
        .await?
        .and_then(|v| v["at"].as_str().and_then(|t| t.parse().ok())))
}

/// One sync, recorded where the Calendar and Integrations pages read it. Never fails.
async fn run_sync(o: &Orchestrator, full: bool) {
    let g = match google(o).await {
        Ok(Some(g)) => g,
        Ok(None) => {
            crate::integrations::forget("gcal");
            return;
        }
        Err(e) => {
            tracing::warn!("reading the calendar credential failed: {e:#}");
            return;
        }
    };
    let now = Utc::now();
    let result = sync(&o.db, &g, &o.cfg.calendar, full, now).await;
    let prev = o.kv_get(KV_STATE).await.ok().flatten().unwrap_or(json!({}));
    let state = match &result {
        Ok(v) => {
            let errors: Vec<String> = v["errors"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|e| e.as_str().map(str::to_owned))
                .collect();
            let error = (!errors.is_empty()).then(|| crate::chat::clip(&errors.join("; "), 600));
            crate::integrations::report(
                "gcal",
                if error.is_none() { "ok" } else { "error" },
                error.clone(),
            );
            json!({"at": now, "ok_at": if error.is_none() { json!(now) } else { prev["ok_at"].clone() }, "error": error})
        }
        Err(e) => {
            let error = crate::chat::clip(&format!("{e:#}"), 600);
            tracing::warn!("reading Google Calendar failed: {error}");
            crate::integrations::report("gcal", "error", Some(error.clone()));
            json!({"at": now, "ok_at": prev["ok_at"], "error": error})
        }
    };
    if let Err(e) = o.kv_set(KV_STATE, state).await {
        tracing::warn!("recording the calendar sync failed: {e:#}");
    }
}

// ---------------------------------------------------------------- the page

#[derive(FromRow)]
struct EventRow {
    calendar_id: String,
    id: String,
    etag: Option<String>,
    status: String,
    title: String,
    location: Option<String>,
    description: Option<String>,
    description_lossy: bool,
    all_day: bool,
    start_local: String,
    end_local: String,
    recurring_event_id: Option<String>,
    attendees: Value,
    organizer_email: Option<String>,
    organizer_self: bool,
    my_response: Option<String>,
    html_link: Option<String>,
    meet_link: Option<String>,
}

/// The Calendar page: the calendars, how the copy stands, and the events of the shown calendars
/// that touch the days `from` to `to` (inclusive), in the fleet's zone (`FLEET_TIMEZONE`): a
/// timed event as wall times `YYYY-MM-DDTHH:MM`, an all-day one as its first and last day.
pub async fn page_json(o: &Arc<Orchestrator>, from: NaiveDate, to: NaiveDate) -> Result<Value> {
    ensure!(to >= from, "the range ends before it starts");
    ensure!(
        (to - from).num_days() <= MAX_RANGE_DAYS,
        "at most {MAX_RANGE_DAYS} days at once"
    );
    let tz = &o.cfg.secretary.timezone;
    let configured = credentials(o).await?.is_some();
    let state = o.kv_get(KV_STATE).await?.unwrap_or(json!({}));
    if configured
        && state["at"]
            .as_str()
            .and_then(|t| t.parse::<DateTime<Utc>>().ok())
            .is_none_or(|at| (Utc::now() - at).num_seconds() >= PAGE_FRESH_SECS)
    {
        sync_soon(o, false);
    }
    let (today, hour): (NaiveDate, i32) = sqlx::query_as(
        "select (now() at time zone $1)::date, extract(hour from now() at time zone $1)::int",
    )
    .bind(tz)
    .fetch_one(&o.db)
    .await?;
    let calendars: Vec<(
        String,
        String,
        Option<String>,
        String,
        bool,
        bool,
        Option<String>,
    )> = sqlx::query_as(
        "select id, name, color, role, is_primary, chosen, last_error from gcal_calendars
             order by is_primary desc, role in ('owner', 'writer') desc, lower(name)",
    )
    .fetch_all(&o.db)
    .await?;
    let account = calendars.iter().find(|c| c.4).map(|c| c.0.clone());
    let rows: Vec<EventRow> = sqlx::query_as(
        "select e.calendar_id, e.id, e.etag, e.status, e.title, e.location, e.description,
                e.description_lossy, e.start_at is null as all_day,
                case when e.start_at is null then to_char(e.start_date, 'YYYY-MM-DD')
                     else to_char(e.start_at at time zone $1, 'YYYY-MM-DD\"T\"HH24:MI') end as start_local,
                case when e.start_at is null then to_char(e.end_date - 1, 'YYYY-MM-DD')
                     else to_char(e.end_at at time zone $1, 'YYYY-MM-DD\"T\"HH24:MI') end as end_local,
                e.recurring_event_id, e.attendees, e.organizer_email, e.organizer_self,
                e.my_response, e.html_link, e.meet_link
         from gcal_events e join gcal_calendars c on c.id = e.calendar_id and c.chosen
         where (e.start_at is not null
                and e.start_at < (($3::date + 1)::timestamp at time zone $1)
                and e.end_at > ($2::date::timestamp at time zone $1))
            or (e.start_date is not null and e.start_date <= $3 and e.end_date > $2)
         order by coalesce(e.start_at, e.start_date::timestamp at time zone $1), e.title
         limit 5000",
    )
    .bind(tz)
    .bind(from)
    .bind(to)
    .fetch_all(&o.db)
    .await?;
    Ok(json!({
        "configured": configured,
        "account": account,
        "timezone": tz,
        "today": today,
        // The hour now in the fleet's zone, where a new event starts by default.
        "hour": hour,
        "syncing": syncing(o),
        "sync": {"at": state["at"], "ok_at": state["ok_at"], "error": state["error"]},
        "calendars": calendars.iter().map(|c| json!({
            "id": c.0, "name": c.1, "color": c.2, "role": c.3, "primary": c.4, "chosen": c.5,
            "writable": matches!(c.3.as_str(), "owner" | "writer"), "error": c.6,
        })).collect::<Vec<_>>(),
        "events": rows.iter().map(|e| {
            // Google's `self` is the calendar the copy is on: on a colleague's calendar, the
            // colleague. The page's "you" is the owner's address on every calendar, and an answer
            // is theirs only on their own calendar.
            let attendees: Vec<Value> = e.attendees.as_array().into_iter().flatten().map(|a| {
                let mut a = a.clone();
                let mine = account.as_deref().is_some_and(|me| {
                    a["email"].as_str().is_some_and(|x| x.eq_ignore_ascii_case(me))
                });
                a["self"] = json!(mine);
                a
            }).collect();
            let own_calendar = account.as_deref() == Some(e.calendar_id.as_str());
            json!({
                "calendar": e.calendar_id, "id": e.id, "etag": e.etag, "status": e.status,
                "title": e.title, "location": e.location, "description": e.description,
                "description_lossy": e.description_lossy,
                "all_day": e.all_day, "start": e.start_local, "end": e.end_local,
                "series": e.recurring_event_id, "attendees": attendees,
                "organizer": e.organizer_email, "organizer_self": e.organizer_self,
                "my_response": if own_calendar { json!(e.my_response) } else { Value::Null },
                "html_link": e.html_link, "meet_link": e.meet_link,
            })
        }).collect::<Vec<_>>(),
    }))
}

// ---------------------------------------------------------------- the owner's changes

/// What the owner typed for an event: every field optional, as an edit changes only some.
#[derive(Debug, Default, Clone)]
pub struct Draft {
    pub title: Option<String>,
    pub location: Option<String>,
    pub description: Option<String>,
    pub start: Option<Wall>,
    /// For an all-day event the last day, which Google wants as the day after.
    pub end: Option<Wall>,
    pub guests: Option<Vec<String>>,
}

impl Draft {
    pub fn from_json(b: &Value) -> Result<Self> {
        let text = |k: &str| b[k].as_str().map(|s| s.trim().to_owned());
        let wall = |k: &str| -> Result<Option<Wall>> {
            match b[k].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                None => Ok(None),
                Some(s) => Wall::parse(s)
                    .map(Some)
                    .with_context(|| format!("{k} is YYYY-MM-DD or YYYY-MM-DDTHH:MM, not {s:?}")),
            }
        };
        let guests = match &b["guests"] {
            Value::Null => None,
            Value::Array(list) => {
                let mut out = Vec::new();
                for g in list {
                    let g = g
                        .as_str()
                        .context("a guest is an address")?
                        .trim()
                        .to_lowercase();
                    ensure!(
                        g.len() <= 254
                            && g.split_once('@')
                                .is_some_and(|(a, d)| !a.is_empty() && d.contains('.'))
                            && !g.chars().any(|c| c.is_whitespace() || c == ',' || c == '<'),
                        "{g:?} is not an email address"
                    );
                    if !out.contains(&g) {
                        out.push(g);
                    }
                }
                ensure!(out.len() <= 100, "at most 100 guests");
                Some(out)
            }
            _ => bail!("guests is a list of addresses"),
        };
        Ok(Self {
            title: text("title"),
            location: text("location"),
            description: text("description"),
            start: wall("start")?,
            end: wall("end")?,
            guests,
        })
    }

    fn times(&self) -> Result<Option<(Wall, Wall)>> {
        Ok(match (self.start, self.end) {
            (None, None) => None,
            (Some(s), Some(e)) => {
                match (s, e) {
                    (Wall::Day(a), Wall::Day(b)) => {
                        ensure!(b >= a, "the event ends before it starts")
                    }
                    (Wall::At(a), Wall::At(b)) => ensure!(b > a, "the event ends before it starts"),
                    _ => bail!("start and end are both days or both times"),
                }
                Some((s, e))
            }
            _ => bail!("start and end go together"),
        })
    }

    /// Google's fields for this draft. Text fields left empty are cleared, except the title.
    fn body(&self, tz: &str) -> Result<Value> {
        let mut b = serde_json::Map::new();
        if let Some(t) = &self.title {
            ensure!(!t.is_empty(), "the title is empty");
            ensure!(
                t.chars().count() <= 500,
                "the title is longer than 500 characters"
            );
            b.insert("summary".into(), json!(t));
        }
        if let Some(l) = &self.location {
            b.insert("location".into(), json!(l));
        }
        if let Some(d) = &self.description {
            ensure!(
                d.chars().count() <= 8000,
                "the notes are longer than 8000 characters"
            );
            b.insert("description".into(), json!(d));
        }
        if let Some((s, e)) = self.times()? {
            let e = match e {
                Wall::Day(d) => Wall::Day(d.succ_opt().context("too far ahead")?),
                at => at,
            };
            b.insert("start".into(), s.google(tz));
            b.insert("end".into(), e.google(tz));
        }
        if let Some(g) = &self.guests {
            b.insert(
                "attendees".into(),
                Value::Array(g.iter().map(|a| json!({"email": a})).collect()),
            );
        }
        Ok(Value::Object(b))
    }
}

/// Whether a change applies to one occurrence or to its whole series.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    This,
    Series,
}

impl Scope {
    pub fn parse(s: Option<&str>) -> Result<Self> {
        match s.unwrap_or("this") {
            "this" => Ok(Scope::This),
            "series" => Ok(Scope::Series),
            other => bail!("scope is this or series, not {other:?}"),
        }
    }
}

/// A calendar the owner may change events in.
async fn writable(db: &PgPool, calendar: &str) -> Result<()> {
    let role: Option<String> =
        sqlx::query_scalar("select role from gcal_calendars where id = $1 and chosen")
            .bind(calendar)
            .fetch_optional(db)
            .await?;
    match role.as_deref() {
        None => bail!("no shown calendar {calendar:?}"),
        Some("owner" | "writer") => Ok(()),
        Some(_) => bail!("this calendar is read-only for you"),
    }
}

/// Puts what Google answered in the copy and returns it as the page shows events.
async fn keep(db: &PgPool, calendar: &str, v: &Value) -> Result<Option<String>> {
    match gcal::parse(v) {
        Some(Listed::Event(e)) => {
            let mut conn = db.acquire().await?;
            upsert(&mut conn, calendar, &e).await?;
            Ok(Some(e.id.clone()))
        }
        Some(Listed::Cancelled(id)) => {
            drop_event(db, calendar, &id).await?;
            Ok(None)
        }
        None => Ok(None),
    }
}

async fn drop_event(db: &PgPool, calendar: &str, id: &str) -> Result<()> {
    sqlx::query("delete from gcal_events where calendar_id = $1 and id = $2")
        .bind(calendar)
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// After a refused change: the event as Google has it now goes into the copy (or out of it), so
/// the page shows what the owner's change would have overwritten. The refusal is what is returned.
async fn refused(db: &PgPool, g: &Google, calendar: &str, id: &str, f: Failure) -> anyhow::Error {
    if matches!(f, Failure::Conflict | Failure::Gone) {
        match g.event(calendar, id).await {
            Ok(v) => {
                let _ = keep(db, calendar, &v).await;
            }
            Err(Failure::Gone) => {
                let _ = drop_event(db, calendar, id).await;
            }
            Err(_) => {}
        }
    }
    f.into()
}

/// The series an event belongs to, from the copy.
async fn series_of(db: &PgPool, calendar: &str, id: &str) -> Result<String> {
    let series: Option<Option<String>> = sqlx::query_scalar(
        "select recurring_event_id from gcal_events where calendar_id = $1 and id = $2",
    )
    .bind(calendar)
    .bind(id)
    .fetch_optional(db)
    .await?;
    series
        .flatten()
        .context("this event is not part of a series")
}

/// A new event in `calendar`.
pub async fn create(
    db: &PgPool,
    g: &Google,
    tz: &str,
    calendar: &str,
    d: &Draft,
    notify: Notify,
) -> Result<Option<String>> {
    writable(db, calendar).await?;
    ensure!(
        d.title.as_deref().is_some_and(|t| !t.is_empty()),
        "the event needs a title"
    );
    ensure!(d.times()?.is_some(), "the event needs a start and an end");
    let v = g.insert(calendar, &d.body(tz)?, notify).await?;
    keep(db, calendar, &v).await
}

/// Changes an event, or (`Series`) its whole series' words. `etag` is the version the owner saw.
#[allow(clippy::too_many_arguments)]
pub async fn update(
    db: &PgPool,
    g: &Google,
    tz: &str,
    calendar: &str,
    id: &str,
    etag: Option<&str>,
    d: &Draft,
    scope: Scope,
    notify: Notify,
    window: Window,
) -> Result<Option<String>> {
    writable(db, calendar).await?;
    match scope {
        Scope::This => {
            let mut body = d.body(tz)?;
            ensure!(
                body.as_object().is_some_and(|b| !b.is_empty()),
                "nothing to change"
            );
            if let Some(guests) = &d.guests {
                // Google replaces the whole guest list: the guests who stay keep their answers,
                // and the owner's own line (the page lists only the others) stays as it is.
                let current = match g.event(calendar, id).await {
                    Ok(v) => v,
                    Err(f) => return Err(refused(db, g, calendar, id, f).await),
                };
                let now: Vec<Value> = current["attendees"].as_array().cloned().unwrap_or_default();
                let same = |a: &Value, email: &str| {
                    a["email"]
                        .as_str()
                        .is_some_and(|e| e.eq_ignore_ascii_case(email))
                };
                // A line with no address (the page cannot name it) stays too.
                let mut list: Vec<Value> = now
                    .iter()
                    .filter(|a| a["self"].as_bool() == Some(true) || a["email"].as_str().is_none())
                    .cloned()
                    .collect();
                for email in guests {
                    if list.iter().any(|a| same(a, email)) {
                        continue;
                    }
                    list.push(
                        now.iter()
                            .find(|a| same(a, email))
                            .cloned()
                            .unwrap_or_else(|| json!({"email": email})),
                    );
                }
                body["attendees"] = Value::Array(list);
            }
            match g.patch(calendar, id, &body, notify, etag).await {
                Ok(v) => keep(db, calendar, &v).await,
                Err(f) => Err(refused(db, g, calendar, id, f).await),
            }
        }
        Scope::Series => {
            ensure!(
                d.start.is_none() && d.end.is_none(),
                "a whole series' times are changed in Google Calendar; here, one occurrence at a time"
            );
            ensure!(
                d.guests.is_none(),
                "guests are changed one occurrence at a time here"
            );
            let body = d.body(tz)?;
            ensure!(
                body.as_object().is_some_and(|b| !b.is_empty()),
                "nothing to change"
            );
            let series = series_of(db, calendar, id).await?;
            let began = Utc::now();
            g.patch(calendar, &series, &body, notify, None).await?;
            reread_series(db, g, calendar, window, began).await;
            Ok(Some(id.to_owned()))
        }
    }
}

/// After a series changed, its occurrences in the copy are read again: they all changed in
/// Google, and a read of what changed since just before brings every one.
async fn reread_series(
    db: &PgPool,
    g: &Google,
    calendar: &str,
    window: Window,
    began: DateTime<Utc>,
) {
    if let Err(e) = read_calendar(
        db,
        g,
        calendar,
        window,
        Some(began - Duration::minutes(1)),
        5000,
        false,
    )
    .await
    {
        tracing::warn!("reading a changed series again failed: {e:#}");
    }
}

/// Deletes an event, or (`Series`) its whole series.
pub async fn delete(
    db: &PgPool,
    g: &Google,
    calendar: &str,
    id: &str,
    etag: Option<&str>,
    scope: Scope,
    notify: Notify,
) -> Result<()> {
    writable(db, calendar).await?;
    match scope {
        Scope::This => match g.delete(calendar, id, notify, etag).await {
            Ok(()) | Err(Failure::Gone) => drop_event(db, calendar, id).await,
            Err(f) => Err(refused(db, g, calendar, id, f).await),
        },
        Scope::Series => {
            let series = series_of(db, calendar, id).await?;
            match g.delete(calendar, &series, notify, None).await {
                Ok(()) | Err(Failure::Gone) => {}
                Err(f) => return Err(f.into()),
            }
            sqlx::query(
                "delete from gcal_events where calendar_id = $1 and (id = $2 or recurring_event_id = $2)",
            )
            .bind(calendar)
            .bind(&series)
            .execute(db)
            .await?;
            Ok(())
        }
    }
}

/// The owner's answer to an invitation. Google keeps the answer in the guest list, so the event is
/// read fresh and the list sent back with only the owner's own answer changed.
pub async fn rsvp(
    db: &PgPool,
    g: &Google,
    calendar: &str,
    id: &str,
    response: &str,
    notify: Notify,
) -> Result<Option<String>> {
    ensure!(
        matches!(response, "accepted" | "declined" | "tentative"),
        "the answer is accepted, declined or tentative"
    );
    // On another calendar, Google's "self" is that calendar's owner: answering there would answer
    // for them. The owner answers on their own calendar.
    let own: Option<bool> =
        sqlx::query_scalar("select is_primary from gcal_calendars where id = $1 and chosen")
            .bind(calendar)
            .fetch_optional(db)
            .await?;
    match own {
        None => bail!("no shown calendar {calendar:?}"),
        Some(false) => bail!("invitations are answered on your own calendar"),
        Some(true) => {}
    }
    let current = match g.event(calendar, id).await {
        Ok(v) => v,
        Err(f) => return Err(refused(db, g, calendar, id, f).await),
    };
    let mut attendees = current["attendees"].as_array().cloned().unwrap_or_default();
    let me = attendees
        .iter_mut()
        .find(|a| a["self"].as_bool() == Some(true))
        .context("you are not a guest of this event")?;
    me["responseStatus"] = json!(response);
    let etag = current["etag"].as_str();
    match g
        .patch(calendar, id, &json!({"attendees": attendees}), notify, etag)
        .await
    {
        Ok(v) => keep(db, calendar, &v).await,
        Err(f) => Err(refused(db, g, calendar, id, f).await),
    }
}

/// The owner's request from the Calendar page: `refresh`, `choose`, `create`, `update`,
/// `delete` or `rsvp`. Audited without the event's words.
pub async fn act(o: &Arc<Orchestrator>, op: &str, b: &Value) -> Result<Value> {
    let tz = o.cfg.secretary.timezone.clone();
    let s = |k: &str| {
        b[k].as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let need = |k: &str| s(k).with_context(|| format!("{k} is required"));
    let notify = if b["notify"].as_bool() == Some(true) {
        Notify::All
    } else {
        Notify::None
    };
    match op {
        "refresh" => {
            need_google(o).await?;
            if !sync_soon(o, true) {
                return Ok(json!({"done": "already reading Google Calendar"}));
            }
            o.audit("owner", "calendar.refresh", json!({})).await;
            Ok(json!({"done": "reading Google Calendar; the page updates when it is done"}))
        }
        "choose" => {
            let calendar = need("calendar")?;
            let chosen = b["chosen"].as_bool().context("chosen is required")?;
            let changed = sqlx::query(
                "update gcal_calendars set chosen = $2,
                     last_full_sync_at = case when $2 then null else last_full_sync_at end
                 where id = $1",
            )
            .bind(&calendar)
            .bind(chosen)
            .execute(&o.db)
            .await?
            .rows_affected();
            ensure!(changed == 1, "no calendar {calendar:?}");
            if !chosen {
                sqlx::query("delete from gcal_events where calendar_id = $1")
                    .bind(&calendar)
                    .execute(&o.db)
                    .await?;
            }
            o.audit(
                "owner",
                "calendar.choose",
                json!({"calendar": calendar, "chosen": chosen}),
            )
            .await;
            sync_soon(o, false);
            Ok(json!({"done": if chosen { "shown" } else { "hidden" }}))
        }
        "create" => {
            let calendar = need("calendar")?;
            let g = need_google(o).await?;
            let id = create(&o.db, &g, &tz, &calendar, &Draft::from_json(b)?, notify).await?;
            o.audit(
                "owner",
                "calendar.create",
                json!({"calendar": calendar, "event": id, "notify": notify == Notify::All}),
            )
            .await;
            Ok(json!({"done": "added to Google Calendar", "id": id}))
        }
        "update" => {
            let calendar = need("calendar")?;
            let id = need("event")?;
            let scope = Scope::parse(b["scope"].as_str())?;
            let g = need_google(o).await?;
            let draft = Draft::from_json(b)?;
            let etag = s("etag");
            let kept = update(
                &o.db,
                &g,
                &tz,
                &calendar,
                &id,
                etag.as_deref(),
                &draft,
                scope,
                notify,
                Window::around(Utc::now(), &o.cfg.calendar),
            )
            .await?;
            o.audit(
                "owner",
                "calendar.update",
                json!({"calendar": calendar, "event": id, "series": scope == Scope::Series,
                       "notify": notify == Notify::All}),
            )
            .await;
            Ok(json!({"done": "changed in Google Calendar", "id": kept}))
        }
        "delete" => {
            let calendar = need("calendar")?;
            let id = need("event")?;
            let scope = Scope::parse(b["scope"].as_str())?;
            let g = need_google(o).await?;
            let etag = s("etag");
            delete(&o.db, &g, &calendar, &id, etag.as_deref(), scope, notify).await?;
            o.audit(
                "owner",
                "calendar.delete",
                json!({"calendar": calendar, "event": id, "series": scope == Scope::Series,
                       "notify": notify == Notify::All}),
            )
            .await;
            Ok(json!({"done": "deleted from Google Calendar"}))
        }
        "rsvp" => {
            let calendar = need("calendar")?;
            let id = need("event")?;
            let response = need("response")?;
            let g = need_google(o).await?;
            let kept = rsvp(&o.db, &g, &calendar, &id, &response, notify).await?;
            o.audit(
                "owner",
                "calendar.rsvp",
                json!({"calendar": calendar, "event": id, "response": response,
                       "notify": notify == Notify::All}),
            )
            .await;
            Ok(json!({"done": "answered", "id": kept}))
        }
        other => bail!("unknown operation {other:?}"),
    }
}

/// The Integrations page's Test: who the credential signs in as, and how many calendars it sees.
pub async fn test(o: &Orchestrator) -> Result<Value> {
    let g = need_google(o).await?;
    let me = g.primary().await?;
    let all = g.calendars().await?;
    Ok(json!({"ok": true, "detail": format!(
        "Signed in as {}; {} calendar{} on the list",
        me.id, all.len(), if all.len() == 1 { "" } else { "s" }
    )}))
}

/// What the Integrations page shows about the calendar: the account, the calendars shown, and the
/// last read.
pub async fn integration_meta(o: &Orchestrator) -> Result<Value> {
    let account: Option<String> =
        sqlx::query_scalar("select id from gcal_calendars where is_primary limit 1")
            .fetch_optional(&o.db)
            .await?;
    let (all, shown): (i64, i64) =
        sqlx::query_as("select count(*), count(*) filter (where chosen) from gcal_calendars")
            .fetch_one(&o.db)
            .await?;
    let state = o.kv_get(KV_STATE).await?.unwrap_or(json!({}));
    Ok(json!({
        "account": account, "calendars": all, "shown": shown,
        "last_read": state["at"], "last_ok": state["ok_at"], "error": state["error"],
        "link": "/calendar",
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{body_partial_json, header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    async fn test_db() -> Option<PgPool> {
        let url = std::env::var("TEST_DATABASE_URL").ok()?;
        let admin = PgPool::connect(&url)
            .await
            .expect("TEST_DATABASE_URL unreachable");
        let name = format!(
            "fleet_cal_{}",
            crate::web::random_token()
                .to_lowercase()
                .replace(['-', '_'], "")
        );
        let name = &name[..name.len().min(40)];
        sqlx::query(&format!("create database {name}"))
            .execute(&admin)
            .await
            .unwrap();
        let base = url.rsplit_once('/').map(|(b, _)| b.to_owned()).unwrap();
        let db = PgPool::connect(&format!("{base}/{name}")).await.unwrap();
        crate::MIGRATOR.run(&db).await.unwrap();
        Some(db)
    }

    /// A Google with a token endpoint that always signs in, at the mock server.
    async fn google(server: &MockServer) -> Google {
        Mock::given(method("POST"))
            .and(path("/token"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"access_token": "ya29.test", "expires_in": 3600})),
            )
            .mount(server)
            .await;
        let creds = GoogleCredentials::new("cid", "csecret", "refresh")
            .with_token_uri(format!("{}/token", server.uri()));
        Google::new(
            Arc::new(GoogleAuth::new(creds)),
            &format!("{}/v3", server.uri()),
        )
        .unwrap()
    }

    async fn calendar_list(server: &MockServer, items: Value) {
        Mock::given(method("GET"))
            .and(path("/v3/users/me/calendarList"))
            .and(header("authorization", "Bearer ya29.test"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"items": items})))
            .mount(server)
            .await;
    }

    fn test_window() -> Window {
        Window::around(
            "2026-12-18T08:00:00Z".parse().unwrap(),
            &CalendarConfig::test(),
        )
    }

    fn timed(id: &str, start: &str, end: &str, title: &str, updated: &str) -> Value {
        json!({"id": id, "etag": format!("\"{id}-{updated}\""), "status": "confirmed",
               "summary": title, "start": {"dateTime": start}, "end": {"dateTime": end},
               "updated": updated})
    }

    async fn titles(db: &PgPool) -> Vec<(String, String)> {
        sqlx::query_as("select id, title from gcal_events order by id")
            .fetch_all(db)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_sync_keeps_a_copy_and_only_a_full_read_drops_events() {
        let Some(db) = test_db().await else {
            eprintln!("skipped: TEST_DATABASE_URL not set");
            return;
        };
        let server = MockServer::start().await;
        let g = google(&server).await;
        calendar_list(
            &server,
            json!([
                {"id": "me@x.io", "summary": "Me", "primary": true, "accessRole": "owner", "backgroundColor": "#0190fe"},
                {"id": "busy@x.io", "summary": "Busy", "accessRole": "freeBusyReader"}
            ]),
        )
        .await;
        // The first read is a full one (no updatedMin), and pages.
        Mock::given(method("GET"))
            .and(path("/v3/calendars/me@x.io/events"))
            .and(query_param("singleEvents", "true"))
            .and(query_param("pageToken", "p2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"items": [
                {"id": "trip", "summary": "Trip", "start": {"date": "2026-12-24"}, "end": {"date": "2026-12-27"},
                 "updated": "2026-12-01T00:00:00Z"}
            ]})))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v3/calendars/me@x.io/events"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "items": [
                    timed("standup", "2026-12-18T09:00:00Z", "2026-12-18T09:15:00Z", "Standup", "2026-12-01T00:00:00Z"),
                    timed("review", "2026-12-18T12:00:00Z", "2026-12-18T13:00:00Z", "Review", "2026-12-01T00:00:00Z"),
                    {"id": "broken"}
                ],
                "nextPageToken": "p2"
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        let cfg = CalendarConfig::test();
        let now: DateTime<Utc> = "2026-12-18T08:00:00Z".parse().unwrap();
        let v = sync(&db, &g, &cfg, false, now).await.unwrap();
        assert_eq!(v["errors"], json!([]), "{v}");
        assert_eq!(
            titles(&db).await,
            vec![
                ("review".into(), "Review".into()),
                ("standup".into(), "Standup".into()),
                ("trip".into(), "Trip".into())
            ]
        );
        let chosen: Vec<(String, bool)> =
            sqlx::query_as("select id, chosen from gcal_calendars order by id")
                .fetch_all(&db)
                .await
                .unwrap();
        assert_eq!(
            chosen,
            vec![("busy@x.io".into(), false), ("me@x.io".into(), true)],
            "free/busy alone is not shown by default"
        );

        // A read of changes: one renamed, one cancelled. Nothing else is dropped, though the read
        // does not list them.
        server.reset().await;
        let g = google(&server).await;
        calendar_list(
            &server,
            json!([{"id": "me@x.io", "summary": "Me", "primary": true, "accessRole": "owner"}]),
        )
        .await;
        Mock::given(method("GET"))
            .and(path("/v3/calendars/me@x.io/events"))
            .and(query_param("showDeleted", "true"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"items": [
                timed("standup", "2026-12-18T09:00:00Z", "2026-12-18T09:15:00Z", "Daily", "2026-12-18T08:01:00Z"),
                {"id": "review", "status": "cancelled"}
            ]})))
            .expect(1)
            .mount(&server)
            .await;
        sync(&db, &g, &cfg, false, now + Duration::minutes(10))
            .await
            .unwrap();
        assert_eq!(
            titles(&db).await,
            vec![
                ("standup".into(), "Daily".into()),
                ("trip".into(), "Trip".into())
            ]
        );
        server.verify().await;

        // An older version never replaces a newer one.
        let stale = timed(
            "standup",
            "2026-12-18T09:00:00Z",
            "2026-12-18T09:15:00Z",
            "Old",
            "2026-12-01T00:00:00Z",
        );
        keep(&db, "me@x.io", &stale).await.unwrap();
        assert_eq!(titles(&db).await[0].1, "Daily");

        // A full read drops what Google no longer lists.
        server.reset().await;
        let g = google(&server).await;
        calendar_list(
            &server,
            json!([{"id": "me@x.io", "summary": "Me", "primary": true, "accessRole": "owner"}]),
        )
        .await;
        Mock::given(method("GET"))
            .and(path("/v3/calendars/me@x.io/events"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"items": [
                timed("standup", "2026-12-18T09:00:00Z", "2026-12-18T09:15:00Z", "Daily", "2026-12-18T08:01:00Z")
            ]})))
            .mount(&server)
            .await;
        sync(&db, &g, &cfg, true, now + Duration::minutes(20))
            .await
            .unwrap();
        assert_eq!(titles(&db).await, vec![("standup".into(), "Daily".into())]);

        // A calendar the owner left goes, with its events.
        server.reset().await;
        let g = google(&server).await;
        calendar_list(&server, json!([])).await;
        sync(&db, &g, &cfg, false, now + Duration::minutes(30))
            .await
            .unwrap();
        assert!(titles(&db).await.is_empty());
    }

    #[tokio::test]
    async fn changes_go_to_google_first_and_a_stale_one_is_refused() {
        let Some(db) = test_db().await else {
            eprintln!("skipped: TEST_DATABASE_URL not set");
            return;
        };
        let server = MockServer::start().await;
        let g = google(&server).await;
        store_calendars(
            &db,
            &[
                CalendarEntry {
                    id: "me@x.io".into(),
                    name: "Me".into(),
                    color: None,
                    role: "owner".into(),
                    primary: true,
                },
                CalendarEntry {
                    id: "holidays".into(),
                    name: "Holidays".into(),
                    color: None,
                    role: "reader".into(),
                    primary: false,
                },
            ],
        )
        .await
        .unwrap();

        // Create: wall time with the fleet's zone, guests told only when asked.
        Mock::given(method("POST"))
            .and(path("/v3/calendars/me@x.io/events"))
            .and(query_param("sendUpdates", "none"))
            .and(body_partial_json(json!({
                "summary": "Planning",
                "start": {"dateTime": "2026-12-19T10:00:00", "timeZone": "Europe/Kyiv"},
                "end": {"dateTime": "2026-12-19T11:00:00", "timeZone": "Europe/Kyiv"},
                "attendees": [{"email": "ann@x.io"}]
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(timed(
                "plan1",
                "2026-12-19T08:00:00Z",
                "2026-12-19T09:00:00Z",
                "Planning",
                "2026-12-18T08:00:00Z",
            )))
            .expect(1)
            .mount(&server)
            .await;
        let draft = Draft::from_json(&json!({"title": "Planning", "start": "2026-12-19T10:00",
                                             "end": "2026-12-19T11:00", "guests": ["Ann@x.io"]}))
        .unwrap();
        let id = create(&db, &g, "Europe/Kyiv", "me@x.io", &draft, Notify::None)
            .await
            .unwrap();
        assert_eq!(id.as_deref(), Some("plan1"));
        assert_eq!(titles(&db).await, vec![("plan1".into(), "Planning".into())]);

        // A read-only calendar takes no events.
        let err = create(&db, &g, "Europe/Kyiv", "holidays", &draft, Notify::None)
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("read-only"), "{err:#}");

        // An all-day event's last day goes to Google as the day after.
        Mock::given(method("POST"))
            .and(path("/v3/calendars/me@x.io/events"))
            .and(body_partial_json(json!({"start": {"date": "2026-12-24"}, "end": {"date": "2026-12-27"}})))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "trip", "summary": "Trip", "start": {"date": "2026-12-24"}, "end": {"date": "2026-12-27"}
            })))
            .expect(1)
            .mount(&server)
            .await;
        let trip =
            Draft::from_json(&json!({"title": "Trip", "start": "2026-12-24", "end": "2026-12-26"}))
                .unwrap();
        create(&db, &g, "Europe/Kyiv", "me@x.io", &trip, Notify::None)
            .await
            .unwrap();

        // A change made on a version someone has changed since: refused, and the copy shows
        // Google's version.
        Mock::given(method("PATCH"))
            .and(path("/v3/calendars/me@x.io/events/plan1"))
            .and(header("if-match", "\"old\""))
            .respond_with(ResponseTemplate::new(412))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v3/calendars/me@x.io/events/plan1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(timed(
                "plan1",
                "2026-12-19T08:00:00Z",
                "2026-12-19T09:00:00Z",
                "Planning (moved)",
                "2026-12-18T09:00:00Z",
            )))
            .mount(&server)
            .await;
        let rename = Draft::from_json(&json!({"title": "Plan"})).unwrap();
        let err = update(
            &db,
            &g,
            "Europe/Kyiv",
            "me@x.io",
            "plan1",
            Some("\"old\""),
            &rename,
            Scope::This,
            Notify::All,
            test_window(),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(err.downcast_ref::<Failure>(), Some(Failure::Conflict)),
            "{err:#}"
        );
        assert_eq!(titles(&db).await[0].1, "Planning (moved)");

        // A series' times are not changed here.
        let err = update(
            &db,
            &g,
            "Europe/Kyiv",
            "me@x.io",
            "plan1",
            None,
            &Draft::from_json(&json!({"start": "2026-12-19T10:00", "end": "2026-12-19T12:00"}))
                .unwrap(),
            Scope::Series,
            Notify::None,
            test_window(),
        )
        .await
        .unwrap_err();
        assert!(
            format!("{err:#}").contains("one occurrence at a time"),
            "{err:#}"
        );

        // Deleting: with the etag, guests told.
        Mock::given(method("DELETE"))
            .and(path("/v3/calendars/me@x.io/events/trip"))
            .and(query_param("sendUpdates", "all"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        delete(
            &db,
            &g,
            "me@x.io",
            "trip",
            Some("\"t\""),
            Scope::This,
            Notify::All,
        )
        .await
        .unwrap();
        assert_eq!(titles(&db).await.len(), 1);
        server.verify().await;
    }

    #[tokio::test]
    async fn an_answer_changes_only_the_owners_own_line() {
        let Some(db) = test_db().await else {
            eprintln!("skipped: TEST_DATABASE_URL not set");
            return;
        };
        let server = MockServer::start().await;
        let g = google(&server).await;
        store_calendars(
            &db,
            &[CalendarEntry {
                id: "me@x.io".into(),
                name: "Me".into(),
                color: None,
                role: "owner".into(),
                primary: true,
            }],
        )
        .await
        .unwrap();
        let mut invite = timed(
            "inv",
            "2026-12-19T08:00:00Z",
            "2026-12-19T09:00:00Z",
            "Sync",
            "2026-12-18T08:00:00Z",
        );
        invite["etag"] = json!("\"e1\"");
        invite["attendees"] = json!([
            {"email": "lead@x.io", "organizer": true, "responseStatus": "accepted"},
            {"email": "me@x.io", "self": true, "responseStatus": "needsAction"}
        ]);
        Mock::given(method("GET"))
            .and(path("/v3/calendars/me@x.io/events/inv"))
            .respond_with(ResponseTemplate::new(200).set_body_json(invite.clone()))
            .mount(&server)
            .await;
        let mut answered = invite.clone();
        answered["attendees"][1]["responseStatus"] = json!("accepted");
        answered["updated"] = json!("2026-12-18T10:00:00Z");
        Mock::given(method("PATCH"))
            .and(path("/v3/calendars/me@x.io/events/inv"))
            .and(header("if-match", "\"e1\""))
            .and(body_partial_json(json!({"attendees": [
                {"email": "lead@x.io", "responseStatus": "accepted"},
                {"email": "me@x.io", "responseStatus": "accepted"}
            ]})))
            .respond_with(ResponseTemplate::new(200).set_body_json(answered))
            .expect(1)
            .mount(&server)
            .await;
        rsvp(&db, &g, "me@x.io", "inv", "accepted", Notify::All)
            .await
            .unwrap();
        let mine: Option<String> =
            sqlx::query_scalar("select my_response from gcal_events where id = 'inv'")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(mine.as_deref(), Some("accepted"));
        assert!(
            rsvp(&db, &g, "me@x.io", "inv", "maybe", Notify::None)
                .await
                .is_err()
        );
        server.verify().await;

        // A new guest list: the guest who stays keeps their answer, the owner's own line stays.
        Mock::given(method("PATCH"))
            .and(path("/v3/calendars/me@x.io/events/inv"))
            .and(body_partial_json(json!({"attendees": [
                {"email": "me@x.io", "self": true},
                {"email": "lead@x.io", "responseStatus": "accepted", "organizer": true},
                {"email": "new@x.io"}
            ]})))
            .respond_with(ResponseTemplate::new(200).set_body_json(invite.clone()))
            .expect(1)
            .mount(&server)
            .await;
        let guests = Draft::from_json(&json!({"guests": ["LEAD@x.io", "new@x.io"]})).unwrap();
        update(
            &db,
            &g,
            "Europe/Kyiv",
            "me@x.io",
            "inv",
            Some("\"e1\""),
            &guests,
            Scope::This,
            Notify::None,
            test_window(),
        )
        .await
        .unwrap();
        server.verify().await;
    }

    #[test]
    fn drafts_are_checked() {
        let d = |v: Value| Draft::from_json(&v);
        assert!(d(json!({"guests": ["not an address"]})).is_err());
        assert!(d(json!({"guests": "a@b.io"})).is_err());
        assert!(
            d(json!({"start": "2026-12-19T10:00"}))
                .unwrap()
                .times()
                .is_err(),
            "an end too"
        );
        assert!(
            d(json!({"start": "2026-12-19", "end": "2026-12-19T10:00"}))
                .unwrap()
                .times()
                .is_err(),
            "days and times do not mix"
        );
        assert!(
            d(json!({"start": "2026-12-19T10:00", "end": "2026-12-19T09:00"}))
                .unwrap()
                .times()
                .is_err()
        );
        assert!(
            d(json!({"start": "2026-12-19", "end": "2026-12-19"}))
                .unwrap()
                .times()
                .unwrap()
                .is_some(),
            "a one-day event"
        );
        assert_eq!(
            d(json!({"guests": ["A@x.io", "a@x.io"]}))
                .unwrap()
                .guests
                .unwrap(),
            vec!["a@x.io".to_owned()]
        );
        assert!(
            d(json!({"title": ""})).unwrap().body("UTC").is_err(),
            "an empty title"
        );
    }
}
