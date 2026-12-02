//! Results an agent hands the owner to act on themselves: a text to paste or send, a file to pass
//! on (`fleet agent deliver`). The owner sees it whole, with a Copy button on the web, and marks
//! it Done or Not needed; nothing is posted anywhere.
//!
//! Before this, an agent with such a result had only a question or a post to put it in (F-1182's
//! reply for a colleague took four questions and a text file). A deliverable belongs to no task
//! (`task_id` null, `about_task` set), like an agent's Slack reply: the task finishing leaves it
//! with the owner.

use anyhow::{Context, Result, bail, ensure};
use serde_json::json;

use crate::{
    chat::clip,
    core::Orchestrator,
    human::{self, NewItem},
    model::{AgentRow, HumanItemRow, TaskRow},
};

pub const DELIVERABLE: &str = "deliverable";

/// The longest text handed over at once; a longer one is an attachment.
const MAX_TEXT: usize = 20_000;

/// Hands the owner a text, or one of the task's own attachments.
pub async fn deliver(
    o: &Orchestrator,
    task: &TaskRow,
    agent: &AgentRow,
    title: &str,
    text: Option<&str>,
    attachment: Option<i64>,
) -> Result<HumanItemRow> {
    let title = title.trim();
    ensure!(!title.is_empty(), "say what it is: a title");
    let (text, attachment) = match (text.map(str::trim).filter(|t| !t.is_empty()), attachment) {
        (Some(t), None) => {
            ensure!(
                t.len() <= MAX_TEXT,
                "the text is too long to hand over ({} bytes, at most {MAX_TEXT}): attach it as a file and hand over that",
                t.len()
            );
            (Some(t.to_owned()), None)
        }
        (None, Some(id)) => {
            let found: Option<String> = sqlx::query_scalar(
                "select title from task_attachments where id = $1 and task_id = $2 and complete",
            )
            .bind(id)
            .bind(&task.id)
            .fetch_optional(&o.db)
            .await?;
            found.with_context(|| format!("A-{id} is not an attachment of this task"))?;
            (None, Some(id))
        }
        _ => bail!("hand over either a text or one of this task's attachments"),
    };
    let row = human::create(
        o,
        NewItem {
            task: None,
            project: Some(task.project.clone()),
            agent_id: Some(agent.id.clone()),
            kind: DELIVERABLE,
            // Nothing waits on it: the agent carries on, and the owner acts when they can.
            blocking: false,
            payload: json!({
                "proposed_by": agent.name,
                "task": task.key(),
                "task_id": task.id,
                "title": clip(title, 200),
                "text": text,
                "attachment": attachment,
            }),
            node_id: None,
            call_id: None,
        },
    )
    .await?;
    sqlx::query("update human_items set about_task = $2 where id = $1")
        .bind(row.id)
        .bind(&task.id)
        .execute(&o.db)
        .await?;
    Ok(row)
}
