//! What the fleet's short codes stand for, for the web UI's hover cards.
//!
//! The fleet names its things with a letter and a number: F-1064 a task, Q-87 something it asked
//! the owner, W-38 a check an agent set, A-12 an attachment, H-3 a habit, P-5 a retrospective's
//! proposal, T-40 a todo, R-7 a secretary's rule, S-2 a sprint. Agents and the orchestrator write
//! them in their messages, and to the owner each is only a code. `resolve` turns a batch of them
//! into a short card each — what it is, where it stands, the task it belongs to, and where it
//! opens — which the page shows when the owner rests the pointer on one, wherever it is written.
//!
//! Only what the owner's own pages already show is said here, in the same words: an item through
//! `web::item_summary` (secrets redacted, as everywhere it is shown), an answer as the task's
//! history says it. A time goes out as a time, for the page to show in the owner's own. A code
//! that names nothing comes back as nothing, and the page leaves it text.

use std::collections::HashMap;

use anyhow::Result;
use chrono::{DateTime, NaiveDate, Utc};
use serde_json::{Value, json};

use crate::{
    chat::clip,
    core::Orchestrator,
    model::{HabitRow, HumanItemRow, TaskRow, status},
};

type At = DateTime<Utc>;

/// How many codes one request may ask about: a page with more says them in batches.
pub const MAX_CODES: usize = 200;

/// The letters the fleet names things by.
pub const LETTERS: &str = "FQWAHPTRS";

/// The item kinds whose tool call holds its agent until the owner answers (the web UI's
/// `HOLDS_THE_AGENT`): an `ask` blocks nobody, its agent keeps working.
const HOLDS_THE_AGENT: [&str; 3] = ["plan", "question", "permission"];

/// A code read as its letter and number: `Q-87` is `('Q', 87)`. Any case; nothing else around it.
pub fn parse(code: &str) -> Option<(char, i64)> {
    let (letter, n) = code.trim().split_once('-')?;
    let mut chars = letter.chars();
    let c = chars.next()?.to_ascii_uppercase();
    if chars.next().is_some() || !LETTERS.contains(c) {
        return None;
    }
    let n: i64 = n.parse().ok().filter(|n| *n > 0)?;
    Some((c, n))
}

/// A Jira ticket's key as written (`BIOINS-5702`), upper case: a project key (a letter, then one
/// to nine letters or digits), a dash and a number with no leading zero. Not one of the fleet's
/// own codes, whose letter stands alone. Whether it names a ticket is the copy of Jira's to say.
pub fn parse_ticket(code: &str) -> Option<String> {
    let (project, n) = code.trim().split_once('-')?;
    let first = project.chars().next()?;
    let ok = first.is_ascii_alphabetic()
        && (2..=10).contains(&project.len())
        && project.chars().all(|c| c.is_ascii_alphanumeric())
        && !n.is_empty()
        && n.len() <= 10
        && !n.starts_with('0')
        && n.chars().all(|c| c.is_ascii_digit());
    ok.then(|| format!("{}-{n}", project.to_ascii_uppercase()))
}

/// The letters of the fleet's codes that must not leave it: `LETTERS`, and `C`, triage's cards,
/// which the owner meets only in Telegram and so have no hover card.
const OUTBOUND_LETTERS: &str = "FQWAHPTRSC";

/// The hyphens other than `-` that text pasted from a rich editor carries (`Q‑118`, `Q–118`).
/// Not the em dash or the minus sign: "Option A—2 days" and "T−5" are prose, not codes.
const DASHES: [char; 4] = ['\u{2010}', '\u{2011}', '\u{2012}', '\u{2013}'];

/// The most task id readings one check asks the database about. Ordinary text has a handful;
/// only something built to have more reaches this, and what is past it goes unchecked.
const MAX_READINGS: usize = 1000;

/// Whether a character joins the word around it. An underscore does not: Slack and Jira write
/// italics as `_Q-118_`, and that is still the id.
fn is_word(c: char) -> bool {
    c.is_alphanumeric()
}

