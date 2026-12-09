//! What a task waits on outside the fleet, from someone who is not the owner.
//!
//! The owner's own questions and plans are `human` items, and the board puts them under "Needs
//! you". This is the other kind of waiting: the work is out of the fleet's hands and out of the
//! owner's too, because a teammate has to review the merge request, a business analyst has to
//! confirm what the ticket means, or a colleague has to answer. The board gathers these under
//! External approval, each with a short label anyone on the team recognises ("On CR", "BA
//! needed"), and a note for the who and the what.
//!
//! Who says so: the task's agent (it knows whom it waits for), the orchestrator for any task, or
//! the owner from the web. One case needs nobody to say it: a task with a merge or pull request
//! linked that no agent is working on, with a wakeup armed for its next check, is out for review,
//! which is how an agent following its MR spends the time between checks. That one is inferred,
//! and a wait someone set wins over it.
//!
//! A wait is a statement about now, so it lapses when the task finishes: only one set after the
//! task last finished counts (`tasks.finished_at`), and only while the task is open. Nothing has
//! to remember to clear it on the way out, and a task resumed weeks later starts with none.

use std::collections::HashMap;

use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use crate::{
    chat::clip,
    core::Orchestrator,
    model::TaskRow,
    stuck::{Doing, Turn},
};

/// Each kind, its label, and when it applies. The label is short enough for a card and generic
/// enough to fit any team; the note carries the specifics.
pub const KINDS: [(&str, &str, &str); 7] = [
    (
        "cr",
        "On CR",
        "a teammate reviews the code (a merge or pull request)",
    ),
    (
        "ba",
        "BA needed",
        "a business analyst confirms what the ticket means, or accepts the result",
    ),
    ("qa", "On QA", "a tester checks it"),
    (
        "merge",
        "To merge",
        "approved, and waiting for someone with the rights to merge or release it",
    ),
    (
        "reply",
        "Awaiting reply",
        "a colleague, a client or another team has to answer",
    ),
    (
        "access",
        "Access needed",
        "someone has to grant access, credentials or an environment",
    ),
    (
        "other",
        "Blocked",
        "anything else outside the fleet; the note says what",
    ),
];

/// The longest note kept: a line on a card's hover, not a report.
const NOTE_MAX: usize = 300;

/// A kind's label. An unknown kind (one a later release added, read after a rollback) still says
/// something true.
pub fn label(kind: &str) -> &'static str {
    KINDS
        .iter()
        .find(|(k, _, _)| *k == kind)
        .map_or("Waiting on others", |(_, l, _)| l)
}

/// The kinds, for a form that offers them.
pub fn kinds_json() -> Value {
    json!(
        KINDS
            .iter()
            .map(|(kind, label, hint)| json!({"kind": kind, "label": label, "hint": hint}))
            .collect::<Vec<_>>()
    )
}

/// A task's wait as recorded, and whether it is a new one (another kind, or none before) rather
/// than a new note on the same.
pub struct Set {
    pub task: TaskRow,
    pub kind: &'static str,
    pub note: String,
    pub new: bool,
}

/// Records what `task_ref` (an id or an F-key) waits on, replacing any wait it had. Refused for
/// a finished task and for anything that is not work.
pub async fn set(
    o: &Orchestrator,
    task_ref: &str,
    kind: &str,
    note: &str,
    by: &str,
) -> Result<Set> {
    let wanted = kind.trim().to_ascii_lowercase();
    let kind = KINDS
        .iter()
        .find(|(k, _, _)| *k == wanted)
        .map(|(k, _, _)| *k)
        .with_context(|| {
            format!(
                "{wanted:?} is not a kind of wait: one of {}",
                KINDS.map(|(k, _, _)| k).join(", ")
            )
        })?;
    // One line: it is shown on a card's hover and in a Telegram line.
    let note = clip(
        &note.split_whitespace().collect::<Vec<_>>().join(" "),
        NOTE_MAX,
    );
    ensure!(
        kind != "other" || !note.is_empty(),
        "say what it waits on (a note): \"other\" has no label of its own to say it"
    );
    let task = o
        .task(task_ref)
        .await?
        .with_context(|| format!("no task {task_ref}"))?;
    ensure!(
        !crate::model::is_builtin_task(&task.id) && !task.is_estimate(),
        "{} is not work: it waits on nobody",
        task.id
    );
    ensure!(
        !matches!(task.status.as_str(), "done" | "stopped" | "failed"),
        "{} is {}: a finished task waits on nobody (a message resumes it)",
        task.key(),
        task.status
    );
    // The wait already in force, if any, to tell a new wait from a new note on the same one.
    let before: Option<String> = sqlx::query_scalar(
        "select w.kind from task_waits w join tasks t on t.id = w.task_id
          where w.task_id = $1 and w.since > coalesce(t.finished_at, '-infinity')",
    )
    .bind(&task.id)
    .fetch_optional(&o.db)
    .await?;
    // A new note on the same wait keeps its start: the time it has waited is the point of it.
    sqlx::query(
        "insert into task_waits (task_id, kind, note, set_by) values ($1, $2, $3, $4)
         on conflict (task_id) do update
            set kind = excluded.kind, note = excluded.note, set_by = excluded.set_by,
                since = case
                    when task_waits.kind = excluded.kind
                     and task_waits.since > coalesce((select finished_at from tasks where id = $1), '-infinity')
                    then task_waits.since else now() end",
    )
    .bind(&task.id)
    .bind(kind)
    .bind(&note)
    .bind(by)
    .execute(&o.db)
    .await?;
    o.audit(
        by,
        "task.wait",
        json!({"task": task.id, "kind": kind, "note": note}),
    )
    .await;
    Ok(Set {
        new: before.as_deref() != Some(kind),
        task,
        kind,
        note,
    })
}

