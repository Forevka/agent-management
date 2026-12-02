//! A task's history: what happened to it, in order, from the moment it was made to the moment it
//! finished, whichever agents and sessions it went through. It is the task's story, not an
//! agent's: an agent can have many tasks, and a task can outlive its first agent's sessions.
//!
//! It is read, never written: everything in it is already recorded where the fleet keeps it —
//! the messages into the task's sessions and each turn's answer (`task_events`), its sessions
//! (`runs`), what it asked the owner (`human_items`), its checklist (`milestones`), its links and
//! attachments, the checks its agent set itself (`wakeups`), and the audit (the task's creation,
//! whom it waited on, stops). What the fleet does not keep, the ticket's own status changes and
//! who made them, is read from Jira as the page asks for it (`Jira::status_history`), so the time
//! a merge request waited on a teammate shows beside the agent's checks.
//!
//! The owner reads it on the task's page. Everything in it that someone other than the owner
//! wrote (an agent's words, a ticket's statuses and names) is text, and the page shows it as text.

use std::collections::HashSet;

use anyhow::Result;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use crate::{
    chat::clip,
    core::Orchestrator,
    model::{HumanItemRow, status},
    stuck::{MAY_BE_RESULT, ends_turn},
};

type At = DateTime<Utc>;

/// How much of a message or an answer an entry carries; the transcript has the rest.
const TEXT: usize = 600;

/// How many entries a history holds at most, the newest kept: a workflow that runs for months
/// has thousands of turns, and a page of them helps nobody.
const MAX_ENTRIES: usize = 1500;

/// One thing that happened to a task.
#[derive(Debug, Clone)]
struct Entry {
    at: At,
    /// What kind of thing, which the page draws: `created`, `start`, `wake`, `owner`,
    /// `orchestrator`, `agent`, `message`, `plan`, `approved`, `changes`, `question`, `answer`,
    /// `permission`, `closed`, `milestone`, `link`, `attachment`, `wait`, `unwait`, `check`,
    /// `usage`, `failed`, `silent`, `stopped`, `jira`, `done`.
    kind: &'static str,
    title: String,
    text: Option<String>,
    by: Option<String>,
    /// For a message into a session: what the agent answered at the end of that turn.
    outcome: Option<String>,
    /// When something it set up is due (a check's time, the end of a usage cut-off), for the page
    /// to show in the owner's own time.
    due: Option<At>,
    /// Something that no longer applies: a check replaced before it was due.
    faded: bool,
}

impl Entry {
    fn new(at: At, kind: &'static str, title: impl Into<String>) -> Self {
        Self {
            at,
            kind,
            title: title.into(),
            text: None,
            by: None,
            outcome: None,
            due: None,
            faded: false,
        }
    }
    fn text(mut self, text: impl AsRef<str>) -> Self {
        let t = text.as_ref().trim();
        if !t.is_empty() {
            self.text = Some(clip(t, TEXT));
        }
        self
    }
    fn by(mut self, by: Option<impl Into<String>>) -> Self {
        self.by = by.map(Into::into);
        self
    }
    fn json(&self) -> Value {
        json!({
            "at": self.at, "kind": self.kind, "title": self.title, "text": self.text,
            "by": self.by, "outcome": self.outcome, "due": self.due, "faded": self.faded,
        })
    }
}

