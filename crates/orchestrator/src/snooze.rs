//! Snoozing an agent's open item: the owner says it can wait (see `human::remind`).
//!
//! An agent's blocking question, plan or permission is reminded of every
//! `FLEET_REMIND_AFTER_MINUTES`. Its reminder and its card carry **Remind in 2h**, **Tomorrow
//! 09:00** and **Not needed** (the last asks first: it closes the item). A snoozed item is not
//! reminded of until its time, and then at once. Its agent is told once, for a question it asked
//! (`ask`, which returned at once, so the agent may still be at work); a plan, a permission or an
//! `AskUserQuestion` holds its session inside a tool call, which cannot be told anything without
//! answering it, so for those a snooze only quiets the owner's reminders. Not needed answers the
//! item (`human::Answer::NotNeeded`): the question is closed and its agent goes on without it, a
//! permission is denied, and a plan has no Not needed (Revise is how a plan is turned down).
//!
//! Only the owner snoozes: triage and the brain could quiet what the owner must see.

use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Utc};
use serde_json::json;

use crate::{
    chat::{Button, From, Keyboard, esc},
    core::Orchestrator,
    human::{self, Answer, By},
    model::HumanItemRow,
    tasks,
};

/// The items that carry the buttons: an agent's requests of the owner.
pub const KINDS: [&str; 4] = ["ask", "plan", "question", "permission"];

/// How long the agent is told a snooze is for, and when a snooze ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Until {
    TwoHours,
    /// 09:00 tomorrow in the owner's zone (`FLEET_TIMEZONE`).
    TomorrowMorning,
}

/// Whether `row` gets the snooze buttons.
pub fn snoozable(row: &HumanItemRow) -> bool {
    row.blocking && row.state == "open" && KINDS.contains(&row.kind.as_str())
}

/// Whether `row` may be closed as not needed (a plan may not: see the module's comment).
pub fn closable(row: &HumanItemRow) -> bool {
    snoozable(row) && row.kind != "plan"
}

/// The buttons a snoozable item's card and reminder carry.
pub fn buttons(row: &HumanItemRow) -> Vec<Button> {
    let mut b = vec![
        Button::callback("Remind in 2h", format!("z|{}|2h", row.id)),
        Button::callback("Tomorrow 09:00", format!("z|{}|tm", row.id)),
    ];
    if closable(row) {
        b.push(Button::callback("Not needed", format!("z|{}|nn", row.id)));
    }
    b
}

pub fn is_button(data: &str) -> bool {
    data.starts_with("z|")
}

/// A press of one of the buttons on the message `msg` (absent when Telegram left it out). Not
/// needed first edits the message to ask; its Yes closes the item, its Back puts the buttons back.
pub async fn button(o: &Arc<Orchestrator>, data: &str, msg: Option<i64>) -> Result<String> {
    let mut parts = data.splitn(3, '|');
    let (_, id, what) = (parts.next(), parts.next(), parts.next());
    let id: i64 = id.unwrap_or_default().parse().context("bad button")?;
    match what.unwrap_or_default() {
        "2h" => snooze(o, id, Until::TwoHours).await,
        "tm" => snooze(o, id, Until::TomorrowMorning).await,
        "nn" => {
            let row = human::item(o, id).await?;
            if !closable(&row) {
                return Ok(format!("Q-{id} is {}", row.state));
            }
            if let Some(msg) = msg {
                o.chat
                    .edit(
                        From::Orchestrator,
                        msg,
                        &format!(
                            "❔ Close <b>Q-{id}</b> as not needed? {} It cannot be undone.",
                            esc(consequence(&row))
                        ),
                        vec![vec![
                            Button::callback("Yes, close it", format!("z|{id}|nny")),
                            Button::callback("Back", format!("z|{id}|nnb")),
                        ]],
                    )
                    .await?;
            }
            Ok("Confirm to close it.".into())
        }
        "nny" => {
            let said = not_needed(o, id).await?;
            if let Some(msg) = msg {
                let _ = o
                    .chat
                    .edit(From::Orchestrator, msg, &esc(&said), vec![])
                    .await;
            }
            Ok(said)
        }
        "nnb" => {
            let row = human::item(o, id).await?;
            if let Some(msg) = msg {
                let keyboard: Keyboard = if snoozable(&row) {
                    vec![buttons(&row)]
                } else {
                    vec![]
                };
                o.chat
                    .edit(From::Orchestrator, msg, &reminder_text(&row), keyboard)
                    .await?;
            }
            Ok("Kept open.".into())
        }
        _ => bail!("unknown button"),
    }
}

/// What closing `row` as not needed does, for the confirmation.
fn consequence(row: &HumanItemRow) -> &'static str {
    match row.kind.as_str() {
        "permission" => "The action is denied and its agent finds another way.",
        _ => "It is closed and its agent goes on without the answer.",
    }
}