/// Where a dash and a number that start at byte `from` end, when that is all there is: a number
/// with no leading zero, followed by no word character (`Q-1B` is not a code).
fn number_after(text: &str, from: usize) -> Option<usize> {
    let rest = text.get(from..)?.strip_prefix('-')?;
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 || rest.starts_with('0') {
        return None;
    }
    let end = from + 1 + digits;
    match text[end..].chars().next() {
        Some(c) if is_word(c) => None,
        _ => Some(end),
    }
}

/// How a task id could read when a project slug ends at byte `from`: the slug, a dash, and a run
/// of what task ids are made of (letters, digits, `-` and `_`, see `tasks::slugify_ticket`),
/// cut at each `-` or `_` inside it and at its end. Longest first, so the longest that names a
/// task wins: `fleet-src-13-wt` is the task `fleet-src-13`, unless a task has the whole name.
/// Which of them names a task is the database's to say.
fn task_id_readings(text: &str, at: usize, from: usize) -> Vec<&str> {
    let Some(rest) = text.get(from..).and_then(|r| r.strip_prefix('-')) else {
        return Vec::new();
    };
    let bytes = rest.as_bytes();
    let run = bytes
        .iter()
        .take(64)
        .take_while(|b| b.is_ascii_alphanumeric() || **b == b'-' || **b == b'_')
        .count();
    let whole = !rest[run..].chars().next().is_some_and(is_word);
    let mut out: Vec<&str> = (1..run)
        .filter(|&i| matches!(bytes[i], b'-' | b'_'))
        .map(|i| &text[at..from + 1 + i])
        .collect();
    if whole && run > 0 {
        out.push(&text[at..from + 1 + run]);
    }
    out.reverse();
    out
}

/// What may name one of the fleet's ids, at one place in a text.
enum Mention<'a> {
    /// One of its codes (`Q-118`): certainly an id.
    Code(&'a str),
    /// A project slug and what follows it: a task's id if one of these readings is a task's.
    Task(Vec<&'a str>),
}

/// Every place in `text` that may name one of the fleet's ids, in order.
fn mentions<'a>(text: &'a str, slugs: &[String]) -> Vec<Mention<'a>> {
    let mut out = Vec::new();
    let mut prev: Option<char> = None;
    for (at, c) in text.char_indices() {
        let before = prev;
        prev = Some(c);
        if before.is_some_and(is_word) {
            continue;
        }
        if c.is_ascii_uppercase()
            && OUTBOUND_LETTERS.contains(c)
            && let Some(end) = number_after(text, at + 1)
        {
            out.push(Mention::Code(&text[at..end]));
        }
        for s in slugs.iter().filter(|s| !s.is_empty()) {
            if text[at..].starts_with(s.as_str()) {
                let readings = task_id_readings(text, at, at + s.len());
                if !readings.is_empty() {
                    out.push(Mention::Task(readings));
                }
            }
        }
    }
    out
}

/// `text` with every other kind of dash written as `-`, so `Q–118` reads as `Q-118`.
fn plain_dashes(text: &str) -> String {
    text.replace(DASHES, "-")
}

/// The fleet's own ids written in `text`, each once, in the order they first appear.
///
/// There are two kinds:
/// - its codes (`Q-118`, `F-41`, a triage card's `C-3`). The letter is upper case and stands
///   alone, so a Jira key (`BIOINS-6139`, whose project key has at least two characters),
///   `COVID-19`, `H-1B` and a merge request (`!2925`) are not codes.
/// - its task ids: one of `slugs` (the project slugs, in their own case), a dash and the rest
///   (`bioins-12`, `demo-BS-1`), counted only when `is_task` says a task has that id. Matching on
///   the shape alone would refuse a colleague's branch `feature/bioins-6139-login` or an
///   environment `demo-2`.
pub fn fleet_ids_in(text: &str, slugs: &[String], is_task: impl Fn(&str) -> bool) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for m in mentions(text, slugs) {
        let id = match m {
            Mention::Code(c) => Some(c),
            Mention::Task(readings) => readings.into_iter().find(|r| is_task(r)),
        };
        if let Some(id) = id
            && !found.iter().any(|f| f == id)
        {
            found.push(id.to_owned());
        }
    }
    found
}

