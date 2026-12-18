//! Google Calendar's REST API (v3), called as the owner, and the shape of an event as the fleet
//! keeps it. Nothing here touches the database: `calendar` keeps the copy and decides what may be
//! done; this module only speaks to Google.
//!
//! The owner's credential is an "authorized user" OAuth credential in the `gcal` secret folder,
//! with the scopes `calendar.events` (read and change events) and `calendar.calendarlist.readonly`
//! (the calendars they have). Access tokens come from `fleet_feeds::google::GoogleAuth`, shared
//! with Google Chat's code; a token lives in memory only.
//!
//! Calendar ids are email-like (`team@group.calendar.google.com`, `en.uk#holiday@…`), so every id
//! goes into a URL as a percent-encoded path segment, never pasted in.

use std::{fmt, sync::Arc};

use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use fleet_feeds::{FeedError, google::GoogleAuth};
use reqwest::{Method, StatusCode, Url};
use serde_json::{Value, json};

use crate::chat::clip;

/// The secret folder holding the owner's Google credential for the calendar. Its own folder,
/// not Google Chat's: the calendar may be another account, and a credential that stops working
/// for one should not take the other down.
pub const FOLDER: &str = "gcal";
pub const CLIENT_ID_KEY: &str = "GOOGLE_CLIENT_ID";
pub const CLIENT_SECRET_KEY: &str = "GOOGLE_CLIENT_SECRET";
pub const REFRESH_TOKEN_KEY: &str = "GOOGLE_REFRESH_TOKEN";

pub const DEFAULT_BASE_URL: &str = "https://www.googleapis.com/calendar/v3";

/// The most events one page of `events.list` returns (Google's own maximum).
pub const PAGE_SIZE: usize = 2500;
/// The longest description kept, in characters.
const MAX_DESCRIPTION: usize = 8000;
/// The most guests kept per event.
const MAX_ATTENDEES: usize = 200;

/// Why a call to Google failed, told apart where the fleet acts differently on it.
#[derive(Debug)]
pub enum Failure {
    /// The credential was refused: the owner has to authorise again.
    Refused(String),
    /// `If-Match` did not hold: the event changed in Google since the owner saw it.
    Conflict,
    /// The event or calendar is not there (any more).
    Gone,
    /// Google said no, with its reason.
    Api { status: u16, message: String },
    /// Google could not be reached, or answered something unreadable.
    Transport(String),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failure::Refused(why) => write!(
                f,
                "Google refused the calendar credential ({why}); authorise again and set a new \
                 GOOGLE_REFRESH_TOKEN on the Integrations page"
            ),
            Failure::Conflict => f.write_str(
                "this event changed in Google Calendar since you opened it; it is shown as it is \
                 now, so make your change again",
            ),
            Failure::Gone => f.write_str("Google Calendar no longer has this event"),
            Failure::Api { status, message } => {
                write!(f, "Google Calendar answered {status}: {message}")
            }
            Failure::Transport(why) => write!(f, "Google Calendar could not be reached: {why}"),
        }
    }
}

impl std::error::Error for Failure {}

impl From<FeedError> for Failure {
    fn from(e: FeedError) -> Self {
        if fleet_feeds::google::is_fatal(&e) {
            let FeedError::Api(code) = &e else {
                unreachable!("is_fatal holds only for Api errors")
            };
            return Failure::Refused(code.clone());
        }
        Failure::Transport(e.to_string())
    }
}

/// How the owner wants guests told of a change: Google's `sendUpdates`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notify {
    All,
    None,
}

impl Notify {
    fn param(self) -> &'static str {
        match self {
            Notify::All => "all",
            Notify::None => "none",
        }
    }
}

/// A calendar the owner has, from their calendar list.
#[derive(Debug, Clone, PartialEq)]
pub struct CalendarEntry {
    pub id: String,
    pub name: String,
    pub color: Option<String>,
    /// `owner`, `writer`, `reader` or `freeBusyReader`.
    pub role: String,
    pub primary: bool,
}

impl CalendarEntry {
    fn parse(v: &Value) -> Option<Self> {
        let id = v["id"].as_str()?.to_owned();
        let name = v["summaryOverride"]
            .as_str()
            .or(v["summary"].as_str())
            .unwrap_or(&id)
            .to_owned();
        Some(Self {
            name: clip(&name, 200),
            color: v["backgroundColor"]
                .as_str()
                .filter(|c| is_hex_color(c))
                .map(str::to_owned),
            role: v["accessRole"].as_str().unwrap_or("reader").to_owned(),
            primary: v["primary"].as_bool().unwrap_or(false),
            id,
        })
    }
}