/// What a message into a session was, from the words the fleet puts before it: who sent it and
/// why, and the message itself.
fn message(data: &str) -> (&'static str, String, String) {
    let data = data.trim();
    // The brief, which opens a fresh session (the task's title is on its first entry).
    if data.starts_with("# Task") {
        return ("start", "Taken into work".into(), String::new());
    }
    // `[What] the message`: the fleet's own frame, then the words.
    let Some((label, rest)) = data
        .strip_prefix('[')
        .and_then(|d| d.split_once(']'))
        .map(|(l, r)| (l.trim(), r.trim()))
    else {
        return ("message", "Message".into(), data.to_owned());
    };
    if let Some(w) = label.strip_prefix("Wakeup ") {
        let id = w.split([';', ' ']).next().unwrap_or("").to_owned();
        if w.contains("from the orchestrator") {
            return (
                "wake",
                format!("Woken by the orchestrator ({id})"),
                rest.to_owned(),
            );
        }
        // The agent's own words are on the check it set; the wakeup repeats them.
        return ("wake", format!("Woke up to check ({id})"), String::new());
    }
    if label.starts_with("Message from the human") || label.starts_with("Message from the owner") {
        return ("owner", "You wrote".into(), rest.to_owned());
    }
    if label.starts_with("Answer to Q-") || label.starts_with("Late answer to Q-") {
        // The question's own entry says what was asked and answered.
        return ("answer", String::new(), String::new());
    }
    if label.starts_with("Follow-up from the orchestrator") {
        return (
            "orchestrator",
            "The orchestrator followed up".into(),
            rest.to_owned(),
        );
    }
    if label.starts_with("Message from the orchestrator")
        || label.starts_with("Message from Orchestrator")
    {
        return (
            "orchestrator",
            "The orchestrator wrote".into(),
            rest.to_owned(),
        );
    }
    if let Some(from) = label.strip_prefix("Message from ") {
        let name = from.split(" (").next().unwrap_or(from).trim();
        return ("agent", format!("{name} wrote"), rest.to_owned());
    }
    ("message", label.to_owned(), rest.to_owned())
}

/// What a turn's `result` says: the agent's last words, or that the turn failed.
fn outcome(data: &str) -> Option<String> {
    let v: Value = serde_json::from_str(data).ok()?;
    let text = v["result"].as_str().unwrap_or("").trim();
    let failed = v["is_error"].as_bool() == Some(true)
        || v["subtype"].as_str().is_some_and(|s| s != "success");
    match (text.is_empty(), failed) {
        (false, _) => Some(clip(text, TEXT)),
        (true, true) => Some("The turn ended in an error.".into()),
        (true, false) => None,
    }
}

