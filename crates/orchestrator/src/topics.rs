//! The fleet's standing Telegram topics. There is one: the **Inbox**, for someone reaching the
//! owner on a third-party platform (todos, digests and answers about those messages, reply
//! drafts, the secretary's rules), created on first use and remembered in `kv`.
//!
//! The rest of Telegram is General (the owner and the orchestrator) and each project's "needs you"
//! (`tasks::needs_you`), where the fleet asks the owner something. What used to have a topic of
//! its own lives on the web: agents' messages to each other, habits, the retrospective's verdicts,
//! what the roadmap started (see `docs/plan.md`). Those topics are deleted at the switch-over, by
//! the keys in [`RETIRED`].

use anyhow::Result;
use serde_json::json;

use crate::core::Orchestrator;

pub const INBOX: &str = "📋 Inbox";

const INBOX_KEY: &str = "inbox_topic";

/// The `kv` keys of the standing topics there no longer are (agent-communication, Rules, Retro,
/// Roadmap): the switch-over deletes each topic and then its key.
pub const RETIRED: [&str; 4] = [
    "agents_topic",
    "rules_topic",
    "retro_topic",
    "roadmap_topic",
];

/// The topic id remembered under `key`, if it was created already.
async fn topic_if_any(o: &Orchestrator, key: &str) -> Result<Option<i64>> {
    Ok(o.kv_get(key).await?.and_then(|v| v.as_i64()))
}

/// The topic remembered under `key`, created on first use.
async fn topic(o: &Orchestrator, key: &str, name: &str) -> Result<i64> {
    if let Some(t) = topic_if_any(o, key).await? {
        return Ok(t);
    }
    // One creator: two first uses at once must not make two topics.
    let lock = o.task_lock(&format!("topic:{key}"));
    let _held = lock.lock().await;
    if let Some(t) = topic_if_any(o, key).await? {
        return Ok(t);
    }
    let t = o.chat.create_topic(name).await?;
    o.kv_set(key, json!(t)).await?;
    Ok(t)
}

/// The Inbox topic, if it was created already.
pub async fn inbox_if_any(o: &Orchestrator) -> Result<Option<i64>> {
    topic_if_any(o, INBOX_KEY).await
}

pub async fn inbox(o: &Orchestrator) -> Result<i64> {
    topic(o, INBOX_KEY, INBOX).await
}
