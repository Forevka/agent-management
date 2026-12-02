//! The one-time move to the cut-down Telegram (General, each project's "needs you", the Inbox):
//! what is still open in a topic that goes away, or on a card an agent's bot posted (agents' bots
//! are retired), is posted again by the orchestrator where it now belongs, then every task's
//! topic, the "fyi" topics, the Slack mirror topics and the retired standing topics are deleted,
//! and the owner is told once, silently, in General.
//!
//! Run from housekeeping until it is done. Its progress is kept in `kv` (`telegram_v2_switchover`),
//! so a restart resumes it: open items are moved once, and a topic's column (or `kv` key) is
//! cleared only once Telegram confirms the topic is gone, so nothing is forgotten that still
//! exists. Telegram rate-limits deletions, so a few go per tick. If the bot lacks the right to
//! delete, the owner is told once a day what to grant, and it waits.

use std::sync::Arc;

use anyhow::Result;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use crate::{
    chat::{Deleted, From, Notify, esc},
    core::Orchestrator,
    model::{HumanItemRow, SECRETARY_TASK},
};

const KEY: &str = "telegram_v2_switchover";

/// How many topics go per tick: Telegram limits how fast a bot may delete them.
const PER_TICK: usize = 25;

/// How many times deleting one topic may fail (not "gone", not "no right") before it is given up
/// on, so one topic cannot keep the rest from finishing.
const MAX_FAILURES: i64 = 5;