fn is_hex_color(c: &str) -> bool {
    c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|ch| ch.is_ascii_hexdigit())
}

/// When an event starts or ends: a moment, or a whole day (an all-day event's end is the day
/// after its last, as Google has it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    At(DateTime<Utc>),
    Day(NaiveDate),
}

impl When {
    fn parse(v: &Value) -> Option<Self> {
        if let Some(d) = v["date"].as_str() {
            return NaiveDate::parse_from_str(d, "%Y-%m-%d").ok().map(When::Day);
        }
        let t = v["dateTime"].as_str()?;
        DateTime::parse_from_rfc3339(t)
            .ok()
            .map(|t| When::At(t.with_timezone(&Utc)))
    }
}

/// A guest, as shown on the event.
#[derive(Debug, Clone, PartialEq)]
pub struct Attendee {
    pub email: String,
    pub name: Option<String>,
    /// `needsAction`, `declined`, `tentative` or `accepted`.
    pub response: String,
    pub is_self: bool,
    pub organizer: bool,
}

/// An event as the fleet keeps it. Everything in it was written by someone (often not the
/// owner): it is shown as text and never acted on.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub id: String,
    /// `confirmed`, `tentative` or `cancelled` (gone, in a read that lists deletions).
    pub status: String,
    pub etag: Option<String>,
    pub title: String,
    pub location: Option<String>,
    pub description: Option<String>,
    /// The description kept is not Google's own: its formatting or links were taken out (or its
    /// end cut), so writing the kept text back would lose them.
    pub description_lossy: bool,
    pub start: When,
    pub end: When,
    pub time_zone: Option<String>,
    pub recurring_event_id: Option<String>,
    pub attendees: Vec<Attendee>,
    pub organizer_email: Option<String>,
    pub organizer_self: bool,
    pub html_link: Option<String>,
    pub meet_link: Option<String>,
    pub updated: Option<DateTime<Utc>>,
}

impl Event {
    /// The owner's own answer to the invitation, when they are a guest.
    pub fn my_response(&self) -> Option<&str> {
        self.attendees
            .iter()
            .find(|a| a.is_self)
            .map(|a| a.response.as_str())
    }

    pub fn attendees_json(&self) -> Value {
        Value::Array(
            self.attendees
                .iter()
                .map(|a| {
                    json!({"email": a.email, "name": a.name, "response": a.response,
                           "self": a.is_self, "organizer": a.organizer})
                })
                .collect(),
        )
    }
}

/// What a read lists: an event, or one that is gone (cancelled, or deleted since the last read).
#[derive(Debug, Clone, PartialEq)]
pub enum Listed {
    Event(Box<Event>),
    Cancelled(String),
}

/// Reads one item of `events.list` or one event. `None` for an item that says too little to
/// keep (no id, no times), which is skipped rather than failing the read.
pub fn parse(v: &Value) -> Option<Listed> {
    let id = v["id"].as_str().filter(|s| !s.is_empty())?.to_owned();
    let status = v["status"].as_str().unwrap_or("confirmed");
    if status == "cancelled" {
        return Some(Listed::Cancelled(id));
    }
    let start = When::parse(&v["start"])?;
    // An end missing, or of the other kind, is taken as the shortest event of the start's kind:
    // the next day for an all-day one (its end is the day after its last), the same moment else.
    let end = match (start, When::parse(&v["end"])) {
        (When::Day(_), Some(e @ When::Day(_))) | (When::At(_), Some(e @ When::At(_))) => e,
        (When::Day(d), _) => When::Day(d.succ_opt()?),
        (at, _) => at,
    };
    let raw_description = v["description"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let description = raw_description
        .map(plain_text)
        .filter(|s| !s.is_empty())
        .map(|s| clip(&s, MAX_DESCRIPTION));
    let attendees = v["attendees"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|a| {
                    Some(Attendee {
                        email: a["email"].as_str()?.to_owned(),
                        name: a["displayName"]
                            .as_str()
                            .filter(|n| !n.trim().is_empty())
                            .map(|n| clip(n, 200)),
                        response: a["responseStatus"]
                            .as_str()
                            .unwrap_or("needsAction")
                            .to_owned(),
                        is_self: a["self"].as_bool().unwrap_or(false),
                        organizer: a["organizer"].as_bool().unwrap_or(false),
                    })
                })
                .take(MAX_ATTENDEES)
                .collect()
        })
        .unwrap_or_default();
    let meet = v["hangoutLink"].as_str().map(str::to_owned).or_else(|| {
        v["conferenceData"]["entryPoints"]
            .as_array()?
            .iter()
            .find(|p| p["entryPointType"] == "video")?["uri"]
            .as_str()
            .map(str::to_owned)
    });
    Some(Listed::Event(Box::new(Event {
        id,
        status: status.to_owned(),
        etag: v["etag"].as_str().map(str::to_owned),
        title: clip(v["summary"].as_str().unwrap_or("").trim(), 500),
        location: v["location"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| clip(s, 500)),
        description_lossy: raw_description.is_some_and(|r| description.as_deref() != Some(r)),
        description,
        start,
        end,
        time_zone: v["start"]["timeZone"].as_str().map(str::to_owned),
        recurring_event_id: v["recurringEventId"].as_str().map(str::to_owned),
        attendees,
        organizer_email: v["organizer"]["email"].as_str().map(str::to_owned),
        organizer_self: v["organizer"]["self"].as_bool().unwrap_or(false),
        html_link: v["htmlLink"].as_str().and_then(https_only),
        meet_link: meet.as_deref().and_then(https_only),
        updated: v["updated"]
            .as_str()
            .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
            .map(|t| t.with_timezone(&Utc)),
    })))
}