/// A reminder's words (also what Back restores).
pub fn reminder_text(row: &HumanItemRow) -> String {
    let age = Utc::now() - row.created_at;
    format!(
        "⏰ Still waiting on <b>Q-{}</b> ({}h).",
        row.id,
        age.num_hours()
    )
}

/// The owner snoozes `id`: no reminder until then, and its agent told once (for a question).
pub async fn snooze(o: &Arc<Orchestrator>, id: i64, until: Until) -> Result<String> {
    let row = human::item(o, id).await?;
    if row.state != "open" {
        return Ok(format!("Q-{id} is already {}", row.state));
    }
    ensure!(snoozable(&row), "Q-{id} cannot be snoozed");
    // Postgres does the zone maths, as `archive` does: tomorrow's date in the owner's zone, at
    // 09:00 there, whatever the offset that day.
    let (when, told): (DateTime<Utc>, bool) = sqlx::query_as(
        "update human_items set
            snoozed_until = case when $2 then now() + interval '2 hours'
                else ((now() at time zone $3)::date + 1 + time '09:00') at time zone $3 end,
            reminded_at = (case when $2 then now() + interval '2 hours'
                else ((now() at time zone $3)::date + 1 + time '09:00') at time zone $3 end)
                - make_interval(mins => $4::int)
          where id = $1 and state = 'open'
          returning snoozed_until, snooze_told",
    )
    .bind(id)
    .bind(until == Until::TwoHours)
    .bind(&o.cfg.secretary.timezone)
    .bind(o.cfg.remind_after_minutes as i32)
    .fetch_one(&o.db)
    .await?;
    let local: String = sqlx::query_scalar("select to_char($1 at time zone $2, 'Dy HH24:MI')")
        .bind(when)
        .bind(&o.cfg.secretary.timezone)
        .fetch_one(&o.db)
        .await?;
    o.audit(
        "owner",
        "item.snooze",
        json!({"item": id, "until": when.to_rfc3339()}),
    )
    .await;
    // A question returned to its agent at once, which may still be at work: told once that the
    // answer waits, it can do what does not depend on it. Not again on a later snooze (each
    // delivery is a turn of a session that may be long).
    if row.kind == "ask"
        && !told
        && let Some(task) = match &row.task_id {
            Some(t) => o.task(t).await?,
            None => None,
        }
        && !tasks::is_finished(&task)
        && task.status != "stopped"
    {
        sqlx::query("update human_items set snooze_told = true where id = $1")
            .bind(id)
            .execute(&o.db)
            .await?;
        tasks::deliver(
            o,
            &task,
            format!(
                "[Q-{id} postponed by the human until {local} ({})] They will answer it then. \
                 Carry on with what does not depend on the answer; if nothing does, end your \
                 turn: the answer will arrive as a message starting with [Answer to Q-{id}].",
                o.cfg.secretary.timezone
            ),
        )
        .await?;
    }
    Ok(format!("Snoozed Q-{id} until {local}."))
}

/// The owner closes `id` as not needed (after confirming).
pub async fn not_needed(o: &Arc<Orchestrator>, id: i64) -> Result<String> {
    let row = human::item(o, id).await?;
    if row.state != "open" {
        return Ok(format!("Q-{id} is already {}", row.state));
    }
    ensure!(closable(&row), "Q-{id} cannot be closed as not needed");
    human::answer(o, id, Answer::NotNeeded, By::Owner).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(kind: &str, blocking: bool, state: &str) -> HumanItemRow {
        HumanItemRow {
            id: 7,
            project: None,
            task_id: None,
            agent_id: None,
            kind: kind.into(),
            blocking,
            payload: sqlx::types::Json(json!({})),
            state: state.into(),
            answer: None,
            tg_chat: None,
            tg_msg: None,
            node_id: None,
            call_id: None,
            created_at: Utc::now(),
            tg_msgs: vec![],
            about_task: None,
            route: None,
            carded_at: None,
            snoozed_until: None,
        }
    }

    #[test]
    fn only_an_agents_open_requests_snooze_and_a_plan_never_closes() {
        assert!(snoozable(&row("ask", true, "open")));
        assert!(closable(&row("permission", true, "open")));
        assert!(snoozable(&row("plan", true, "open")));
        assert!(!closable(&row("plan", true, "open")));
        assert_eq!(buttons(&row("plan", true, "open")).len(), 2);
        assert_eq!(buttons(&row("ask", true, "open")).len(), 3);
        assert!(!snoozable(&row("ask", false, "open")));
        assert!(!snoozable(&row("ask", true, "answered")));
        assert!(!snoozable(&row("admin_change", true, "open")));
        assert!(is_button("z|7|2h") && !is_button("x|7|y"));
    }
}