/// Refuses text the fleet is about to post outside itself, as the owner (a Jira comment or
/// ticket, a reply in Slack), when it names any of the fleet's own ids.
///
/// The owner's rule: fleet ids never leave the fleet. Colleagues and clients read what is posted,
/// it is cached, and an id nobody outside can open only looks odd. It is refused rather than cut
/// out, because cutting garbles the sentence ("as agreed in Q-118" would say "as agreed in"), and
/// the agent that wrote it gets the refusal back as its tool's error and rewrites it in words.
/// `what` names the text in that error ("the comment").
pub async fn refuse_fleet_ids(o: &Orchestrator, what: &str, text: &str) -> Result<()> {
    let text = plain_dashes(text);
    let slugs: Vec<String> = sqlx::query_scalar("select slug from projects")
        .fetch_all(&o.db)
        .await?;
    let readings: Vec<String> = mentions(&text, &slugs)
        .into_iter()
        .flat_map(|m| match m {
            Mention::Task(r) => r,
            Mention::Code(_) => Vec::new(),
        })
        .collect::<std::collections::BTreeSet<&str>>()
        .into_iter()
        .take(MAX_READINGS)
        .map(str::to_owned)
        .collect();
    let tasks: std::collections::HashSet<String> = if readings.is_empty() {
        Default::default()
    } else {
        sqlx::query_scalar::<_, String>("select id from tasks where id = any($1)")
            .bind(&readings)
            .fetch_all(&o.db)
            .await?
            .into_iter()
            .collect()
    };
    let ids = fleet_ids_in(&text, &slugs, |r| tasks.contains(r));
    anyhow::ensure!(
        ids.is_empty(),
        "{what} names the fleet's own ids ({}). They mean nothing outside the fleet and must \
         never leave it: say what they stand for in words, or leave them out, and send it again.",
        ids.iter().take(10).cloned().collect::<Vec<_>>().join(", ")
    );
    Ok(())
}

/// One card, as the page shows it.
struct Card<'a> {
    code: String,
    kind: &'a str,
    title: String,
    /// Where it stands, in words; `at` is the time those words are about (answered, due, fired).
    state: String,
    at: Option<At>,
    /// What its state means, as a colour: `success`, `warning`, `danger`, `info` or `neutral`.
    tone: &'a str,
    detail: Option<String>,
    task: Option<&'a TaskRow>,
    /// Its own page.
    href: String,
}

impl Card<'_> {
    fn into_entry(self) -> (String, Value) {
        let v = json!({
            "code": self.code,
            "kind": self.kind,
            "title": clip(&self.title, 300),
            "state": self.state,
            "at": self.at,
            "tone": self.tone,
            "detail": self.detail.map(|d| clip(&d, 400)),
            "task": self.task.map(|t| json!({"id": t.id, "key": t.key(), "title": t.title})),
            "href": self.href,
        });
        (self.code, v)
    }
}