/// Takes a task's wait away: the work is back in the fleet's hands, or the owner's. Returns the
/// task and whether it had one in force. An inferred review (a merge request and nobody on it)
/// is not a record, so it cannot be cleared: it ends when an agent works on the task, or the
/// task finishes.
pub async fn clear(o: &Orchestrator, task_ref: &str, by: &str) -> Result<(TaskRow, bool)> {
    let task = o
        .task(task_ref)
        .await?
        .with_context(|| format!("no task {task_ref}"))?;
    let gone: Option<bool> = sqlx::query_scalar(
        "delete from task_waits w using tasks t
          where w.task_id = $1 and t.id = w.task_id
          returning w.since > coalesce(t.finished_at, '-infinity')",
    )
    .bind(&task.id)
    .fetch_optional(&o.db)
    .await?;
    let was = gone == Some(true);
    if was {
        o.audit(by, "task.unwait", json!({"task": task.id})).await;
    }
    Ok((task, was))
}

/// The waits in force for many tasks at once, as each card and page shows them: what someone set,
/// or else a review inferred from a linked merge or pull request that no agent is working on.
/// Tasks waiting on nobody are not in the map.
///
/// `turns` is where each task's turn stands (`stuck::turns`), read by the caller once for
/// everything it shows, so the card's column and its review agree. A task missing from it counts
/// as at work while its session is live, and as idle since its last change otherwise.
pub(crate) async fn of_tasks(
    o: &Orchestrator,
    ids: &[String],
    turns: &HashMap<String, Turn<DateTime<Utc>>>,
) -> Result<HashMap<String, Value>> {
    #[allow(clippy::type_complexity)]
    let rows: Vec<(
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<DateTime<Utc>>,
        DateTime<Utc>,
        Option<String>,
        bool,
        Option<DateTime<Utc>>,
    )> = sqlx::query_as(
        // Only an open task waits, and only on what was said since it last finished. The
        // inference is the state an agent following its MR leaves between checks: the task is
        // still its (`running`), nobody is at work on it, a review is linked, and a wakeup is
        // armed for the next check. Without the wakeup nobody is following anything: a task that
        // reviewed someone else's MR and let go after a follow-up without completing is not out
        // for review (F-2516).
        "select t.id, w.kind, w.note, w.set_by, w.since, t.updated_at,
                (select string_agg(l.ref, ', ' order by l.id) from task_links l
                  where l.task_id = t.id and l.kind in ('mr', 'pr')),
                t.running, t.dispatched_at
           from tasks t
           left join task_waits w on w.task_id = t.id
                                 and w.since > coalesce(t.finished_at, '-infinity')
          where t.id = any($1)
            and t.status not in ('done', 'stopped', 'failed')
            and (w.kind is not null
                 or (t.status = 'running'
                     and exists (select 1 from task_links l
                                  where l.task_id = t.id and l.kind in ('mr', 'pr'))
                     and exists (select 1 from wakeups k
                                  where k.task_id = t.id and k.state in ('armed', 'drafting'))))",
    )
    .bind(ids)
    .fetch_all(&o.db)
    .await?;
    // A review is inferred only while nobody is at work on the task. A live session that has
    // answered is not: Claude keeps a session open, idle, for a while after its turn, and that is
    // the agent letting go of the task as much as its session closing is. It waits since that
    // answer, before and after its session closes.
    Ok(rows
        .into_iter()
        .filter_map(
            |(id, kind, note, by, since, touched, reviews, running, dispatched)| {
                let touched = match crate::stuck::doing(running, dispatched, turns.get(&id)) {
                    Doing::Working(_) if kind.is_none() => return None,
                    Doing::Idle(Some(answered)) => answered,
                    _ => touched,
                };
                Some((id, kind, note, by, since, touched, reviews))
            },
        )
        .map(|(id, kind, note, by, since, touched, reviews)| {
            let v = match kind {
                Some(kind) => json!({
                    "kind": kind,
                    "label": label(&kind),
                    "note": note.unwrap_or_default(),
                    "by": by,
                    "since": since,
                    "inferred": false,
                }),
                None => json!({
                    "kind": "cr",
                    "label": label("cr"),
                    "note": format!(
                        "{} is out for review, and no agent is working on it",
                        reviews.as_deref().unwrap_or("Its merge request")
                    ),
                    "by": Value::Null,
                    // The task's last change: about when its agent last let go of it.
                    "since": touched,
                    "inferred": true,
                }),
            };
            (id, v)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_has_a_short_label_and_an_unknown_one_still_reads() {
        for (kind, l, hint) in KINDS {
            assert_eq!(label(kind), l);
            // A card's state line holds the label beside a duration.
            assert!(l.chars().count() <= 14, "{l}");
            assert!(!hint.is_empty());
        }
        assert_eq!(label("cr"), "On CR");
        assert_eq!(label("ba"), "BA needed");
        assert_eq!(label("signoff"), "Waiting on others");
        assert_eq!(kinds_json().as_array().unwrap().len(), KINDS.len());
    }
}
