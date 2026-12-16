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
    chat::{Button, From, Notify, esc},
    core::Orchestrator,
    human::{self, Answer, By},
    model::HumanItemRow,
    tasks,
};

/// The items that carry the buttons: an agent's requests of the owner.
pub const KINDS: [&str; 5] = [
    "ask",
    "plan",
    "question",
    "permission",
    crate::questionnaire::KIND,
];

/// How long the agent is told a snooze is for, and when a snooze ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Until {
    TwoHours,
    /// 09:00 tomorrow in the owner's zone (`FLEET_TIMEZONE`).
    TomorrowMorning,
}

/// Whether `row` gets the snooze buttons: an agent's open blocking request that is reminded of
/// on its own (one on a triage card is reminded of with the card, `triage::remind`).
pub fn snoozable(row: &HumanItemRow) -> bool {
    row.blocking
        && row.state == "open"
        && KINDS.contains(&row.kind.as_str())
        && (row.route.as_deref() != Some("triage") || row.tg_msg.is_some())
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
/// needed asks in a message of its own, a reply to the pressed one (the card or the reminder is
/// never edited, so nothing it carries is lost); that question's Yes closes the item, its Back
/// only says it stays open.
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
            let Some(msg) = msg else {
                return Ok(format!("Close Q-{id} from its page on the web."));
            };
            let topic =
                tasks::needs_you(o, row.project.as_deref().unwrap_or(&o.cfg.brain_project)).await?;
            o.chat
                .send(
                    From::Orchestrator,
                    Some(topic),
                    &format!(
                        "❔ Close <b>Q-{id}</b> as not needed? {} It cannot be undone.",
                        esc(consequence(&row))
                    ),
                    vec![vec![
                        Button::callback("Yes, close it", format!("z|{id}|nny")),
                        Button::callback("Back", format!("z|{id}|nnb")),
                    ]],
                    Some(msg),
                    Notify::Silent,
                )
                .await?;
            Ok("Confirm below to close it.".into())
        }
        // Pressed on the confirmation, which is then left saying what happened.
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
            let said = format!("Kept Q-{id} open.");
            if let Some(msg) = msg {
                let _ = o
                    .chat
                    .edit(From::Orchestrator, msg, &esc(&said), vec![])
                    .await;
            }
            Ok(said)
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
    // One statement: the time (Postgres does the zone maths, as `archive` does: tomorrow's date
    // in the owner's zone, at 09:00 there, whatever the offset that day), the reminder moved so
    // that it falls due right then, whether the agent was already told (read and set together,
    // so two snoozes at once tell it once), and the time as the owner reads it.
    let snoozed: Option<(DateTime<Utc>, bool, String)> = sqlx::query_as(
        "with old as (select id, snooze_told from human_items
                        where id = $1 and state = 'open' for update),
              t as (select case when $2 then now() + interval '2 hours'
                       else ((now() at time zone $3)::date + 1 + time '09:00') at time zone $3
                     end as until)
         update human_items h set snoozed_until = t.until,
                reminded_at = t.until - make_interval(mins => $4::int),
                snooze_told = h.snooze_told or h.kind = 'ask'
           from old, t
          where h.id = old.id
          returning h.snoozed_until, old.snooze_told, to_char(h.snoozed_until at time zone $3, 'Dy HH24:MI')",
    )
    .bind(id)
    .bind(until == Until::TwoHours)
    .bind(&o.cfg.secretary.timezone)
    .bind(o.cfg.remind_after_minutes as i32)
    .fetch_optional(&o.db)
    .await?;
    let Some((when, told, local)) = snoozed else {
        let row = human::item(o, id).await?;
        return Ok(format!("Q-{id} is already {}", row.state));
    };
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
        // Not if it was answered meanwhile: the agent has its answer.
        && human::item(o, id).await?.state == "open"
    {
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
            reminder_msg: None,
            picked: None,
            draft: None,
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
        // One on a triage card is reminded of with the card; one triage passed on its own is not.
        let mut carded = row("ask", true, "open");
        carded.route = Some("triage".into());
        assert!(!snoozable(&carded));
        carded.tg_msg = Some(5);
        assert!(snoozable(&carded));
        assert!(is_button("z|7|2h") && !is_button("x|7|y"));
    }
}