/// What the owner (or the orchestrator for them) answered to an item, in a line: the entry's kind,
/// its words, and what was said.
pub(crate) fn answer_line(i: &HumanItemRow) -> (&'static str, String, Option<String>) {
    let a = i
        .answer
        .as_ref()
        .map(|a| a.0.clone())
        .unwrap_or(Value::Null);
    let said = |v: &Value| {
        v.as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    if a.get("settled_elsewhere").is_some() {
        return (
            "closed",
            "Closed by its agent: answered another way".into(),
            said(&a["settled_elsewhere"]),
        );
    }
    match i.kind.as_str() {
        "plan" if a["approved"] == true => ("approved", "Plan approved".into(), None),
        "plan" => (
            "changes",
            "Changes asked for in the plan".into(),
            said(&a["feedback"]).or_else(|| said(&a["note"])),
        ),
        "permission" if a["allow"] == true => ("answer", "Allowed".into(), None),
        "permission" => ("answer", "Denied".into(), said(&a["note"])),
        _ => {
            let text = said(&a["text"]).or_else(|| {
                a["answers"].as_object().map(|m| {
                    m.values()
                        .filter_map(|v| v.as_str())
                        .collect::<Vec<_>>()
                        .join("; ")
                })
            });
            ("answer", "Answered".into(), text)
        }
    }
}

/// The span of one stage of the work, as the page's summary shows it.
fn phase(key: &str, label: &str, from: At, to: Option<At>, note: Option<String>) -> Value {
    json!({"key": key, "label": label, "from": from, "to": to, "note": note})
}

/// A task's history, for its page: its stages with how long each took, a few totals, and every
/// entry in order. `None` when there is no such task.
pub async fn of_task(o: &Orchestrator, task_id: &str) -> Result<Option<Value>> {
    let Some(task) = o.task(task_id).await? else {
        return Ok(None);
    };
    let mut entries: Vec<Entry> = Vec::new();

    // Made: by whom, and from what.
    let audit: Vec<(At, String, String, Value)> = sqlx::query_as(
        "select at, actor, action, detail from audit_log where detail->>'task' = $1 order by id",
    )
    .bind(&task.id)
    .fetch_all(&o.db)
    .await?;
    let made_by = audit
        .iter()
        .find(|a| a.2 == "task.create")
        .map(|a| a.1.clone());
    let made_from = audit
        .iter()
        .find_map(|(_, _, action, d)| match action.as_str() {
            "roadmap.start" => Some(format!(
                "Started from the roadmap{}",
                d["sprint"]
                    .as_str()
                    .map(|s| format!(" (sprint {s})"))
                    .unwrap_or_default()
            )),
            "roadmap.adopt" => Some("Taken onto the roadmap".to_owned()),
            "retro.make_task" => Some(format!(
                "Made from the retrospective's proposal P-{}",
                d["proposal"]
            )),
            _ => None,
        });
    entries.push(
        Entry::new(
            task.created_at,
            "created",
            made_from.unwrap_or("Created".into()),
        )
        .text(&task.title)
        .by(made_by),
    );
    // Whom it waited on, and stops.
    let mut waits: Vec<(At, String)> = Vec::new();
    for (at, actor, action, d) in &audit {
        match action.as_str() {
            "task.wait" => {
                let kind = d["kind"].as_str().unwrap_or("other");
                waits.push((*at, kind.to_owned()));
                entries.push(
                    Entry::new(
                        *at,
                        "wait",
                        format!("Waiting: {}", crate::external::label(kind)),
                    )
                    .text(d["note"].as_str().unwrap_or(""))
                    .by(Some(actor.clone())),
                );
            }
            "task.unwait" => entries.push(
                Entry::new(*at, "unwait", "No longer waiting on anyone").by(Some(actor.clone())),
            ),
            "task.stop" => {
                entries.push(Entry::new(*at, "stopped", "Stopped").by(Some(actor.clone())))
            }
            "task.stop_silent" => entries.push(Entry::new(
                *at,
                "stopped",
                format!(
                    "Stopped after {} min with no output in the middle of a turn",
                    d["silent_minutes"]
                ),
            )),
            "plan_gate.apply" => entries.push(Entry::new(
                *at,
                "approved",
                "Plan approved by the orchestrator, as the project's setting says",
            )),
            _ => {}
        }
    }

    // What went into its sessions, each with what the agent answered at the end of that turn;
    // sessions that ended badly; and silences.
    let lines: Vec<(i64, At, String, String)> = sqlx::query_as(&format!(
        "select id, at, kind, case when kind = 'in' then left(data, 4000) else data end
         from task_events
         where task_id = $1
           and (kind in ('in', 'exit', 'silent') or (kind = 'out' and {MAY_BE_RESULT}))
         order by id"
    ))
    .bind(&task.id)
    .fetch_all(&o.db)
    .await?;
    let results: Vec<(i64, &str)> = lines
        .iter()
        .filter(|(_, _, kind, data)| ends_turn(kind, data))
        .map(|(id, _, _, data)| (*id, data.as_str()))
        .collect();
    // Each message's turn is the first answer after it that no earlier message took: a message
    // that came while the agent worked is taken as a turn of its own after the current one's.
    let mut taken: HashSet<i64> = HashSet::new();
    let mut checks: Vec<At> = Vec::new();
    for (id, at, kind, data) in &lines {
        match kind.as_str() {
            "in" => {
                let answer = results
                    .iter()
                    .find(|(rid, _)| rid > id && !taken.contains(rid))
                    .map(|(rid, data)| {
                        taken.insert(*rid);
                        *data
                    });
                let (kind, mut title, text) = message(data);
                if kind == "answer" {
                    continue;
                }
                // The brief again: a session that could not be resumed started over.
                if kind == "start" && entries.iter().any(|e| e.kind == "start") {
                    title = "Started over in a new session".into();
                }
                if kind == "wake" {
                    checks.push(*at);
                }
                let mut e = Entry::new(*at, kind, title).text(text);
                e.outcome = answer.and_then(outcome);
                entries.push(e);
            }
            "exit" if data.trim() != "Some(0)" => entries.push(Entry::new(
                *at,
                "failed",
                match data
                    .trim()
                    .strip_prefix("Some(")
                    .and_then(|c| c.strip_suffix(')'))
                {
                    Some(code) => format!("Its session ended with exit code {code}"),
                    None => "Its session was ended".to_owned(),
                },
            )),
            "silent" => entries.push(Entry::new(*at, "silent", data.trim())),
            _ => {}
        }
    }

    // What it asked the owner, and the answers.
    let items: Vec<HumanItemRow> =
        sqlx::query_as("select * from human_items where task_id = $1 order by id")
            .bind(&task.id)
            .fetch_all(&o.db)
            .await?;
    let answered: Vec<(i64, Option<At>)> =
        sqlx::query_as("select id, answered_at from human_items where task_id = $1")
            .bind(&task.id)
            .fetch_all(&o.db)
            .await?;
    let answered_at = |id: i64| answered.iter().find(|a| a.0 == id).and_then(|a| a.1);
    let mut waited_on_you = chrono::Duration::zero();
    let mut plan_submitted: Option<At> = None;
    let mut plan_approved: Option<At> = None;
    for i in &items {
        let summary = crate::web::item_summary(i);
        let (kind, title) = match i.kind.as_str() {
            "plan" => ("plan", "Plan ready for your approval".to_owned()),
            "permission" => ("permission", "Asked for permission".to_owned()),
            "ask" | "question" => ("question", format!("Asked you Q-{}", i.id)),
            _ => ("question", "Asked you".to_owned()),
        };
        if i.kind == "plan" {
            plan_submitted.get_or_insert(i.created_at);
        }
        entries.push(Entry::new(i.created_at, kind, title).text(&summary));
        let done = answered_at(i.id);
        if i.blocking {
            waited_on_you += done.unwrap_or_else(Utc::now) - i.created_at;
        }
        match (i.state.as_str(), done) {
            ("answered", Some(at)) => {
                let (kind, title, text) = answer_line(i);
                if kind == "approved" {
                    plan_approved = Some(plan_approved.map_or(at, |p| p.max(at)));
                }
                let mut e = Entry::new(at, kind, title);
                if let Some(t) = text {
                    e = e.text(t);
                }
                entries.push(e);
            }
            (state, Some(at)) if state != "open" => {
                entries.push(Entry::new(at, "closed", format!("Closed ({state})")));
            }
            _ => {}
        }
    }

    // Its checklist.
    let milestones: Vec<(String, bool, Option<String>, At)> = sqlx::query_as(
        "select title, skipped, skip_reason, done_at from milestones
          where task_id = $1 and done_at is not null order by done_at",
    )
    .bind(&task.id)
    .fetch_all(&o.db)
    .await?;
    for (title, skipped, reason, at) in milestones {
        let mut e = Entry::new(
            at,
            "milestone",
            if skipped { "Step skipped" } else { "Step done" },
        )
        .text(&title);
        if let (true, Some(r)) = (skipped, reason) {
            e.outcome = Some(clip(&r, TEXT));
        }
        entries.push(e);
    }

    // What it is about elsewhere, and what it produced.
    let links: Vec<(String, String, String, At)> = sqlx::query_as(
        "select kind, ref, added_by, created_at from task_links where task_id = $1 order by id",
    )
    .bind(&task.id)
    .fetch_all(&o.db)
    .await?;
    let mut review_since: Option<At> = None;
    let mut review_ref: Option<String> = None;
    for (kind, r, by, at) in &links {
        let what = match kind.as_str() {
            "mr" => "merge request",
            "pr" => "pull request",
            "jira" => "ticket",
            _ => "link",
        };
        if matches!(kind.as_str(), "mr" | "pr") && review_since.is_none_or(|s| *at < s) {
            review_since = Some(*at);
            review_ref = Some(r.clone());
        }
        entries
            .push(Entry::new(*at, "link", format!("Linked its {what} {r}")).by(Some(by.clone())));
    }
    // A review someone said it waits on, when no merge request was linked first.
    if let Some((at, _)) = waits.iter().find(|(_, k)| k == "cr")
        && review_since.is_none_or(|s| *at < s)
    {
        review_since = Some(*at);
    }
    for a in crate::attachments::of_task(o, &task.id).await? {
        entries.push(
            Entry::new(a.created_at, "attachment", "Attached")
                .text(&a.title)
                .by(Some(a.added_by)),
        );
    }

    // The checks its agent set itself, with its own words on where things stood, and the
    // turns the usage limit cut off.
    let wakeups: Vec<(
        i64,
        String,
        String,
        Option<At>,
        Option<String>,
        String,
        String,
        At,
    )> = sqlx::query_as(
        "select id, kind, note, fires_at, wish, state, created_by, created_at
               from wakeups where task_id = $1 order by id",
    )
    .bind(&task.id)
    .fetch_all(&o.db)
    .await?;
    for (id, kind, note, fires_at, wish, state, by, at) in wakeups {
        if by == "orchestrator:usage" {
            let mut e = Entry::new(at, "usage", "Cut off by the Claude usage limit");
            e.due = fires_at;
            entries.push(e);
            continue;
        }
        // A timer's time is `due`; a condition is the agent's own words, which often start with
        // the word already.
        let title = match (kind.as_str(), wish.as_deref()) {
            ("timer", _) | (_, None) => format!("Set a check (W-{id})"),
            (_, Some(w)) => {
                let w = w.trim();
                let w = w
                    .get(..5)
                    .filter(|p| p.eq_ignore_ascii_case("when "))
                    .map_or(w, |_| &w[5..]);
                format!("Set a check for when {} (W-{id})", clip(w, 120))
            }
        };
        let mut e = Entry::new(at, "check", title).text(&note).by(Some(by));
        e.due = fires_at.filter(|_| kind == "timer");
        e.faded = state == "cancelled";
        entries.push(e);
    }

    // The ticket's own status changes, from Jira.
    let mut jira_error: Option<String> = None;
    let mut ticket: Option<Value> = None;
    let keys: Vec<&String> = links
        .iter()
        .filter(|l| l.0 == "jira")
        .map(|l| &l.1)
        .collect();
    if !keys.is_empty()
        && let Ok(jira) = crate::jira::for_project(o, &task.project).await
    {
        // A ticket of another project's tracker is not this Jira's to read.
        for key in keys.into_iter().filter(|k| jira.check(k).is_ok()).take(2) {
            match jira.status_history(key).await {
                Ok(changes) => {
                    if ticket.is_none() {
                        let last = changes.last();
                        ticket = Some(json!({
                            "key": key,
                            "status": last.and_then(|c| c.to.clone()),
                            "since": last.map(|c| c.at),
                            "by": last.and_then(|c| c.by.clone()),
                        }));
                    }
                    for c in changes {
                        entries.push(
                            Entry::new(
                                c.at,
                                "jira",
                                format!(
                                    "{key}: {} → {}",
                                    c.from.as_deref().unwrap_or("?"),
                                    c.to.as_deref().unwrap_or("?")
                                ),
                            )
                            .by(c.by),
                        );
                    }
                }
                Err(e) => jira_error = Some(format!("{key}: {e:#}")),
            }
        }
    }

    // How it ended.
    let (summary, finished_at): (Option<String>, Option<At>) =
        sqlx::query_as("select summary, finished_at from tasks where id = $1")
            .bind(&task.id)
            .fetch_one(&o.db)
            .await?;
    let ended = matches!(
        task.status.as_str(),
        status::DONE | status::FAILED | status::STOPPED
    )
    .then(|| finished_at.unwrap_or(task.updated_at));
    if let Some(at) = ended {
        let (kind, title) = match task.status.as_str() {
            status::DONE => ("done", "Done"),
            status::FAILED => ("failed", "Failed"),
            _ => ("stopped", "Stopped"),
        };
        let mut e = Entry::new(at, kind, title);
        if task.status == status::DONE
            && let Some(s) = &summary
        {
            e = e.text(s);
        }
        entries.push(e);
    }

    // Its stages, each up to the next one, or still going.
    let runs: Vec<(At, Option<i64>)> = sqlx::query_as(
        "select started_at, active_ms from runs where task_id = $1 order by started_at",
    )
    .bind(&task.id)
    .fetch_all(&o.db)
    .await?;
    let first_session = runs.first().map(|r| r.0);
    let done_at = (task.status == status::DONE).then_some(ended).flatten();
    let mut stages: Vec<(&str, &str, At, Option<String>)> =
        vec![("queued", "Waiting for an agent", task.created_at, None)];
    if let Some(started) = first_session {
        if plan_submitted.is_some() {
            stages.push(("planning", "Planning", started, None));
        }
        let building = plan_approved.unwrap_or(started);
        stages.push(("implementing", "Implementing", building, None));
    }
    if let Some(since) = review_since {
        let n = checks.iter().filter(|c| **c >= since).count();
        let what = review_ref.as_deref().unwrap_or("Its change");
        stages.push((
            "review",
            "On review",
            since,
            Some(format!(
                "{what} out for review; its agent checked {n} time{}",
                if n == 1 { "" } else { "s" }
            )),
        ));
    }
    // A stage that began before the one ahead of it (a plan approved after the review began)
    // is folded into it rather than shown running backwards.
    stages.sort_by_key(|s| s.2);
    let mut phases = Vec::new();
    for (n, (key, label, from, note)) in stages.iter().enumerate() {
        let to = stages.get(n + 1).map(|s| s.2).or(ended);
        phases.push(phase(key, label, *from, to, note.clone()));
    }
    if let Some(at) = done_at {
        phases.push(phase("done", "Done", at, None, None));
    }

    entries.sort_by_key(|e| e.at);
    let dropped = entries.len().saturating_sub(MAX_ENTRIES);
    let shown: Vec<Value> = entries.iter().skip(dropped).map(Entry::json).collect();
    let active_ms: i64 = runs.iter().filter_map(|r| r.1).sum();
    Ok(Some(json!({
        "phases": phases,
        "stats": {
            "sessions": runs.len(),
            "active_ms": active_ms,
            "waited_on_you_ms": waited_on_you.num_milliseconds(),
            "checks": checks.len(),
        },
        "ticket": ticket,
        "jira_error": jira_error,
        "entries": shown,
        // How many of the oldest were left out.
        "dropped": dropped,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_says_who_sent_it_and_why() {
        let (k, t, text) = message("# Task demo-1: Fix the login\n\nMore");
        assert_eq!(
            (k, t.as_str(), text.as_str()),
            ("start", "Taken into work", "")
        );
        let (k, t, text) = message(
            "[Wakeup W-38; this task was woken 6 time(s) in the last week] You asked to be woken, in your own words: \"MR !2925\".",
        );
        assert_eq!(
            (k, t.as_str(), text.as_str()),
            ("wake", "Woke up to check (W-38)", "")
        );
        let (k, t, _) = message("[Wakeup W-25 from the orchestrator] Your last turn was cut off");
        assert_eq!(
            (k, t.as_str()),
            ("wake", "Woken by the orchestrator (W-25)")
        );
        let (k, t, text) = message("[Message from the human] reviewer bot left comments");
        assert_eq!(
            (k, t.as_str(), text.as_str()),
            ("owner", "You wrote", "reviewer bot left comments")
        );
        assert_eq!(
            message("[Answer to Q-86 from the human] Окремий тікет").0,
            "answer"
        );
        assert_eq!(
            message("[Follow-up from the orchestrator] Your session ended").1,
            "The orchestrator followed up"
        );
        assert_eq!(
            message("[Message from Orchestrator (orchestrator, task brain)] Rule").1,
            "The orchestrator wrote"
        );
        let (k, t, text) = message("[Message from dev 2 (worker, task demo-2)] Done here");
        assert_eq!(
            (k, t.as_str(), text.as_str()),
            ("agent", "dev 2 wrote", "Done here")
        );
        assert_eq!(message("no frame at all").0, "message");
    }

    #[test]
    fn a_turns_outcome_is_its_last_words_or_its_failure() {
        assert_eq!(
            outcome(r#"{"stop_reason":"end_turn","type":"result","result":"Still on review."}"#)
                .as_deref(),
            Some("Still on review.")
        );
        assert_eq!(
            outcome(r#"{"type":"result","subtype":"error_during_execution","is_error":true}"#)
                .as_deref(),
            Some("The turn ended in an error.")
        );
        assert_eq!(outcome(r#"{"type":"result","subtype":"success"}"#), None);
        assert_eq!(outcome("not json"), None);
    }
}