/// A link the page may put in an `href`: an `https` URL and nothing else, so a `javascript:` or
/// `data:` link in someone's invitation can never become one.
pub fn https_only(s: &str) -> Option<String> {
    let url = Url::parse(s.trim()).ok()?;
    (url.scheme() == "https" && url.host_str().is_some()).then(|| url.to_string())
}

/// An event description as plain text. Google keeps descriptions as HTML when they were written
/// in its editor (`<br>`, `<b>`, `<a href>`), and as text otherwise; the page shows text only,
/// so line breaks become newlines, every tag goes, and the five common entities are decoded.
pub fn plain_text(s: &str) -> String {
    if !s.contains('<') && !s.contains('&') {
        return s.trim().to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('>') else {
            // An unclosed bracket is text.
            out.push_str(&rest[start..]);
            rest = "";
            break;
        };
        let inner = &rest[start + 1..start + end];
        let closing = inner.starts_with('/');
        let tag = inner
            .trim_start_matches('/')
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        // A line break, or the end of a block: one newline each.
        if tag == "br"
            || (closing && matches!(tag.as_str(), "p" | "div" | "li" | "tr" | "h1" | "h2" | "h3"))
        {
            out.push('\n');
        }
        rest = &rest[start + end + 1..];
    }
    out.push_str(rest);
    let decoded = out
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    // At most one empty line in a row.
    let mut text = String::with_capacity(decoded.len());
    let mut blank = 0;
    for line in decoded.lines().map(str::trim_end) {
        if line.trim().is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        text.push_str(line);
        text.push('\n');
    }
    text.trim().to_owned()
}

/// A time the owner typed: a whole day, or a wall-clock time in the fleet's zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wall {
    Day(NaiveDate),
    At(NaiveDateTime),
}

impl Wall {
    /// `YYYY-MM-DD` for a day, `YYYY-MM-DDTHH:MM` for a time.
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        if s.len() == 10 {
            return NaiveDate::parse_from_str(s, "%Y-%m-%d").ok().map(Wall::Day);
        }
        NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M")
            .or_else(|_| NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S"))
            .ok()
            .map(Wall::At)
    }

    /// Google's start/end object. The other half is set to null, so a patch that turns a timed
    /// event into an all-day one (or back) leaves nothing of the old kind behind. A time is sent
    /// as wall time with the zone named, which is how Google wants a time without an offset.
    pub fn google(self, tz: &str) -> Value {
        match self {
            Wall::Day(d) => {
                json!({"date": d.format("%Y-%m-%d").to_string(), "dateTime": null, "timeZone": null})
            }
            Wall::At(t) => {
                json!({"dateTime": t.format("%Y-%m-%dT%H:%M:00").to_string(), "date": null, "timeZone": tz})
            }
        }
    }
}

/// One page of `events.list`.
pub struct Page {
    pub items: Vec<Value>,
    pub next: Option<String>,
}