/// The cards for these codes, by code (upper case). A code that is not one of the fleet's, or
/// names nothing, is left out.
pub async fn resolve(o: &Orchestrator, codes: &[String]) -> Result<HashMap<String, Value>> {
    let mut wanted: HashMap<char, Vec<i64>> = HashMap::new();
    for (c, n) in codes.iter().take(MAX_CODES).filter_map(|c| parse(c)) {
        let ns = wanted.entry(c).or_default();
        if !ns.contains(&n) {
            ns.push(n);
        }
    }
    let ids = |c: char| wanted.get(&c).cloned().unwrap_or_default();
    let mut out: HashMap<String, Value> = HashMap::new();
    let mut put = |c: Card| {
        let (code, v) = c.into_entry();
        out.insert(code, v);
    };

    // The tasks named, and the tasks the other things belong to, in one read.
    let mut task_ids: Vec<String> = Vec::new();

    let items: Vec<HumanItemRow> = if wanted.contains_key(&'Q') {
        sqlx::query_as("select * from human_items where id = any($1)")
            .bind(ids('Q'))
            .fetch_all(&o.db)
            .await?
    } else {
        Vec::new()
    };
    let item_answered: Vec<(i64, Option<At>)> = if items.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as("select id, answered_at from human_items where id = any($1)")
            .bind(ids('Q'))
            .fetch_all(&o.db)
            .await?
    };
    // A proposal of no task (a Slack reply) names the task it is for in its payload.
    let item_task = |i: &HumanItemRow| {
        i.task_id
            .clone()
            .or_else(|| i.payload.0["task_id"].as_str().map(str::to_owned))
    };
    task_ids.extend(items.iter().filter_map(item_task));

    #[allow(clippy::type_complexity)]
    let wakeups: Vec<(
        i64,
        String,
        String,
        String,
        Option<At>,
        Option<String>,
        String,
        i32,
        String,
    )> = if wanted.contains_key(&'W') {
        sqlx::query_as(
            "select id, task_id, kind, note, fires_at, wish, state, fires, created_by
                   from wakeups where id = any($1)",
        )
        .bind(ids('W'))
        .fetch_all(&o.db)
        .await?
    } else {
        Vec::new()
    };
    task_ids.extend(wakeups.iter().map(|w| w.1.clone()));

    let attachments: Vec<(
        i64,
        String,
        String,
        String,
        Option<String>,
        Option<i64>,
        String,
    )> = if wanted.contains_key(&'A') {
        sqlx::query_as(
            "select id, task_id, kind, title, file_name, size, added_by
                   from task_attachments where id = any($1) and complete",
        )
        .bind(ids('A'))
        .fetch_all(&o.db)
        .await?
    } else {
        Vec::new()
    };
    task_ids.extend(attachments.iter().map(|a| a.1.clone()));

    let proposals: Vec<(i64, String, String, String, Option<String>)> = if wanted.contains_key(&'P')
    {
        sqlx::query_as(
            "select id, area, title, state, task_id from retro_proposals where id = any($1)",
        )
        .bind(ids('P'))
        .fetch_all(&o.db)
        .await?
    } else {
        Vec::new()
    };
    task_ids.extend(proposals.iter().filter_map(|p| p.4.clone()));

    // Jira tickets, from the fleet's copy of every connected Jira (`jira_sync`), with the task
    // working each: the one named after it, else one the owner or the orchestrator linked it to.
    let mut ticket_keys: Vec<String> = codes
        .iter()
        .take(MAX_CODES)
        .filter(|c| parse(c).is_none())
        .filter_map(|c| parse_ticket(c))
        .collect();
    ticket_keys.sort();
    ticket_keys.dedup();
    #[allow(clippy::type_complexity)]
    let tickets: Vec<(
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    )> = if ticket_keys.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as(
            "select distinct on (i.jira_key) i.jira_key, i.site, i.summary, i.status,
                    i.status_category, i.issue_type, i.assignee_name,
                    coalesce(
                        (select t.id from tasks t where t.id = i.project || '-' || i.jira_key),
                        (select l.task_id from task_links l join tasks t on t.id = l.task_id
                          where l.kind = 'jira' and l.ref = i.jira_key and t.project = i.project
                            and l.added_by in ('orchestrator', 'owner')
                            and t.kind is distinct from 'estimate'
                          order by l.task_id desc limit 1))
               from jira_issues i
              where i.jira_key = any($1) and i.gone_at is null
              order by i.jira_key, i.last_seen desc",
        )
        .bind(&ticket_keys)
        .fetch_all(&o.db)
        .await?
    };
    task_ids.extend(tickets.iter().filter_map(|t| t.7.clone()));

    // The tasks: by F-key, and by id for everything else's.
    let tasks: Vec<TaskRow> =
        sqlx::query_as("select * from tasks where key_no = any($1) or id = any($2)")
            .bind(ids('F'))
            .bind(&task_ids)
            .fetch_all(&o.db)
            .await?;
    let task_by_id = |id: &str| tasks.iter().find(|t| t.id == id);

    // F: a task, and whether its agent is at work this moment (see `stuck::doing`).
    let named: Vec<&TaskRow> = tasks
        .iter()
        .filter(|t| t.key_no.is_some_and(|n| ids('F').contains(&n)))
        .collect();
    let live: Vec<String> = named
        .iter()
        .filter(|t| t.running)
        .map(|t| t.id.clone())
        .collect();
    // Only colour, not worth failing every code of the page over.
    let turns = crate::stuck::turns(o, &live).await.unwrap_or_else(|e| {
        tracing::warn!("reading turns for codes failed: {e:#}");
        HashMap::new()
    });
    for t in named {
        let working = matches!(
            crate::stuck::doing(t.running, t.dispatched_at, turns.get(&t.id)),
            crate::stuck::Doing::Working(_)
        );
        let (state, tone) = match t.status.as_str() {
            status::RUNNING | status::PLANNING if working => ("Its agent is working on it", "info"),
            status::RUNNING | status::PLANNING => ("In progress, its agent idle", "neutral"),
            status::QUEUED => ("Waiting for an agent", "neutral"),
            status::WAITING => ("Waiting", "neutral"),
            status::DONE => ("Done", "success"),
            status::FAILED => ("Failed", "danger"),
            status::STOPPED => ("Stopped", "neutral"),
            other => (other, "neutral"),
        };
        put(Card {
            code: t.key(),
            kind: "task",
            title: t.title.clone(),
            state: state.into(),
            at: None,
            tone,
            detail: Some(format!(
                "{} · {}",
                t.project,
                t.agent_id.as_deref().unwrap_or("no agent yet")
            )),
            task: None,
            href: format!("/tasks/{}", t.id),
        });
    }

    // Q: what the fleet asked the owner, and the answer (a question's as the audit has it, in
    // the words the owner saw).
    let audited =
        crate::history::answer_lines(o, &items.iter().map(|i| i.id).collect::<Vec<_>>()).await?;
    for i in &items {
        let done = item_answered.iter().find(|a| a.0 == i.id).and_then(|a| a.1);
        let kind = match i.kind.as_str() {
            "plan" => "Plan",
            "permission" => "Permission",
            "ask" | "question" => "Question",
            "slack_reply" => "Reply to send",
            crate::deliverables::DELIVERABLE => "Result for you",
            "admin_change" => "Change to approve",
            "sprint_plan" => "Sprint plan",
            _ => "Waiting on you",
        };
        let (state, at, tone, detail) = match i.state.as_str() {
            "open" if HOLDS_THE_AGENT.contains(&i.kind.as_str()) => (
                "Waiting for your answer; its agent is held".to_owned(),
                None,
                "warning",
                None,
            ),
            "open" => ("Waiting for your answer".to_owned(), None, "warning", None),
            "answered" => {
                let (_, said, text) =
                    crate::history::answer_line(i, audited.get(&i.id).map(String::as_str));
                (said, done, "success", text)
            }
            other => (format!("Closed ({other})"), done, "neutral", None),
        };
        // `item_summary` names a plan as one already.
        let summary = crate::web::item_summary(i);
        let title = if summary.starts_with(&format!("{kind}:")) {
            summary
        } else {
            format!("{kind}: {summary}")
        };
        let task = item_task(i).and_then(|id| task_by_id(&id));
        put(Card {
            code: format!("Q-{}", i.id),
            kind: "item",
            title,
            state,
            at,
            tone,
            detail,
            task,
            href: format!("/items/{}", i.id),
        });
    }

    // W: a check an agent set itself, in its own words; or the orchestrator's own, to pick a turn
    // the usage limit cut off back up.
    for (id, task_id, kind, note, fires_at, wish, state, fires, by) in &wakeups {
        let usage = by == "orchestrator:usage";
        let (said, at, tone) = match (state.as_str(), kind.as_str()) {
            ("armed", "timer") => ("Due".to_owned(), *fires_at, "info"),
            ("armed" | "drafting", _) => (
                format!(
                    "Waiting for: {}",
                    wish.as_deref().unwrap_or("its condition")
                ),
                None,
                "info",
            ),
            ("fired", _) => (
                if *fires > 1 {
                    format!("Fired {fires} times")
                } else {
                    "Fired".to_owned()
                },
                None,
                "success",
            ),
            ("cancelled", _) => ("Cancelled before it was due".to_owned(), None, "neutral"),
            (other, _) => (other.to_owned(), None, "neutral"),
        };
        put(Card {
            code: format!("W-{id}"),
            kind: if usage { "usage" } else { "wakeup" },
            title: if usage {
                "Cut off by the Claude usage limit; picked up again when it resets".to_owned()
            } else {
                note.clone()
            },
            state: said,
            at,
            tone,
            detail: None,
            task: task_by_id(task_id),
            href: format!("/tasks/{task_id}"),
        });
    }

    // A: what a task produced.
    for (id, task_id, kind, title, file, size, by) in &attachments {
        let what = match (kind.as_str(), file, size) {
            ("file", Some(f), Some(s)) => format!("File {f}, {} KB", (s + 1023) / 1024),
            ("file", _, _) => "File".to_owned(),
            _ => "Link".to_owned(),
        };
        put(Card {
            code: format!("A-{id}"),
            kind: "attachment",
            title: title.clone(),
            state: format!("{what}, attached by {by}"),
            at: None,
            tone: "neutral",
            detail: None,
            task: task_by_id(task_id),
            // A file opens in the viewer over its task's page; a link's task page lists it.
            href: if kind == "file" {
                format!("/tasks/{task_id}?attachment=A-{id}")
            } else {
                format!("/tasks/{task_id}")
            },
        });
    }

    // H: a habit (`describe` says why a paused one is paused).
    if wanted.contains_key(&'H') {
        let habits: Vec<HabitRow> = sqlx::query_as("select * from habits where id = any($1)")
            .bind(ids('H'))
            .fetch_all(&o.db)
            .await?;
        for h in &habits {
            put(Card {
                code: format!("H-{}", h.id),
                kind: "habit",
                title: crate::habits::describe(h),
                state: if h.active { "Active" } else { "Paused" }.into(),
                at: None,
                tone: if h.active { "success" } else { "neutral" },
                detail: (!h.why.trim().is_empty()).then(|| h.why.clone()),
                task: None,
                href: "/habits".to_owned(),
            });
        }
    }

    // P: a retrospective's proposal.
    for (id, area, title, state, task_id) in &proposals {
        let (said, tone) = match state.as_str() {
            "open" => ("Waiting for your decision", "warning"),
            "tasked" => ("Made into a task", "success"),
            "dismissed" => ("Dismissed", "neutral"),
            other => (other, "neutral"),
        };
        put(Card {
            code: format!("P-{id}"),
            kind: "proposal",
            title: title.clone(),
            state: format!("{said} ({area})"),
            at: None,
            tone,
            detail: None,
            task: task_id.as_deref().and_then(task_by_id),
            href: "/retro".to_owned(),
        });
    }

    // T: a todo the secretary keeps for the owner.
    if wanted.contains_key(&'T') {
        let todos: Vec<(i64, String, String, String, Option<At>)> =
            sqlx::query_as("select id, title, detail, status, due from todos where id = any($1)")
                .bind(ids('T'))
                .fetch_all(&o.db)
                .await?;
        for (id, title, detail, state, due) in todos {
            let open = state == "open";
            put(Card {
                code: format!("T-{id}"),
                kind: "todo",
                title,
                state: match (open, due) {
                    (true, Some(_)) => "Open, due".to_owned(),
                    (true, None) => "Open".to_owned(),
                    _ => state.replace('_', " "),
                },
                at: due.filter(|_| open),
                tone: if open { "warning" } else { "neutral" },
                detail: (!detail.trim().is_empty()).then_some(detail),
                task: None,
                href: "/inbox".to_owned(),
            });
        }
    }

    // R: a rule the secretary keeps.
    if wanted.contains_key(&'R') {
        let rules: Vec<(i64, String, String, bool)> = sqlx::query_as(
            "select id, text, source, active from secretary_rules where id = any($1)",
        )
        .bind(ids('R'))
        .fetch_all(&o.db)
        .await?;
        for (id, text, source, active) in rules {
            put(Card {
                code: format!("R-{id}"),
                kind: "rule",
                title: text,
                state: format!(
                    "{}, from the {source}",
                    if active {
                        "In force"
                    } else {
                        "No longer in force"
                    }
                ),
                at: None,
                tone: if active { "success" } else { "neutral" },
                detail: None,
                task: None,
                href: "/inbox?tab=rules".to_owned(),
            });
        }
    }

    // S: one of the fleet's own two-week sprints, as the roadmap reads them: `ends_on` is the
    // day after its last, and today is the fleet's day, not UTC's.
    let sprint_ids: Vec<i32> = ids('S')
        .into_iter()
        .filter_map(|n| i32::try_from(n).ok())
        .collect();
    if !sprint_ids.is_empty() {
        let sprints: Vec<crate::roadmap::SprintRow> =
            sqlx::query_as("select id, starts_on, ends_on from sprints where id = any($1)")
                .bind(&sprint_ids)
                .fetch_all(&o.db)
                .await?;
        let today: NaiveDate = crate::roadmap::local_today(o).await?;
        for s in sprints {
            let (state, tone) = if today < s.starts_on {
                ("Next", "neutral")
            } else if today >= s.ends_on {
                ("Over", "neutral")
            } else {
                ("Current", "info")
            };
            put(Card {
                code: s.name(),
                kind: "sprint",
                title: format!("The fleet's sprint, {}", s.span()),
                state: state.into(),
                at: None,
                tone,
                detail: None,
                task: None,
                href: format!("/roadmap?sprint={}", s.id),
            });
        }
    }
    for (key, site, summary, status, category, kind, assignee, task) in &tickets {
        let tone = match category.as_deref() {
            Some("done") => "success",
            Some("indeterminate") => "info",
            _ => "neutral",
        };
        let detail = [
            kind.clone(),
            Some(assignee.clone().unwrap_or_else(|| "Unassigned".into())),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
        put(Card {
            code: key.clone(),
            kind: "ticket",
            title: summary.clone().unwrap_or_else(|| key.clone()),
            state: status.clone().unwrap_or_else(|| "Unknown".into()),
            at: None,
            tone,
            detail: Some(detail),
            task: task.as_deref().and_then(task_by_id),
            // Its page is Jira's: the web UI opens it in a tab of its own.
            href: format!("https://{site}/browse/{key}"),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_is_one_of_the_fleets_letters_and_a_number() {
        assert_eq!(parse("Q-87"), Some(('Q', 87)));
        assert_eq!(parse(" f-1064 "), Some(('F', 1064)));
        assert_eq!(parse("S-2"), Some(('S', 2)));
        // A ticket is not one of ours, nor is anything else shaped like a code.
        for not in [
            "BIOINS-5702",
            "X-1",
            "Q-",
            "Q-0",
            "Q--1",
            "Q-1a",
            "QQ-1",
            "-1",
            "",
        ] {
            assert_eq!(parse(not), None, "{not}");
        }
    }

    #[test]
    fn a_ticket_key_is_a_project_key_and_a_number() {
        assert_eq!(parse_ticket("BIOINS-5702").as_deref(), Some("BIOINS-5702"));
        assert_eq!(parse_ticket(" dap-12 ").as_deref(), Some("DAP-12"));
        assert_eq!(parse_ticket("A1B-3").as_deref(), Some("A1B-3"));
        for not in [
            "Q-87",
            "1AB-2",
            "AB-0",
            "AB-012",
            "AB-1a",
            "AB-",
            "-1",
            "ABCDEFGHIJK-1",
            "A_B-1",
            "",
        ] {
            assert_eq!(parse_ticket(not), None, "{not}");
        }
    }

    /// What `refuse_fleet_ids` would refuse, with these tasks in the database.
    fn ids(text: &str) -> Vec<String> {
        let tasks = [
            "bioins-12",
            "bioins-BIOINS-6139",
            "fleet-src-3",
            "fleet-src-13",
            "fleet-src-BS-1",
            "demo-TAL",
            "demo-fix_login",
        ];
        let slugs = ["bioins", "fleet-src", "demo"].map(str::to_owned);
        fleet_ids_in(&plain_dashes(text), &slugs, |r| tasks.contains(&r))
    }

    #[test]
    fn only_the_fleets_own_ids_are_caught_in_outbound_text() {
        // The comment that went out on BIOINS-6139: the ticket and the merge request pass.
        assert_eq!(
            ids("Fixed in !2925 for BIOINS-6139, as agreed in Q-118."),
            ["Q-118"]
        );
        for letter in OUTBOUND_LETTERS.chars() {
            assert_eq!(ids(&format!("see {letter}-7.")), [format!("{letter}-7")]);
        }
        assert_eq!(
            ids("(F-41) T-113, T-114 and T-116; Q-118 again: Q-118"),
            ["F-41", "T-113", "T-114", "T-116", "Q-118"]
        );
        // However they are set or pasted: italics, code, other dashes.
        assert_eq!(
            ids("_Q-118_, `W-3`, *F-2*, Q\u{2011}9, Q\u{2013}10, x_Q-1"),
            ["Q-118", "W-3", "F-2", "Q-9", "Q-10", "Q-1"]
        );
        // Task ids, by their project's slug as written: the longest reading that is a task's.
        assert_eq!(
            ids("bioins-12 and fleet-src-3, on fleet/fleet-src-13-wt"),
            ["bioins-12", "fleet-src-3", "fleet-src-13"]
        );
        assert_eq!(
            ids("on bioins-BIOINS-6139, fleet-src-BS-1, demo-TAL and _demo-fix_login_."),
            [
                "bioins-BIOINS-6139",
                "fleet-src-BS-1",
                "demo-TAL",
                "demo-fix_login"
            ]
        );
        assert_eq!(ids("Q-1"), ["Q-1"]);
        for clean in [
            "BIOINS-6139",
            "BIOINS-12",
            "DAP-356",
            "!2925",
            "COVID-19",
            "H-1B",
            "p-14 and q-118",
            "AQ-1",
            "Q-0",
            "Q-",
            "Q-12abc",
            "X-1",
            // Shaped like a task id, but no task has it: a colleague's branch, an environment.
            "feature/bioins-6139-login",
            "demo-2",
            "bioins-13",
            "mybioins-12",
            "bioins-12x",
            "bioins-",
            "src-3",
            "",
        ] {
            assert!(ids(clean).is_empty(), "{clean}: {:?}", ids(clean));
        }
        // Not tripped up by text that is not ASCII.
        assert_eq!(ids("Готово — Q-5, ✓"), ["Q-5"]);
        // An em dash or a minus sign is prose, not a code's dash.
        assert!(ids("Option A\u{2014}2 days, T\u{2212}5 minutes").is_empty());
        assert_eq!(ids("ÄQ-5"), Vec::<String>::new());
        assert_eq!(ids("bioins-12é"), Vec::<String>::new());
    }
}
