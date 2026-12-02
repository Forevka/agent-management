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
//! history says it. A code that names nothing comes back as nothing, and the page leaves it text.

use std::collections::HashMap;

use anyhow::Result;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use crate::{
    chat::clip,
    core::Orchestrator,
    model::{HabitRow, HumanItemRow, TaskRow, status},
};

/// How many codes one request may ask about: a page with more says them in batches.
pub const MAX_CODES: usize = 200;

/// The letters the fleet names things by.
pub const LETTERS: &str = "FQWAHPTRS";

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

/// A task as a card names it: its id (to open it), its F-key and title.
fn task_ref(t: &TaskRow) -> Value {
    json!({"id": t.id, "key": t.key(), "title": t.title})
}

/// One card. `tone` is what its state means (the page colours it): `success`, `warning`,
/// `danger`, `info` or `neutral`.
#[allow(clippy::too_many_arguments)]
fn card(
    code: String,
    kind: &str,
    title: impl Into<String>,
    state: impl Into<String>,
    tone: &str,
    detail: Option<String>,
    task: Option<&TaskRow>,
    href: String,
) -> (String, Value) {
    let v = json!({
        "code": code,
        "kind": kind,
        "title": clip(&title.into(), 300),
        "state": state.into(),
        "tone": tone,
        "detail": detail.map(|d| clip(&d, 400)),
        "task": task.map(task_ref),
        "href": href,
    });
    (code, v)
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

    // The tasks named, and the tasks the other things belong to, in one read at the end.
    let mut task_ids: Vec<String> = Vec::new();

    let items: Vec<HumanItemRow> = if wanted.contains_key(&'Q') {
        sqlx::query_as("select * from human_items where id = any($1)")
            .bind(ids('Q'))
            .fetch_all(&o.db)
            .await?
    } else {
        Vec::new()
    };
    let item_answered: Vec<(i64, Option<DateTime<Utc>>)> = if items.is_empty() {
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
        Option<DateTime<Utc>>,
        Option<String>,
        String,
        i32,
    )> = if wanted.contains_key(&'W') {
        sqlx::query_as(
            "select id, task_id, kind, note, fires_at, wish, state, fires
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
    let turns = crate::stuck::turns(o, &live).await?;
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
        out.extend([card(
            t.key(),
            "task",
            &t.title,
            state,
            tone,
            Some(format!(
                "{} · {}",
                t.project,
                t.agent_id.as_deref().unwrap_or("no agent yet")
            )),
            None,
            format!("/tasks/{}", t.id),
        )]);
    }

    // Q: what the fleet asked the owner, and the answer.
    for i in &items {
        let done = item_answered.iter().find(|a| a.0 == i.id).and_then(|a| a.1);
        let kind = match i.kind.as_str() {
            "plan" => "Plan",
            "permission" => "Permission",
            "ask" | "question" => "Question",
            "slack_reply" => "Reply to send",
            "admin_change" => "Change to approve",
            "sprint_plan" => "Sprint plan",
            _ => "Waiting on you",
        };
        let (state, tone, detail) = match i.state.as_str() {
            "open" if i.blocking => (
                "Waiting for your answer; its agent is held".to_owned(),
                "warning",
                None,
            ),
            "open" => ("Waiting for your answer".to_owned(), "warning", None),
            "answered" => {
                let (_, said, text) = crate::history::answer_line(i);
                (
                    match done {
                        Some(at) => format!("{said}, {}", at.format("%Y-%m-%d %H:%M UTC")),
                        None => said,
                    },
                    "success",
                    text,
                )
            }
            other => (format!("Closed ({other})"), "neutral", None),
        };
        let task = item_task(i).and_then(|id| task_by_id(&id).cloned());
        out.extend([card(
            format!("Q-{}", i.id),
            "item",
            format!("{kind}: {}", crate::web::item_summary(i)),
            state,
            tone,
            detail,
            task.as_ref(),
            format!("/items/{}", i.id),
        )]);
    }

    // W: a check an agent set itself, in its own words.
    for (id, task_id, kind, note, fires_at, wish, state, fires) in &wakeups {
        let (said, tone) = match (state.as_str(), kind.as_str()) {
            ("armed", "timer") => (
                match fires_at {
                    Some(f) => format!("Due {}", f.format("%Y-%m-%d %H:%M UTC")),
                    None => "Due".to_owned(),
                },
                "info",
            ),
            ("armed" | "drafting", _) => (
                format!(
                    "Waiting for: {}",
                    wish.as_deref().unwrap_or("its condition")
                ),
                "info",
            ),
            ("fired", _) => (
                format!(
                    "Fired{}",
                    if *fires > 1 {
                        format!(" {fires} times")
                    } else {
                        String::new()
                    }
                ),
                "success",
            ),
            ("cancelled", _) => (
                "Replaced or cancelled before it was due".to_owned(),
                "neutral",
            ),
            (other, _) => (other.to_owned(), "neutral"),
        };
        let task = task_by_id(task_id);
        out.extend([card(
            format!("W-{id}"),
            "wakeup",
            note.clone(),
            said,
            tone,
            None,
            task,
            format!("/tasks/{task_id}"),
        )]);
    }

    // A: what a task produced.
    for (id, task_id, kind, title, file, size, by) in &attachments {
        let what = match (kind.as_str(), file, size) {
            ("file", Some(f), Some(s)) => format!("File {f}, {} KB", (s + 1023) / 1024),
            ("file", _, _) => "File".to_owned(),
            _ => "Link".to_owned(),
        };
        out.extend([card(
            format!("A-{id}"),
            "attachment",
            title.clone(),
            format!("{what}, attached by {by}"),
            "neutral",
            None,
            task_by_id(task_id),
            format!("/tasks/{task_id}"),
        )]);
    }

    // H: a habit.
    if wanted.contains_key(&'H') {
        let habits: Vec<HabitRow> = sqlx::query_as("select * from habits where id = any($1)")
            .bind(ids('H'))
            .fetch_all(&o.db)
            .await?;
        for h in &habits {
            let (state, tone) = if h.active {
                ("Active".to_owned(), "success")
            } else {
                (
                    match &h.paused_why {
                        Some(why) => format!("Paused: {why}"),
                        None => "Paused".to_owned(),
                    },
                    "neutral",
                )
            };
            out.extend([card(
                format!("H-{}", h.id),
                "habit",
                crate::habits::describe(h),
                state,
                tone,
                (!h.why.trim().is_empty()).then(|| h.why.clone()),
                None,
                "/habits".to_owned(),
            )]);
        }
    }

    // P: a retrospective's proposal.
    for (id, area, title, state, task_id) in &proposals {
        let tone = match state.as_str() {
            "open" => "warning",
            "accepted" | "done" => "success",
            _ => "neutral",
        };
        out.extend([card(
            format!("P-{id}"),
            "proposal",
            title.clone(),
            format!("{} ({area})", state.replace('_', " ")),
            tone,
            None,
            task_id.as_deref().and_then(task_by_id),
            "/retro".to_owned(),
        )]);
    }

    // T: a todo the secretary keeps for the owner.
    if wanted.contains_key(&'T') {
        let todos: Vec<(i64, String, String, String, Option<DateTime<Utc>>)> =
            sqlx::query_as("select id, title, detail, status, due from todos where id = any($1)")
                .bind(ids('T'))
                .fetch_all(&o.db)
                .await?;
        for (id, title, detail, state, due) in todos {
            let tone = if state == "open" {
                "warning"
            } else {
                "neutral"
            };
            let said = match due {
                Some(d) if state == "open" => format!("Open, due {}", d.format("%Y-%m-%d")),
                _ => state.replace('_', " "),
            };
            out.extend([card(
                format!("T-{id}"),
                "todo",
                title,
                said,
                tone,
                (!detail.trim().is_empty()).then_some(detail),
                None,
                "/inbox".to_owned(),
            )]);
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
            out.extend([card(
                format!("R-{id}"),
                "rule",
                text,
                format!(
                    "{}, from the {source}",
                    if active {
                        "In force"
                    } else {
                        "No longer in force"
                    }
                ),
                if active { "success" } else { "neutral" },
                None,
                None,
                "/inbox".to_owned(),
            )]);
        }
    }

    // S: one of the fleet's own two-week sprints.
    if wanted.contains_key(&'S') {
        let sprints: Vec<(i32, chrono::NaiveDate, chrono::NaiveDate)> =
            sqlx::query_as("select id, starts_on, ends_on from sprints where id = any($1)")
                .bind(ids('S').iter().map(|n| *n as i32).collect::<Vec<_>>())
                .fetch_all(&o.db)
                .await?;
        let today = Utc::now().date_naive();
        for (id, from, to) in sprints {
            let (state, tone) = if today < from {
                ("Next", "neutral")
            } else if today > to {
                ("Over", "neutral")
            } else {
                ("Current", "info")
            };
            out.extend([card(
                format!("S-{id}"),
                "sprint",
                format!("The fleet's sprint from {from} to {to}"),
                state,
                tone,
                None,
                None,
                format!("/roadmap?sprint={id}"),
            )]);
        }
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
}