/// What a read of events asks for. `updated_min` makes it a read of what changed (deletions
/// included); without it, a read of everything in the window.
pub struct EventQuery {
    pub time_min: DateTime<Utc>,
    pub time_max: DateTime<Utc>,
    pub updated_min: Option<DateTime<Utc>>,
}

/// The calendar API as the owner.
#[derive(Clone)]
pub struct Google {
    http: reqwest::Client,
    base: Url,
    auth: Arc<GoogleAuth>,
}

impl fmt::Debug for Google {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Google")
            .field("base", &self.base.as_str())
            .finish()
    }
}

fn rfc3339(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

impl Google {
    pub fn new(auth: Arc<GoogleAuth>, base: &str) -> anyhow::Result<Self> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let mut url = Url::parse(base)?;
        // A base with a trailing slash would add an empty segment before every path.
        url.path_segments_mut()
            .map_err(|_| anyhow::anyhow!("{base} cannot be a base URL"))?
            .pop_if_empty();
        let base = url;
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()?,
            base,
            auth,
        })
    }

    fn url(&self, path: &[&str], query: &[(&str, String)]) -> Url {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .expect("checked in new")
            .extend(path);
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        url
    }

    /// One call. A 401 drops the access token and tries once more with a fresh one.
    async fn call(
        &self,
        method: Method,
        path: &[&str],
        query: &[(&str, String)],
        body: Option<&Value>,
        if_match: Option<&str>,
    ) -> Result<Value, Failure> {
        for attempt in 0..2 {
            let token = self.auth.access_token().await?;
            let mut req = self
                .http
                .request(method.clone(), self.url(path, query))
                .bearer_auth(token.secret());
            if let Some(b) = body {
                req = req.json(b);
            }
            if let Some(etag) = if_match {
                req = req.header(reqwest::header::IF_MATCH, etag);
            }
            let resp = req
                .send()
                .await
                .map_err(|e| Failure::Transport(e.without_url().to_string()))?;
            let status = resp.status();
            if status == StatusCode::UNAUTHORIZED {
                if attempt == 0 {
                    self.auth.forget().await;
                    continue;
                }
                return Err(Failure::Refused(
                    "Google refused a fresh access token".into(),
                ));
            }
            let bytes = resp
                .bytes()
                .await
                .map_err(|e| Failure::Transport(e.without_url().to_string()))?;
            if status == StatusCode::PRECONDITION_FAILED {
                return Err(Failure::Conflict);
            }
            if status == StatusCode::NOT_FOUND || status == StatusCode::GONE {
                return Err(Failure::Gone);
            }
            if !status.is_success() {
                // `{"error": {"code": 403, "message": "...", "errors": [{"reason": ...}]}}`
                let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                let message = v
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .unwrap_or("no reason given");
                return Err(Failure::Api {
                    status: status.as_u16(),
                    message: clip(message, 300),
                });
            }
            if bytes.is_empty() {
                return Ok(Value::Null);
            }
            return serde_json::from_slice(&bytes)
                .map_err(|e| Failure::Transport(format!("unreadable answer: {e}")));
        }
        Err(Failure::Refused("the access token was refused".into()))
    }

    /// Every calendar on the owner's list.
    pub async fn calendars(&self) -> Result<Vec<CalendarEntry>, Failure> {
        let mut out = Vec::new();
        let mut page: Option<String> = None;
        for _ in 0..20 {
            let mut q = vec![("maxResults", "250".to_owned())];
            if let Some(p) = &page {
                q.push(("pageToken", p.clone()));
            }
            let v = self
                .call(
                    Method::GET,
                    &["users", "me", "calendarList"],
                    &q,
                    None,
                    None,
                )
                .await?;
            out.extend(
                v["items"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|c| c["deleted"].as_bool() != Some(true))
                    .filter_map(CalendarEntry::parse),
            );
            page = v["nextPageToken"].as_str().map(str::to_owned);
            if page.is_none() {
                return Ok(out);
            }
        }
        Ok(out)
    }

    /// The owner's own calendar, whose id is their address: who the credential signs in as.
    pub async fn primary(&self) -> Result<CalendarEntry, Failure> {
        let v = self
            .call(
                Method::GET,
                &["users", "me", "calendarList", "primary"],
                &[],
                None,
                None,
            )
            .await?;
        CalendarEntry::parse(&v).ok_or_else(|| Failure::Transport("no calendar id".into()))
    }

    /// One page of a calendar's events, each occurrence of a recurring one on its own.
    pub async fn events(
        &self,
        calendar: &str,
        q: &EventQuery,
        page_token: Option<&str>,
    ) -> Result<Page, Failure> {
        let mut query = vec![
            ("singleEvents", "true".to_owned()),
            ("maxResults", PAGE_SIZE.to_string()),
            ("timeMin", rfc3339(q.time_min)),
            ("timeMax", rfc3339(q.time_max)),
        ];
        if let Some(u) = q.updated_min {
            // A read of changes lists deletions too, so the copy can drop them.
            query.push(("updatedMin", rfc3339(u)));
            query.push(("showDeleted", "true".to_owned()));
        }
        if let Some(p) = page_token {
            query.push(("pageToken", p.to_owned()));
        }
        // A list that is not there is the calendar's or the read's, never an event's.
        let v = match self
            .call(
                Method::GET,
                &["calendars", calendar, "events"],
                &query,
                None,
                None,
            )
            .await
        {
            Err(Failure::Gone) => {
                return Err(Failure::Api {
                    status: 410,
                    message: "Google cannot list this calendar's events (it is gone, or the last read is too long ago)".into(),
                });
            }
            other => other?,
        };
        Ok(Page {
            items: v["items"].as_array().cloned().unwrap_or_default(),
            next: v["nextPageToken"].as_str().map(str::to_owned),
        })
    }

    pub async fn event(&self, calendar: &str, id: &str) -> Result<Value, Failure> {
        self.call(
            Method::GET,
            &["calendars", calendar, "events", id],
            &[],
            None,
            None,
        )
        .await
    }

    pub async fn insert(
        &self,
        calendar: &str,
        body: &Value,
        notify: Notify,
    ) -> Result<Value, Failure> {
        self.call(
            Method::POST,
            &["calendars", calendar, "events"],
            &[("sendUpdates", notify.param().to_owned())],
            Some(body),
            None,
        )
        .await
    }

    /// Changes the fields `body` names. With `etag`, only if the event is still as the owner saw
    /// it.
    pub async fn patch(
        &self,
        calendar: &str,
        id: &str,
        body: &Value,
        notify: Notify,
        etag: Option<&str>,
    ) -> Result<Value, Failure> {
        self.call(
            Method::PATCH,
            &["calendars", calendar, "events", id],
            &[("sendUpdates", notify.param().to_owned())],
            Some(body),
            etag,
        )
        .await
    }

    pub async fn delete(
        &self,
        calendar: &str,
        id: &str,
        notify: Notify,
        etag: Option<&str>,
    ) -> Result<(), Failure> {
        self.call(
            Method::DELETE,
            &["calendars", calendar, "events", id],
            &[("sendUpdates", notify.param().to_owned())],
            None,
            etag,
        )
        .await
        .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timed_event_with_guests_reads_whole() {
        let v = json!({
            "id": "abc_20261218T090000Z", "status": "confirmed", "etag": "\"3381\"",
            "summary": "  Standup ", "location": "Room 4",
            "description": "Agenda:<br>one &amp; two<br><br><br><a href=\"https://x\">notes</a>",
            "start": {"dateTime": "2026-12-18T11:00:00+02:00", "timeZone": "Europe/Kyiv"},
            "end": {"dateTime": "2026-12-18T11:15:00+02:00"},
            "recurringEventId": "abc",
            "organizer": {"email": "lead@x.io"},
            "attendees": [
                {"email": "me@x.io", "self": true, "responseStatus": "tentative"},
                {"email": "lead@x.io", "displayName": "Lead", "organizer": true, "responseStatus": "accepted"},
                {"displayName": "no email"}
            ],
            "hangoutLink": "https://meet.google.com/abc-defg-hij",
            "htmlLink": "javascript:alert(1)",
            "updated": "2026-12-01T10:00:00.000Z"
        });
        let Some(Listed::Event(e)) = parse(&v) else {
            panic!("an event")
        };
        assert_eq!(e.title, "Standup");
        assert_eq!(
            e.start,
            When::At("2026-12-18T09:00:00Z".parse().unwrap()),
            "kept in UTC"
        );
        assert_eq!(
            e.description.as_deref(),
            Some("Agenda:\none & two\n\nnotes")
        );
        assert!(
            e.description_lossy,
            "its link and line breaks are not Google's own text"
        );
        assert_eq!(e.attendees.len(), 2, "a guest with no address is skipped");
        assert_eq!(e.my_response(), Some("tentative"));
        assert_eq!(e.recurring_event_id.as_deref(), Some("abc"));
        assert_eq!(
            e.meet_link.as_deref(),
            Some("https://meet.google.com/abc-defg-hij")
        );
        assert_eq!(e.html_link, None, "never a javascript: link");
        assert!(!e.organizer_self);
    }

    #[test]
    fn all_day_cancelled_and_broken_items() {
        let day = json!({"id": "d", "summary": "Trip", "start": {"date": "2026-12-24"}, "end": {"date": "2026-12-27"}});
        let Some(Listed::Event(e)) = parse(&day) else {
            panic!("an event")
        };
        assert_eq!(
            (e.start, e.end),
            (
                When::Day(NaiveDate::from_ymd_opt(2026, 12, 24).unwrap()),
                When::Day(NaiveDate::from_ymd_opt(2026, 12, 27).unwrap())
            )
        );
        assert_eq!(
            parse(&json!({"id": "x", "status": "cancelled"})),
            Some(Listed::Cancelled("x".into()))
        );
        assert_eq!(parse(&json!({"id": "y"})), None, "no times");
        // An all-day event with no end, or a timed one: one day long. Plain notes are kept as
        // they are.
        let Some(Listed::Event(e)) = parse(&json!({"id": "z", "description": "just text",
            "start": {"date": "2026-12-24"}, "end": {"dateTime": "2026-12-24T10:00:00Z"}}))
        else {
            panic!("an event")
        };
        assert_eq!(
            e.end,
            When::Day(NaiveDate::from_ymd_opt(2026, 12, 25).unwrap())
        );
        assert!(!e.description_lossy);
        assert_eq!(
            parse(&json!({"start": {"date": "2026-12-24"}})),
            None,
            "no id"
        );
        let video = json!({"id": "v", "start": {"date": "2026-12-24"},
            "conferenceData": {"entryPoints": [{"entryPointType": "phone", "uri": "tel:+1"},
                                                {"entryPointType": "video", "uri": "https://zoom.us/j/1"}]}});
        let Some(Listed::Event(e)) = parse(&video) else {
            panic!("an event")
        };
        assert_eq!(e.meet_link.as_deref(), Some("https://zoom.us/j/1"));
    }

    #[test]
    fn descriptions_become_text() {
        assert_eq!(plain_text("plain\ntext "), "plain\ntext");
        assert_eq!(plain_text("a <b>bold</b> 1 < 2"), "a bold 1 < 2");
        assert_eq!(plain_text("<p>one</p><p>two</p>"), "one\ntwo");
        assert_eq!(plain_text("x &lt;script&gt;"), "x <script>");
    }

    #[test]
    fn wall_times_go_to_google_with_the_zone() {
        assert_eq!(
            Wall::parse("2026-12-18T09:30")
                .unwrap()
                .google("Europe/Kyiv"),
            json!({"dateTime": "2026-12-18T09:30:00", "date": null, "timeZone": "Europe/Kyiv"})
        );
        assert_eq!(
            Wall::parse("2026-12-18").unwrap().google("Europe/Kyiv"),
            json!({"date": "2026-12-18", "dateTime": null, "timeZone": null})
        );
        assert_eq!(Wall::parse("18.12.2026"), None);
        assert_eq!(Wall::parse("2026-02-30"), None);
    }

    #[test]
    fn only_https_links() {
        assert_eq!(
            https_only("https://meet.google.com/x").as_deref(),
            Some("https://meet.google.com/x")
        );
        assert_eq!(https_only("http://x.io"), None);
        assert_eq!(https_only("data:text/html,hi"), None);
    }

    #[test]
    fn calendar_ids_are_path_segments() {
        let auth = Arc::new(GoogleAuth::new(fleet_feeds::GoogleCredentials::new(
            "i", "s", "r",
        )));
        let g = Google::new(auth, "https://example.test/calendar/v3/").unwrap();
        let url = g.url(
            &[
                "calendars",
                "en.uk#holiday@group.v.calendar.google.com",
                "events",
            ],
            &[("timeMin", "2026-01-01T00:00:00Z".into())],
        );
        assert_eq!(
            url.as_str(),
            "https://example.test/calendar/v3/calendars/en.uk%23holiday@group.v.calendar.google.com/events?timeMin=2026-01-01T00%3A00%3A00Z"
        );
        assert!(!format!("{g:?}").contains("token"));
    }
}
