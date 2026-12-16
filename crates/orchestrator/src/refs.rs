//! What the fleet's short codes stand for, for the web UI's hover cards.
//!
//! The fleet names its things with a letter and a number: F-1064 a task, Q-87 something it asked
//! the owner, W-38 a check an agent set, A-12 an attachment, H-3 a habit, P-5 a retrospective's
//! proposal, T-40 a todo, R-7 a secretary's rule, S-2 one of the fleet's old sprints, D-9 a decision
//! the owner made by answering a questionnaire. Agents and the orchestrator write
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
use chrono::{DateTime, Utc};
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
pub const LETTERS: &str = "FQWAHPTRSD";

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

    // D: what the owner decided, answering a questionnaire (or changing an answer).
    #[allow(clippy::type_complexity)]
    let decisions: Vec<(i64, String, String, String, Option<i64>, At)> =
        if wanted.contains_key(&'D') {
            sqlx::query_as(
                "select id, task_id, question, answer, superseded_by, created_at
                   from decisions where id = any($1)",
            )
            .bind(ids('D'))
            .fetch_all(&o.db)
            .await?
        } else {
            Vec::new()
        };
    task_ids.extend(decisions.iter().map(|d| d.1.clone()));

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
            "sprint_plan" => "Old sprint plan",
            crate::questionnaire::KIND => "Questions",
            crate::refine::PROPOSAL => "Refinement to open",
            crate::features::FEATURE_REPLAN => "Revised plan",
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

    for (id, task_id, question, answer, superseded, at) in &decisions {
        put(Card {
            code: format!("D-{id}"),
            kind: "decision",
            title: question.clone(),
            state: match superseded {
                Some(n) => format!("Changed: see D-{n}"),
                None => "Decided".to_owned(),
            },
            at: Some(*at),
            tone: if superseded.is_some() {
                "neutral"
            } else {
                "success"
            },
            detail: Some(answer.clone()),
            task: task_by_id(task_id),
            href: format!("/tasks/{task_id}/refine"),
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

    // S: one of the fleet's old two-week sprints, from before the roadmap planned by days: no new
    // ones are made, and an old code in an old text still reads, as over.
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
        for s in sprints {
            put(Card {
                code: s.name(),
                kind: "sprint",
                title: format!("The fleet's old sprint, {}", s.span()),
                state: "Over".into(),
                at: None,
                tone: "neutral",
                detail: Some("The roadmap plans by days now".into()),
                task: None,
                href: "/roadmap".into(),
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
}