/// One topic to delete, and where it is remembered.
enum Place {
    Task(String),
    Fyi(String),
    Feed(String, String),
    Standing(&'static str),
}

pub async fn run(o: &Arc<Orchestrator>) -> Result<()> {
    let mut state = o.kv_get(KEY).await?.unwrap_or_else(|| json!({}));
    if state["done"] == json!(true) {
        return Ok(());
    }
    if let Some(until) = state["blocked_until"]
        .as_str()
        .and_then(|s| s.parse::<DateTime<Utc>>().ok())
        && until > Utc::now()
    {
        return Ok(());
    }
    // What was there before it began is what it moves; anything newer is posted where it belongs
    // already.
    if state["started_at"].is_null() {
        state["started_at"] = json!(Utc::now().to_rfc3339());
        o.kv_set(KEY, state.clone()).await?;
    }
    if state["moved"] != json!(true) {
        move_open(o, &mut state).await?;
        state["moved"] = json!(true);
        o.kv_set(KEY, state.clone()).await?;
    }
    // One delete per topic, however many places remember it (the Retro topic was the
    // retrospective's task's and a standing key at once); a topic that keeps failing is given up
    // on, so it cannot keep the rest from finishing.
    let failed = |state: &Value, t: i64| state["failures"][t.to_string()].as_i64().unwrap_or(0);
    let todo: Vec<(i64, Vec<Place>)> = grouped(places(o).await?)
        .into_iter()
        .filter(|(t, _)| failed(&state, *t) < MAX_FAILURES)
        .collect();
    let mut deleted = state["deleted"].as_i64().unwrap_or(0);
    for (topic, places) in todo.iter().take(PER_TICK) {
        match o.chat.delete_topic(*topic).await {
            Ok(Deleted::Gone) => {
                for place in places {
                    forget(o, *topic, place).await?;
                }
                deleted += 1;
            }
            Ok(Deleted::NotAllowed) => {
                state["deleted"] = json!(deleted);
                state["blocked_until"] =
                    json!((Utc::now() + chrono::Duration::hours(24)).to_rfc3339());
                o.kv_set(KEY, state).await?;
                tracing::warn!("cannot delete the old topics: the bot lacks the right");
                o.chat
                    .send(
                        From::Orchestrator,
                        None,
                        "🧹 Telegram now has only General, each project's “needs you” and the \
                         📋 Inbox, and I cannot delete the old topics: I need the <b>Delete \
                         messages</b> admin right in this group. Give it to me and I will clear \
                         them; I will try again tomorrow.",
                        vec![],
                        None,
                        Notify::Silent,
                    )
                    .await
                    .ok();
                return Ok(());
            }
            Err(e) => {
                tracing::warn!("deleting topic {topic} failed: {e:#}");
                state["failures"][topic.to_string()] = json!(failed(&state, *topic) + 1);
            }
        }
    }
    state["deleted"] = json!(deleted);
    // More to delete, or a failure to try again: the next tick.
    let left: Vec<i64> = grouped(places(o).await?)
        .into_iter()
        .map(|(t, _)| t)
        .collect();
    if left.iter().any(|t| failed(&state, *t) < MAX_FAILURES) {
        o.kv_set(KEY, state).await?;
        return Ok(());
    }
    state["given_up"] = json!(left.len());
    state["done"] = json!(true);
    state["done_at"] = json!(Utc::now().to_rfc3339());
    o.kv_set(KEY, state.clone()).await?;
    o.audit("orchestrator", "telegram.switchover", state.clone())
        .await;
    let items = state["items"].as_i64().unwrap_or(0);
    // A fleet that never had the old topics (a new one) has nothing to be told.
    if deleted == 0 && items == 0 {
        return Ok(());
    }
    let triage = crate::web::magic_link(o, "/triage").await.ok();
    o.chat
        .send(
            From::Orchestrator,
            None,
            &format!(
                "🧹 Telegram is tidier now: General is where we talk, each project's “needs you” \
                 is where the fleet asks you something, and the 📋 Inbox stays the secretary's. \
                 Tasks have no topics any more: their work is on their pages. {}{}{}{}",
                if deleted > 0 {
                    format!("I deleted {deleted} old topics. ")
                } else {
                    String::new()
                },
                match state["given_up"].as_i64().unwrap_or(0) {
                    0 => String::new(),
                    n => format!("{n} would not go: delete them by hand. "),
                },
                if items > 0 {
                    format!("{items} open requests moved to their “needs you”. ")
                } else {
                    String::new()
                },
                triage
                    .map(|l| format!(
                        "Agents' requests now pass <a href=\"{}\">triage</a> first.",
                        esc(&l)
                    ))
                    .unwrap_or_default()
            ),
            vec![],
            None,
            Notify::Silent,
        )
        .await
        .ok();
    Ok(())
}

/// Puts what is still open in a topic that goes away where it now belongs: a request posted in a
/// "fyi" or the Roadmap topic is posted again in its "needs you", a retrospective's proposal in
/// the fleet's own "needs you". Copies in tasks' topics and cards in the Rules topic are simply
/// forgotten (each is on the web). Each one moved is recorded at once (`state`), so a restart
/// half-way neither posts one twice nor skips one.
async fn move_open(o: &Arc<Orchestrator>, state: &mut Value) -> Result<()> {
    let started: DateTime<Utc> = state["started_at"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(Utc::now);
    // A copy of a request in a task's topic goes with the topic.
    sqlx::query("update human_items set tg_msgs = '{}' where state = 'open' and tg_msgs <> '{}'")
        .execute(&o.db)
        .await?;
    // Their cards were in Rules or in tasks' topics: the web has them now.
    sqlx::query("update habits set tg_msg = null where tg_msg is not null")
        .execute(&o.db)
        .await?;
    sqlx::query("update workflows set tg_msg = null where tg_msg is not null")
        .execute(&o.db)
        .await?;
    // Non-blocking requests went to their project's "fyi", and a sprint plan (which has no
    // project) to Roadmap. A task's request may have been posted by its agent's bot, whose
    // buttons nothing reads any more: posted again by the orchestrator. A reply draft is in the
    // Inbox, and anything else with no task and no project in General: both stay.
    let rows: Vec<HumanItemRow> = sqlx::query_as(
        "select * from human_items
          where state = 'open' and tg_msg is not null and kind <> 'reply'
            and (task_id is not null
                 or (project is not null and not blocking)
                 or kind = 'sprint_plan')
            and id > $1 and created_at < $2
          order by id",
    )
    .bind(state["items_upto"].as_i64().unwrap_or(0))
    .bind(started)
    .fetch_all(&o.db)
    .await?;
    for row in rows {
        let task = match &row.task_id {
            Some(t) => o.task(t).await?,
            None => None,
        };
        // Silently: the owner has seen it before. Its new card replaces the old one's id; the
        // old card goes, where it is not gone with its topic anyway, so its buttons cannot be
        // pressed for nothing.
        match crate::human::announce_quietly(o, &row, task.as_ref()).await {
            Ok(()) => {
                state["items"] = json!(state["items"].as_i64().unwrap_or(0) + 1);
                if let Some(old) = row.tg_msg
                    && let Err(e) = o.chat.delete_message(old).await
                {
                    tracing::info!("deleting Q-{}'s old card failed: {e:#}", row.id);
                }
            }
            Err(e) => tracing::warn!("moving Q-{} to its needs you failed: {e:#}", row.id),
        }
        state["items_upto"] = json!(row.id);
        o.kv_set(KEY, state.clone()).await?;
    }
    let proposals: Vec<crate::retro::Proposal> = sqlx::query_as(
        "select * from retro_proposals
          where state = 'open' and tg_msg is not null and id > $1 and created_at < $2
          order by id",
    )
    .bind(state["proposals_upto"].as_i64().unwrap_or(0))
    .bind(started)
    .fetch_all(&o.db)
    .await?;
    for mut p in proposals {
        // Shown afresh (not edited where it was), in the fleet's own "needs you".
        p.tg_msg = None;
        crate::retro::show(o, &p).await;
        state["items"] = json!(state["items"].as_i64().unwrap_or(0) + 1);
        state["proposals_upto"] = json!(p.id);
        o.kv_set(KEY, state.clone()).await?;
    }
    Ok(())
}

/// The places to delete, one entry per topic with every place that remembers it.
fn grouped(places: Vec<(i64, Place)>) -> Vec<(i64, Vec<Place>)> {
    let mut out: Vec<(i64, Vec<Place>)> = Vec::new();
    for (t, place) in places {
        match out.iter_mut().find(|(seen, _)| *seen == t) {
            Some((_, v)) => v.push(place),
            None => out.push((t, vec![place])),
        }
    }
    out
}

/// Every topic still to delete: tasks' own (never the secretary's, which is the Inbox), the
/// projects' "fyi", the Slack mirrors, and the retired standing topics.
async fn places(o: &Orchestrator) -> Result<Vec<(i64, Place)>> {
    let inbox = crate::topics::inbox_if_any(o).await?;
    let mut out: Vec<(i64, Place)> = vec![];
    let tasks: Vec<(String, i64)> = sqlx::query_as(
        "select id, topic_id from tasks where topic_id is not null and id <> $1 order by id",
    )
    .bind(SECRETARY_TASK)
    .fetch_all(&o.db)
    .await?;
    out.extend(tasks.into_iter().map(|(id, t)| (t, Place::Task(id))));
    let fyi: Vec<(String, i64)> =
        sqlx::query_as("select slug, fyi_topic from projects where fyi_topic is not null")
            .fetch_all(&o.db)
            .await?;
    out.extend(fyi.into_iter().map(|(slug, t)| (t, Place::Fyi(slug))));
    let feeds: Vec<(String, String, i64)> = sqlx::query_as(
        "select source, channel_id, topic_id from feed_channels where topic_id is not null",
    )
    .fetch_all(&o.db)
    .await?;
    out.extend(feeds.into_iter().map(|(s, c, t)| (t, Place::Feed(s, c))));
    for key in crate::topics::RETIRED {
        if let Some(t) = o.kv_get(key).await?.as_ref().and_then(Value::as_i64) {
            out.push((t, Place::Standing(key)));
        }
    }
    // Never a topic that is still in use: the Inbox, or a project's "needs you".
    let keep: Vec<i64> = sqlx::query_scalar(
        "select needs_you_topic from projects where needs_you_topic is not null",
    )
    .fetch_all(&o.db)
    .await?;
    out.retain(|(t, _)| Some(*t) != inbox && !keep.contains(t));
    Ok(out)
}

/// The topic is gone: forgets it where it was remembered.
async fn forget(o: &Orchestrator, topic: i64, place: &Place) -> Result<()> {
    match place {
        Place::Task(id) => {
            sqlx::query("update tasks set topic_id = null where id = $1 and topic_id = $2")
                .bind(id)
                .bind(topic)
                .execute(&o.db)
                .await?;
        }
        Place::Fyi(slug) => {
            sqlx::query("update projects set fyi_topic = null where slug = $1 and fyi_topic = $2")
                .bind(slug)
                .bind(topic)
                .execute(&o.db)
                .await?;
        }
        Place::Feed(source, channel) => {
            sqlx::query(
                "update feed_channels set topic_id = null
                  where source = $1 and channel_id = $2 and topic_id = $3",
            )
            .bind(source)
            .bind(channel)
            .bind(topic)
            .execute(&o.db)
            .await?;
        }
        Place::Standing(key) => {
            sqlx::query("delete from kv where key = $1")
                .bind(key)
                .execute(&o.db)
                .await?;
        }
    }
    Ok(())
}
