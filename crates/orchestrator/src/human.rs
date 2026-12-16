//! The human queue: everything waiting on the owner.
//!
//! Item kinds:
//! - `ask`: an agent's `ask_human` question. Answered by button or reply; the answer is
//!   delivered to the agent as a new message.
//! - `plan`, `question`, `permission`: Claude permission prompts (ExitPlanMode,
//!   AskUserQuestion, other tools). The agent's tool call is blocked until answered; the
//!   answer is sent back to the node as the tool result.
//! - `task_proposal`, `slack_reply`: suggestions from the brain, applied only on approval. A
//!   `slack_reply` may also come from an agent, into a conversation its task can read; it belongs
//!   to no task (so the task completing leaves it open) and names the task in its payload.
//! - `reply`: a reply the secretary drafted when the owner asked for one, shown in the Inbox.
//!   Send posts it through its source (once), a reply to the card replaces the text, Cancel
//!   drops it. Nothing is posted without Send.
//! - `admin_change`: a change to the fleet's configuration proposed by the brain (see
//!   `admin.rs`). It runs only when the owner approves, and the outcome goes back to the brain.

use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use chrono::Utc;
use fleet_proto::{Body, ToolResult};
use serde_json::{Value, json};

use crate::{
    chat::{Button, From, Keyboard, Notify, clip, esc},
    core::Orchestrator,
    model::{HumanItemRow, TaskRow, status},
    tasks,
};

pub struct NewItem<'a> {
    pub task: Option<&'a TaskRow>,
    pub project: Option<String>,
    pub agent_id: Option<String>,
    pub kind: &'static str,
    pub blocking: bool,
    pub payload: Value,
    pub node_id: Option<String>,
    pub call_id: Option<String>,
}

/// What a permission item shows people: its redacted copy of the call (`display`), or the call
/// itself for items made before there was one. Never what is sent back to Claude.
pub(crate) fn shown(p: &Value) -> &Value {
    if p["display"].is_null() {
        &p["input"]
    } else {
        &p["display"]
    }
}

/// The answers to an `AskUserQuestion`, as Claude takes them (`answers`: the question's own words
/// to one string), and the same in the words people are shown, for the item's outcome.
///
/// Each question is answered by options picked, by the owner's own words, or by both: a pick with
/// details. Claude's own form offers "Other" for an answer of one's own, and an answer that is not
/// one of the labels is how it reads that, so the details go in the same string after the labels
/// (`Label — details`), the one form every CLI release reads. A multi-select pick is the labels
/// joined with ", ", as Claude's own form sends it.
///
/// From the web each question comes keyed by its place in the list (the page has only the redacted
/// copy, whose words may differ), or by its own words, with `{"picked": [...], "text": ...}`, a
/// list of picks, or one string (a label, or an answer of one's own). The page picks an option by
/// its place, since two labels can read the same once redacted; a label is matched against the
/// real options and then the shown ones, so a pick of a redacted label still names the real
/// option. A single-select question takes one pick. Triage and Telegram answer a single question
/// with a choice or a text.
fn question_answers(
    qs: &[Value],
    shown_qs: &Value,
    ans: Answer,
) -> Result<(serde_json::Map<String, Value>, String)> {
    // Per question: its place, the options picked (by their place), and the owner's own words.
    let mut given: Vec<(usize, Vec<usize>, String)> = Vec::new();
    match ans {
        Answer::Questions(m) => {
            for (key, v) in m {
                let i = qs
                    .iter()
                    .position(|q| q["question"] == key.as_str())
                    .or_else(|| key.parse::<usize>().ok().filter(|i| *i < qs.len()))
                    .with_context(|| format!("there is no question {}", clip(&key, 60)))?;
                ensure!(
                    !given.iter().any(|(at, ..)| *at == i),
                    "{} is answered twice",
                    clip(&key, 60)
                );
                // An option by its place (what the page sends: two labels can read the same once
                // redacted), or by its label.
                let one = |x: &Value| -> Result<usize> {
                    match x {
                        Value::Number(n) => n
                            .as_u64()
                            .map(|j| j as usize)
                            .filter(|j| qs[i]["options"].get(*j).is_some())
                            .with_context(|| format!("there is no option {n}")),
                        Value::String(s) => option_of(qs, shown_qs, i, s)
                            .with_context(|| format!("there is no option {}", clip(s, 60))),
                        _ => bail!("an option is its place or its label"),
                    }
                };
                let many = |v: &Value| -> Result<Vec<usize>> {
                    match v {
                        Value::Array(a) => a.iter().map(one).collect(),
                        Value::Null => Ok(vec![]),
                        x => Ok(vec![one(x)?]),
                    }
                };
                let (picked, text) = match &v {
                    Value::Object(o) => (
                        many(o.get("picked").unwrap_or(&Value::Null))?,
                        o.get("text")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                    ),
                    Value::Array(_) => (many(&v)?, String::new()),
                    // One string: a label if it is one, else the owner's own answer.
                    Value::String(s) => match option_of(qs, shown_qs, i, s) {
                        Some(j) => (vec![j], String::new()),
                        None => (vec![], s.clone()),
                    },
                    _ => bail!("answer {} with options or words", clip(&key, 60)),
                };
                ensure!(
                    picked.len() <= 1 || qs[i]["multiSelect"] == true,
                    "{} takes one option",
                    clip(&key, 60)
                );
                given.push((i, picked, text));
            }
        }
        Answer::Choice(c) if qs.len() == 1 => {
            ensure!(qs[0]["options"].get(c).is_some(), "no such option");
            given.push((0, vec![c], String::new()));
        }
        Answer::Text(t) if qs.len() == 1 => given.push((0, vec![], t)),
        _ => bail!("answer the questions on the web page"),
    }
    let mut answers = serde_json::Map::new();
    let mut summary = Vec::new();
    for (i, picked, text) in given {
        let text = text.trim();
        let mut real = Vec::new();
        let mut seen = Vec::new();
        for j in picked {
            let real_label = qs[i]["options"][j]["label"].as_str().unwrap_or_default();
            real.push(real_label.to_owned());
            seen.push(
                shown_qs[i]["options"][j]["label"]
                    .as_str()
                    .unwrap_or(real_label)
                    .to_owned(),
            );
        }
        let compose = |labels: &[String]| match (labels.is_empty(), text.is_empty()) {
            (true, _) => text.to_owned(),
            (false, true) => labels.join(", "),
            (false, false) => format!("{} — {text}", labels.join(", ")),
        };
        let answer = compose(&real);
        if answer.is_empty() {
            // Left blank: not answered, rather than answered with nothing.
            continue;
        }
        answers.insert(
            qs[i]["question"].as_str().unwrap_or_default().to_owned(),
            Value::String(answer),
        );
        let question = shown_qs[i]["question"].as_str().unwrap_or("?");
        summary.push(format!("{}: {}", clip(question, 60), compose(&seen)));
    }
    if answers.is_empty() {
        bail!("pick an option or write an answer");
    }
    Ok((answers, summary.join("; ")))
}

/// The place of the option labelled `label` in question `i`: by its real label, else by the label
/// people were shown (redacted).
fn option_of(qs: &[Value], shown_qs: &Value, i: usize, label: &str) -> Option<usize> {
    let real = qs[i]["options"].as_array()?;
    real.iter().position(|o| o["label"] == label).or_else(|| {
        shown_qs[i]["options"]
            .as_array()?
            .iter()
            .position(|o| o["label"] == label)
    })
}

/// What the owner is shown of an item, with everything the page needs at the top level.
///
/// The kinds that come from a Claude tool call keep the call under `input`, and the owner's copy
/// of it (secret values redacted) under `display`; the kinds an agent or the orchestrator writes
/// for the owner are already written for them. So this flattens the first group and passes the
/// second through, and the page finds `question`, `questions`, `plan` or `summary` in the same
/// place whatever the kind.
pub(crate) fn owner_payload(row: &HumanItemRow) -> Value {
    let p = &row.payload.0;
    match row.kind.as_str() {
        "plan" | "question" | "permission" => {
            let mut v = shown(p).clone();
            // The tool's name lives beside the call, not inside it.
            match v.as_object_mut() {
                Some(obj) => {
                    obj.insert("tool_name".into(), p["tool_name"].clone());
                    // A feature owner's plan as it stored it (`features`): its project's secrets
                    // were taken out on the way in, as from every tool call's arguments. Only the
                    // orchestrator's: one an agent wrote into its own call is not shown as one.
                    obj.remove("feature_plan");
                    if p["feature_plan"].is_object() {
                        obj.insert("feature_plan".into(), p["feature_plan"].clone());
                    }
                    v
                }
                // Nothing to flatten (a call that is not an object). Still never `input`, which
                // is the raw call: `v` is the owner's copy whatever shape it has.
                None => json!({"tool_name": p["tool_name"], "input": v}),
            }
        }
        _ => p.clone(),
    }
}

pub async fn create(o: &Orchestrator, item: NewItem<'_>) -> Result<HumanItemRow> {
    create_with(o, item, true).await
}

/// [create], optionally without posting the item anywhere. Only for an item the orchestrator
/// answers itself at once (a plan under an `auto` plan gate, see `plan_gate`): the owner is not
/// asked, so a card asking them would be noise. Whoever passes `false` must [announce] the item
/// after all if they end up not answering it, so an open item is never one nobody can see.
pub(crate) async fn create_with(
    o: &Orchestrator,
    item: NewItem<'_>,
    announce_it: bool,
) -> Result<HumanItemRow> {
    let project = item
        .project
        .clone()
        .or_else(|| item.task.map(|t| t.project.clone()));
    // An agent's request goes to triage, which decides whether the owner is needed (`triage`);
    // not one the orchestrator answers at once (a plan under an `auto` gate).
    let to_triage =
        announce_it && crate::triage::routes(o, item.agent_id.as_deref(), item.kind).await;
    let row: HumanItemRow = sqlx::query_as(
        "insert into human_items (project, task_id, agent_id, kind, blocking, payload, node_id, call_id, route)
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9) returning *",
    )
    .bind(&project)
    .bind(item.task.map(|t| t.id.clone()))
    .bind(&item.agent_id)
    .bind(item.kind)
    .bind(item.blocking)
    .bind(&item.payload)
    .bind(&item.node_id)
    .bind(&item.call_id)
    .bind(to_triage.then_some("triage"))
    .fetch_one(&o.db)
    .await?;
    if to_triage {
        crate::triage::event(o, "item", Some(row.id), project.as_deref(), "").await;
    }
    // The agent now waits on the owner (or on triage, for them): "typing…" would say the
    // opposite. Either way they have something of the agent's to read, so their own message
    // counts as answered (`working`). Not for an item the orchestrator answers at once: the agent
    // carries straight on.
    if announce_it && let Some(task) = item.task {
        if item.blocking {
            o.stop_working(&task.id);
        } else {
            o.working.answered(&task.id);
        }
    }
    // Triage decides whether the owner sees it, and its fallback shows it if it does not.
    if announce_it
        && !to_triage
        && let Err(e) = announce(o, &row, item.task).await
    {
        tracing::warn!("announcing Q-{} failed: {e:#}", row.id);
    }
    if item.blocking
        && let Some(task) = item.task
        && matches!(
            item.kind,
            "ask" | "question" | "permission" | crate::questionnaire::KIND
        )
    {
        sqlx::query("update tasks set status = 'waiting', updated_at = now() where id = $1 and status = 'running'")
            .bind(&task.id)
            .execute(&o.db)
            .await?;
    }
    Ok(row)
}

/// Posts the item in its project's "needs you" (a reply draft in the Inbox).
pub(crate) async fn announce(
    o: &Orchestrator,
    row: &HumanItemRow,
    task: Option<&TaskRow>,
) -> Result<()> {
    announce_with(o, row, task, false).await
}

/// [`announce`], without a sound whatever the item: for a card the owner has seen before, posted
/// again (`switchover`).
pub(crate) async fn announce_quietly(
    o: &Orchestrator,
    row: &HumanItemRow,
    task: Option<&TaskRow>,
) -> Result<()> {
    announce_with(o, row, task, true).await
}

async fn announce_with(
    o: &Orchestrator,
    row: &HumanItemRow,
    task: Option<&TaskRow>,
    quiet: bool,
) -> Result<()> {
    let task_ref = task
        .map(|t| format!(" · <b>{}</b>", esc(&t.id)))
        .unwrap_or_default();
    let (html, keyboard) = card(row, &task_ref)?;
    // An agent's request can be snoozed or closed from its card (see `snooze`).
    let mut keyboard = keyboard;
    if crate::snooze::snoozable(row) {
        keyboard.push(crate::snooze::buttons(row));
    }
    // Plan and question pages need a magic link; replace the placeholder now that we have the id.
    let keyboard = with_links(o, row.id, keyboard).await?;
    // A reply draft answers the owner in the Inbox, where they asked for it; everything else is
    // in its project's "needs you" (the fleet's own project's, for what has none).
    let topic = if row.kind == "reply" {
        crate::topics::inbox(o).await?
    } else {
        tasks::needs_you(o, row.project.as_deref().unwrap_or(&o.cfg.brain_project)).await?
    };
    // What needs the owner sounds ("needs you"), and so does the draft they are waiting for;
    // an FYI item does not.
    let notify = if !quiet && (row.blocking || row.kind == "reply") {
        Notify::Sound
    } else {
        Notify::Silent
    };
    let msg = o
        .chat
        .send(
            From::Orchestrator,
            Some(topic),
            &html,
            keyboard,
            None,
            notify,
        )
        .await?;
    let state: String =
        sqlx::query_scalar("update human_items set tg_msg = $2 where id = $1 returning state")
            .bind(row.id)
            .bind(msg)
            .fetch_one(&o.db)
            .await?;
    settle_late_copy(o, row.id, msg, &state).await;
    Ok(())
}

/// What an item's card says and the buttons it carries (before the snooze row and the web
/// links): posted by [`announce`], and redrawn when the owner ticks an option of a pick-several
/// question ([`pick_button`]).
fn card(row: &HumanItemRow, task_ref: &str) -> Result<(String, Keyboard)> {
    let p = &row.payload.0;
    Ok(match row.kind.as_str() {
        "ask" => {
            let q = p["question"].as_str().unwrap_or_default();
            let options: Vec<&str> = p["options"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            // Pick several (`ask --multi`): each option a box to tick, then Submit.
            if is_multi_ask(row) {
                let picked = row.picked.clone().unwrap_or_default();
                let kb = crate::choices::tick_rows(
                    &options,
                    &picked,
                    |i| format!("h|{}|t{i}", row.id),
                    format!("h|{}|s", row.id),
                );
                return Ok((
                    format!(
                        "❓ <b>Q-{}</b>{task_ref}\n{}\n<i>Tick every one that applies, then Submit; or reply to this message in your own words.</i>",
                        row.id,
                        esc(q)
                    ),
                    kb,
                ));
            }
            let kb = options
                .iter()
                .enumerate()
                .map(|(i, opt)| vec![Button::callback(clip(opt, 60), format!("h|{}|{i}", row.id))])
                .collect();
            (
                format!(
                    "❓ <b>Q-{}</b>{task_ref}\n{}\n<i>Reply to this message to answer in your own words.</i>",
                    row.id,
                    esc(q)
                ),
                kb,
            )
        }
        crate::questionnaire::KIND => {
            crate::questionnaire::card(row, task_ref, link_placeholder(row.id))
        }
        crate::features::FEATURE_REPLAN => (
            format!(
                "🧭 <b>Q-{}</b>{task_ref} A revised plan for <b>{}</b>: {}\n<blockquote expandable>{}</blockquote>",
                row.id,
                esc(p["feature_plan"]["root"].as_str().unwrap_or_default()),
                esc(p["summary"]
                    .as_str()
                    .unwrap_or_default()
                    .lines()
                    .next()
                    .unwrap_or_default()),
                esc(&clip(p["why"].as_str().unwrap_or_default(), 1500))
            ),
            vec![
                vec![Button::url("Open the plan", link_placeholder(row.id))],
                vec![
                    Button::callback("Approve", format!("x|{}|y", row.id)),
                    Button::callback("Keep the old plan", format!("x|{}|n", row.id)),
                ],
            ],
        ),
        crate::refine::PROPOSAL => (
            format!(
                "🧩 <b>Q-{}</b>{task_ref} Its agent asks for a refinement board: to gather what the work needs with you before it goes on.\n<blockquote expandable>{}</blockquote>",
                row.id,
                esc(&clip(p["why"].as_str().unwrap_or_default(), 1500))
            ),
            vec![vec![
                Button::callback("Open the board", format!("x|{}|y", row.id)),
                Button::callback("Not now", format!("x|{}|n", row.id)),
            ]],
        ),
        "plan" => (
            format!("📋 <b>Q-{}</b>{task_ref}: plan ready for review.", row.id),
            vec![
                vec![Button::url("Open plan", link_placeholder(row.id))],
                vec![Button::callback(
                    "Approve as is",
                    format!("p|{}|ok", row.id),
                )],
            ],
        ),
        "question" => {
            // Buttons answer by option index, so the shown labels may be the redacted ones.
            let qs = shown(p)["questions"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let mut kb: Keyboard = vec![vec![Button::url(
                "Answer on the web",
                link_placeholder(row.id),
            )]];
            // A single multiple-choice question is ticked right in Telegram, then submitted.
            if is_multi_question(row) {
                let labels: Vec<&str> = qs[0]["options"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|o| o["label"].as_str().unwrap_or("?"))
                            .collect()
                    })
                    .unwrap_or_default();
                let picked = row.picked.clone().unwrap_or_default();
                kb.extend(crate::choices::tick_rows(
                    &labels,
                    &picked,
                    |i| format!("q|{}|t{i}", row.id),
                    format!("q|{}|s", row.id),
                ));
            }
            // A single single-choice question can be answered right in Telegram.
            if qs.len() == 1 && !qs[0]["multiSelect"].as_bool().unwrap_or(false) {
                for (i, opt) in qs[0]["options"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .iter()
                    .enumerate()
                    .take(6)
                {
                    kb.push(vec![Button::callback(
                        clip(opt["label"].as_str().unwrap_or("?"), 60),
                        format!("q|{}|{i}", row.id),
                    )]);
                }
            }
            let text: Vec<String> = qs
                .iter()
                .map(|q| format!("• {}", esc(q["question"].as_str().unwrap_or_default())))
                .collect();
            (
                format!("❓ <b>Q-{}</b>{task_ref}\n{}", row.id, text.join("\n")),
                kb,
            )
        }
        "permission" => {
            let tool = p["tool_name"].as_str().unwrap_or("?");
            let input = clip(&shown(p).to_string(), 600);
            (
                format!(
                    "🔐 <b>Q-{}</b>{task_ref} wants to use <code>{}</code>\n<pre>{}</pre>",
                    row.id,
                    esc(tool),
                    esc(&input)
                ),
                vec![vec![
                    Button::callback("Allow", format!("a|{}|y", row.id)),
                    Button::callback("Deny", format!("a|{}|n", row.id)),
                ]],
            )
        }
        "task_proposal" => (
            format!(
                "💡 <b>Q-{}</b> Proposed task for <b>{}</b>: {}\n<blockquote expandable>{}</blockquote>{}",
                row.id,
                esc(p["project"].as_str().unwrap_or_default()),
                esc(p["title"].as_str().unwrap_or_default()),
                esc(&clip(p["brief"].as_str().unwrap_or_default(), 2500)),
                p["source"]
                    .as_str()
                    .map(|s| format!("\nSource: {}", esc(s)))
                    .unwrap_or_default()
            ),
            vec![vec![
                Button::callback("Create task", format!("x|{}|y", row.id)),
                Button::callback("Dismiss", format!("x|{}|n", row.id)),
            ]],
        ),
        crate::features::FEATURE_PROPOSAL => (
            format!(
                "🧭 <b>Q-{}</b> Run <b>{}</b> as a feature in <b>{}</b>: {}\nA feature owner plans its tickets and runs them once you approve its plan.{}",
                row.id,
                esc(p["key"].as_str().unwrap_or_default()),
                esc(p["project"].as_str().unwrap_or_default()),
                esc(p["title"].as_str().unwrap_or_default()),
                p["why"]
                    .as_str()
                    .filter(|w| !w.is_empty())
                    .map(|w| format!(
                        "\n<blockquote expandable>{}</blockquote>",
                        esc(&clip(w, 1500))
                    ))
                    .unwrap_or_default()
            ),
            vec![vec![
                Button::callback("Start feature owner", format!("x|{}|y", row.id)),
                Button::callback("Dismiss", format!("x|{}|n", row.id)),
            ]],
        ),
        "slack_reply" => (
            format!(
                "✉️ <b>Q-{}</b> Proposed Slack reply (sent <b>as you</b>) in <code>{}</code>{}:\n<blockquote>{}</blockquote>{}",
                row.id,
                // The conversation's name when the proposer resolved one (a direct message reads
                // as the person), else its id.
                esc(p["destination"]
                    .as_str()
                    .or(p["channel_id"].as_str())
                    .unwrap_or_default()),
                // An agent's proposal says whose and for which task; the brain's says nothing.
                match (p["proposed_by"].as_str(), p["task"].as_str()) {
                    (Some(who), Some(task)) =>
                        format!(", by {} for <b>{}</b>", esc(who), esc(task)),
                    _ => String::new(),
                },
                esc(p["text"].as_str().unwrap_or_default()),
                p["context"]
                    .as_str()
                    .map(|c| format!("\n<i>{}</i>", esc(&clip(c, 500))))
                    .unwrap_or_default()
            ),
            vec![vec![
                Button::callback("Send", format!("x|{}|y", row.id)),
                Button::callback("Dismiss", format!("x|{}|n", row.id)),
            ]],
        ),
        "reply" => reply_card(row),
        crate::sessions::SESSION_JOIN => crate::sessions::card(row),
        crate::sessions::SESSION_ACTION => crate::sessions::action_card(row),
        crate::deliverables::DELIVERABLE => deliverable_card(row),
        crate::policy::PROPOSAL => crate::policy::card(row),
        // The roadmap's old sprint plan card, from before it planned by days: history now.
        "sprint_plan" => (
            format!(
                "🗺 <b>Q-{}</b> An old sprint plan, no longer used: tickets are planned on the roadmap page now.",
                row.id
            ),
            vec![vec![Button::url(
                "Open on the web",
                link_placeholder(row.id),
            )]],
        ),
        "admin_change" => (
            format!(
                "🛠 <b>Q-{}</b> {} asks to change the fleet:\n<b>{}</b>{}\n<i>Tap a button, or reply yes / no. Any other reply rejects it, with your words as the reason.</i>",
                row.id,
                // An agent may propose a ticket of its own project (`admin::propose_for_task`).
                match (p["proposed_by"].as_str(), p["task"].as_str()) {
                    (Some(who), Some(task)) => format!("{} (for <b>{}</b>)", esc(who), esc(task)),
                    _ => "The orchestrator".to_owned(),
                },
                esc(p["summary"].as_str().unwrap_or_default()),
                // The summary is ours; the note is the proposer's own words, so it is labelled.
                p["note"]
                    .as_str()
                    .map(|n| format!(
                        "\n<i>{}'s note (its own words):</i> {}",
                        if p["proposed_by"].is_string() {
                            "The agent"
                        } else {
                            "Orchestrator"
                        },
                        esc(&clip(n, 500))
                    ))
                    .unwrap_or_default()
            ),
            vec![vec![
                Button::callback("Approve", format!("x|{}|y", row.id)),
                Button::callback("Reject", format!("x|{}|n", row.id)),
            ]],
        ),
        other => bail!("unknown item kind {other}"),
    })
}

/// The most options a card offers as boxes to tick: more do not fit a phone's screen, and the web
/// takes the rest.
const MAX_TICKS: usize = 8;

/// An agent's pick-several question (`ask --multi`) with options to tick.
fn is_multi_ask(row: &HumanItemRow) -> bool {
    let p = &row.payload.0;
    row.kind == "ask"
        && p["multi"] == true
        && p["options"]
            .as_array()
            .is_some_and(|a| (2..=MAX_TICKS).contains(&a.len()))
}

/// One `AskUserQuestion` that takes several options, few enough to tick in Telegram. Several
/// questions on one card are answered on the web.
fn is_multi_question(row: &HumanItemRow) -> bool {
    let qs = &shown(&row.payload.0)["questions"];
    row.kind == "question"
        && qs.as_array().is_some_and(|a| a.len() == 1)
        && qs[0]["multiSelect"] == true
        && qs[0]["options"]
            .as_array()
            .is_some_and(|a| (1..=MAX_TICKS).contains(&a.len()))
}

/// How many options a pick-several card offers.
fn tick_count(row: &HumanItemRow) -> usize {
    let options = if row.kind == "ask" {
        &row.payload.0["options"]
    } else {
        &shown(&row.payload.0)["questions"][0]["options"]
    };
    options.as_array().map_or(0, Vec::len)
}

/// A card's whole keyboard as it is posted: its own buttons, the snooze row, the web links.
async fn card_keyboard(o: &Orchestrator, row: &HumanItemRow) -> Result<Keyboard> {
    let (_, mut kb) = card(row, "")?;
    if crate::snooze::snoozable(row) {
        kb.push(crate::snooze::buttons(row));
    }
    with_links(o, row.id, kb).await
}

/// A tick or a Submit on a pick-several card: `h|<id>|t<n>` and `h|<id>|s` for an agent's `ask`,
/// the same with `q|` for an `AskUserQuestion`. A one-tap answer (`h|<id>|<n>`) is not one.
pub fn is_pick_button(data: &str) -> bool {
    let mut parts = data.splitn(3, '|');
    matches!(parts.next(), Some("h" | "q"))
        && parts.next().is_some_and(|id| id.parse::<i64>().is_ok())
        && parts.next().is_some_and(|c| {
            c == "s"
                || c.strip_prefix('t')
                    .is_some_and(|n| n.parse::<usize>().is_ok())
        })
}

/// The owner's tick or Submit on a pick-several card. A tick (or an untick) is kept on the item,
/// in one statement so that two quick taps never lose one another, and redraws the buttons of the
/// message pressed; Submit answers the item with what is ticked, as the web would.
pub async fn pick_button(o: &Arc<Orchestrator>, data: &str, msg: Option<i64>) -> Result<String> {
    let mut parts = data.splitn(3, '|');
    parts.next();
    let id: i64 = parts
        .next()
        .unwrap_or_default()
        .parse()
        .context("bad button")?;
    let action = parts.next().unwrap_or_default();
    let row = item(o, id).await?;
    ensure!(
        is_multi_ask(&row) || is_multi_question(&row),
        "Q-{id} is not answered by ticking"
    );
    // Submit goes to `answer` whatever the item's state: one its agent closed itself meanwhile
    // still passes the owner's picks on (`late_answer`), and any other says it is done already.
    if action != "s" && row.state != "open" {
        return Ok(format!("Q-{id} is already {}", row.state));
    }
    if action == "s" {
        let mut picked: Vec<usize> = row
            .picked
            .clone()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|i| usize::try_from(i).ok())
            .collect();
        picked.sort_unstable();
        picked.dedup();
        ensure!(
            !picked.is_empty(),
            "Tick at least one first, or reply to the message in your own words."
        );
        let ans = if row.kind == "ask" {
            Answer::Picks(picked)
        } else {
            let mut m = serde_json::Map::new();
            m.insert("0".into(), json!(picked));
            Answer::Questions(m)
        };
        return answer(o, id, ans, By::Owner).await;
    }
    let n: i32 = action
        .strip_prefix('t')
        .and_then(|n| n.parse().ok())
        .context("bad button")?;
    ensure!(
        usize::try_from(n).is_ok_and(|n| n < tick_count(&row)),
        "no such option"
    );
    let row: Option<HumanItemRow> = sqlx::query_as(
        "update human_items
            set picked = case when $2 = any(coalesce(picked, '{}'))
                              then array_remove(picked, $2)
                              else array_append(coalesce(picked, '{}'), $2) end
          where id = $1 and state = 'open' returning *",
    )
    .bind(id)
    .bind(n)
    .fetch_optional(&o.db)
    .await?;
    let Some(row) = row else {
        return Ok(format!("Q-{id} was answered meanwhile"));
    };
    // The tick is kept whatever Telegram says: a redraw that fails only leaves the boxes behind,
    // and Submit reads the ticks from the item.
    if let Some(m) = msg {
        let redrawn = match card_keyboard(o, &row).await {
            Ok(kb) => o.chat.edit_keyboard(From::Orchestrator, m, kb).await,
            Err(e) => Err(e),
        };
        if let Err(e) = redrawn {
            tracing::warn!("redrawing Q-{id}'s boxes failed: {e:#}");
        }
        // Answered while the boxes were being redrawn (on the web, or closed by its agent): the
        // retired copy must not get its buttons back from this redraw.
        if item(o, id).await.is_ok_and(|r| r.state != "open") {
            let _ = o.chat.edit_keyboard(From::Orchestrator, m, vec![]).await;
        }
    }
    let on = row.picked.as_deref().unwrap_or_default().contains(&n);
    Ok(if on { "Ticked" } else { "Unticked" }.into())
}

/// The most characters of a handed-over text a card shows; the rest is on the web, with Copy.
const SHOWN_ON_CARD: usize = 3000;

/// A deliverable's card (`deliverables`): what it is, who handed it over for which task, the
/// text itself (or the attachment it is), and Done / Not needed. Everything but our own words is
/// an agent's, escaped.
fn deliverable_card(row: &HumanItemRow) -> (String, Keyboard) {
    let p = &row.payload.0;
    let s = |k: &str| p[k].as_str().unwrap_or_default();
    let by = match (p["proposed_by"].as_str(), p["task"].as_str()) {
        (Some(who), Some(task)) => format!(", from {} for <b>{}</b>", esc(who), esc(task)),
        _ => String::new(),
    };
    let body = match p["attachment"].as_i64() {
        Some(a) => format!("\nAttached to the task as A-{a}."),
        None => {
            // Clipped before escaping, counting characters, so neither an entity nor a letter is
            // cut; the whole text is on the web page, with Copy.
            let text = s("text");
            let shown = if text.chars().count() <= SHOWN_ON_CARD {
                esc(text)
            } else {
                format!(
                    "{}\n<i>(cut here: the whole text is on the web)</i>",
                    esc(&clip(text, SHOWN_ON_CARD))
                )
            };
            format!("\n<blockquote expandable>{shown}</blockquote>")
        }
    };
    let kb: Keyboard = vec![
        vec![
            Button::callback("Done", format!("x|{}|y", row.id)),
            Button::callback("Not needed", format!("x|{}|n", row.id)),
        ],
        vec![Button::url("Open on the web", link_placeholder(row.id))],
    ];
    (
        format!(
            "📦 <b>Q-{}</b> For you{by}: <b>{}</b>{body}",
            row.id,
            esc(s("title"))
        ),
        kb,
    )
}

/// A reply draft's card: where it goes (sent as the owner), what it answers, the text, and Send /
/// Edit / Cancel. Everything in it but the text the owner approves is third-party or the
/// secretary's, and all of it is escaped.
fn reply_card(row: &HumanItemRow) -> (String, Keyboard) {
    let p = &row.payload.0;
    // Escaped first, then clipped: a clip of raw text can expand past Telegram's 4096-character
    // limit after escaping (`'` and `&` both grow 5x), but clipping the already-escaped string
    // cannot, whatever the source text contains. The stored payload (sent on Send, and shown in
    // full on the web page) is never touched here, only what the card displays.
    let s = |k: &str, max: usize| clip(&esc(p[k].as_str().unwrap_or_default()), max);
    let place = if p["thread_id"].is_string() {
        "in the thread of"
    } else {
        "answering"
    };
    (
        format!(
            "✉️ <b>Q-{}</b> Reply draft, sent <b>as you</b> to <b>{}</b>\n<i>{place} {}:</i> {}\n<blockquote>{}</blockquote>\n<i>Reply to this message with new text to replace the draft.</i>",
            row.id,
            s("destination", 150),
            s("in_reply_to", 150),
            s("quote", 400),
            s("text", 3000),
        ),
        vec![vec![
            Button::callback("📤 Send", format!("x|{}|y", row.id)),
            Button::callback("✏️ Edit", format!("e|{}|", row.id)),
            Button::callback("✖️ Cancel", format!("x|{}|n", row.id)),
        ]],
    )
}

/// The owner replied to an open reply draft's card with new text: it replaces the draft as
/// written, and the card shows it. The draft stays open for Send.
async fn edit_reply(o: &Orchestrator, id: i64, text: &str) -> Result<String> {
    let text = text.trim();
    anyhow::ensure!(!text.is_empty(), "the new text is empty");
    let row: Option<HumanItemRow> = sqlx::query_as(
        "update human_items set payload = jsonb_set(payload, '{text}', to_jsonb($2::text))
         where id = $1 and kind = 'reply' and state = 'open' returning *",
    )
    .bind(id)
    .bind(text)
    .fetch_optional(&o.db)
    .await?;
    let Some(row) = row else {
        return Ok(format!("Q-{id} is no longer open"));
    };
    let (html, kb) = reply_card(&row);
    if let Some(msg) = row.tg_msg {
        o.chat.edit(From::Orchestrator, msg, &html, kb).await?;
    }
    o.audit("owner", "reply.edit", json!({"item": id})).await;
    Ok(format!("Q-{id}: draft replaced; tap Send to post it"))
}

/// A copy recorded after its item was already answered or cancelled (the owner was quick, or
/// the run ended meanwhile) missed the update of all copies: it gets the outcome here.
async fn settle_late_copy(o: &Orchestrator, id: i64, msg: i64, state: &str) {
    if state == "open" {
        return;
    }
    let html = format!("<b>Q-{id}</b> is {}.", esc(state));
    if let Err(e) = o.chat.edit(From::Orchestrator, msg, &html, vec![]).await {
        tracing::debug!("updating a late copy of Q-{id} failed: {e:#}");
    }
}

const LINK_PLACEHOLDER: &str = "about:fleet-item-";

fn link_placeholder(id: i64) -> String {
    format!("{LINK_PLACEHOLDER}{id}")
}

async fn with_links(o: &Orchestrator, id: i64, kb: Keyboard) -> Result<Keyboard> {
    let mut out = kb;
    for row in &mut out {
        for b in row.iter_mut() {
            if b.url
                .as_deref()
                .is_some_and(|u| u.starts_with(LINK_PLACEHOLDER))
            {
                b.url = Some(crate::web::magic_link(o, &format!("/items/{id}")).await?);
            }
        }
    }
    Ok(out)
}

pub async fn item(o: &Orchestrator, id: i64) -> Result<HumanItemRow> {
    sqlx::query_as("select * from human_items where id = $1")
        .bind(id)
        .fetch_optional(&o.db)
        .await?
        .with_context(|| format!("no item Q-{id}"))
}

/// How the owner answered.
pub enum Answer {
    /// Picked option `n` (ask / single question) or typed text.
    Choice(usize),
    Text(String),
    /// Several options of a pick-several `ask` (`ask --multi`), by their place.
    Picks(Vec<usize>),
    /// Plan approved, optionally with answers to pending questions.
    Approve,
    /// Plan rejected with feedback for the agent.
    Revise(String),
    /// Answers to AskUserQuestion: question text -> answer.
    Questions(serde_json::Map<String, Value>),
    /// A questionnaire's answers, one per question in order (see `questionnaire`).
    Form(Vec<crate::questionnaire::FormAnswer>),
    Allow,
    Deny,
    Accept,
    Dismiss,
    /// The owner closed an agent's question or permission as not needed (`snooze`): the agent
    /// goes on without it. Only the owner's.
    NotNeeded,
}

/// Who answers an item: the owner, or one of the fleet's own approvers acting on something the
/// owner set up. Which one decides what it may answer (`check_actor`, inside [`answer`], so no
/// caller can get it wrong), and it is kept with the answer (`answer.by`) and in the audit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum By {
    /// The owner: a button, a reply, the web.
    Owner,
    /// A plan gate the owner set to `auto` (`plan_gate`).
    PlanGate,
    /// One of the owner's habits (`habits`), by id.
    Habit(i64),
    /// The triage session (`triage`), on the owner's standing orders, saying why.
    Triage { reason: String },
}

impl By {
    /// How `answer.by` records it.
    pub fn tag(&self) -> String {
        match self {
            By::Owner => "owner".into(),
            By::PlanGate => "plan_gate".into(),
            By::Habit(id) => format!("habit:{id}"),
            By::Triage { .. } => "triage".into(),
        }
    }

    /// Who the audit names.
    pub fn actor(&self) -> String {
        match self {
            By::Owner => "owner".into(),
            By::PlanGate => "owner (via plan gate)".into(),
            By::Habit(id) => format!("owner (via habit {id})"),
            By::Triage { .. } => "owner (via triage)".into(),
        }
    }

    /// Who an agent is told answered it.
    fn who(&self) -> &'static str {
        match self {
            By::Triage { .. } => "the orchestrator's triage, on the owner's standing orders",
            _ => "the human",
        }
    }
}

/// `the human` as the start of a sentence.
fn capitalised(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// What only the owner may decide, whoever else could answer the item: speaking in their name
/// in a conversation, access and money, and anything the owner is handed to act on. Why, when
/// it is so. The code's limit, whatever the triage session's standing orders say.
pub(crate) fn owner_only(row: &HumanItemRow, ans: &Answer) -> Option<&'static str> {
    match (row.kind.as_str(), ans) {
        ("slack_reply" | "reply", Answer::Accept) => Some("a reply is sent in the owner's name"),
        ("admin_change", ans) if !matches!(ans, Answer::Dismiss | Answer::Deny) => {
            Some("a change to the fleet's setup is the owner's")
        }
        (
            "task_proposal"
            | "sprint_plan"
            | "retro_proposal"
            | "policy_proposal"
            | crate::features::FEATURE_PROPOSAL
            | crate::refine::PROPOSAL,
            Answer::Accept,
        ) => Some("starting work or changing standing orders is the owner's"),
        // A joined session reads the fleet and works in the owner's name: only the owner lets
        // one in, and only the owner lets one reach beyond its own task (see `sessions`).
        (crate::sessions::SESSION_JOIN, _) => {
            Some("letting a session join the fleet is the owner's")
        }
        (crate::sessions::SESSION_ACTION, _) => {
            Some("what a joined session does to other work is the owner's to allow")
        }
        // A feature's plan decides what a feature owner starts and whose plans it approves from
        // then on (see `features`): the owner's alone, whatever a gate or a habit would do.
        ("plan", Answer::Approve) if row.payload.0["feature_plan"].is_object() => {
            Some("a feature's plan is the owner's")
        }
        (crate::features::FEATURE_REPLAN, _) => Some("a feature's plan is the owner's"),
        (crate::deliverables::DELIVERABLE, _) => Some("a deliverable is handed to the owner"),
        // What a piece of work is to be: the owner's decisions, each recorded as one.
        (crate::questionnaire::KIND, _) => {
            Some("a questionnaire's answers are the owner's decisions")
        }
        ("permission", Answer::Allow) if permission_needs_owner(&row.payload.0) => {
            Some("it touches credentials or secrets")
        }
        _ => None,
    }
}

/// Whether a tool permission reaches what only the owner may open: credentials, keys, secrets,
/// a login. Read off the call as text, so it errs towards asking.
fn permission_needs_owner(payload: &Value) -> bool {
    const MARKS: [&str; 16] = [
        ".env",
        ".ssh",
        "id_rsa",
        "id_ed25519",
        "credential",
        "secret",
        "token",
        "password",
        "passwd",
        "private key",
        "auth login",
        "auth token",
        "kubeconfig",
        ".aws",
        ".netrc",
        "keychain",
    ];
    let call = format!("{} {}", payload["tool_name"], shown(payload)).to_lowercase();
    MARKS.iter().any(|m| call.contains(m))
}

/// Refuses an answer `by` may not give, before anything is claimed. The owner answers anything;
/// a plan gate and a habit approve plans and nothing else; triage answers only what was routed
/// to it, never what only the owner may decide, and always says why.
fn check_actor(row: &HumanItemRow, ans: &Answer, by: &By) -> Result<()> {
    // Closing as not needed is the owner's alone: it decides the agent goes on without them.
    if matches!(ans, Answer::NotNeeded) && *by != By::Owner {
        bail!("only the owner may close Q-{} as not needed", row.id);
    }
    match by {
        By::Owner => Ok(()),
        By::PlanGate | By::Habit(_) => {
            anyhow::ensure!(
                row.kind == "plan" && matches!(ans, Answer::Approve),
                "{} may only approve a plan, not answer Q-{} ({})",
                by.actor(),
                row.id,
                row.kind
            );
            if let Some(why) = owner_only(row, ans) {
                bail!("only the owner may answer Q-{} that way: {why}", row.id);
            }
            Ok(())
        }
        By::Triage { reason } => {
            anyhow::ensure!(
                row.route.as_deref() == Some("triage"),
                "Q-{} was not given to triage: it is the owner's",
                row.id
            );
            anyhow::ensure!(
                row.carded_at.is_none(),
                "Q-{} is with the owner now",
                row.id
            );
            anyhow::ensure!(!reason.trim().is_empty(), "say why (a reason)");
            if let Some(why) = owner_only(row, ans) {
                bail!("only the owner may answer Q-{} that way: {why}", row.id);
            }
            // A plan that itself says it needs someone (an open question, a blocker) is the
            // owner's, as it is for a habit.
            if row.kind == "plan"
                && matches!(ans, Answer::Approve)
                && let Some(stop) = row.payload.0["input"]["plan"]
                    .as_str()
                    .and_then(crate::habits::stopper)
            {
                bail!(
                    "Q-{}'s plan says \"{stop}\": that is the owner's to decide",
                    row.id
                );
            }
            Ok(())
        }
    }
}

/// Applies an answer. Returns a short confirmation for the UI.
pub async fn answer(o: &Arc<Orchestrator>, id: i64, ans: Answer, by: By) -> Result<String> {
    let current = item(o, id).await?;
    check_actor(&current, &ans, &by)?;
    // Text for a reply draft is its new wording, not a decision: the draft stays open.
    if let Answer::Text(t) = &ans
        && current.kind == "reply"
    {
        return edit_reply(o, id, t).await;
    }
    let by_triage = matches!(by, By::Triage { .. });
    // Triage never wakes a task that is over: its answer would start the task again, against
    // the owner's stop (or after its work was done). It passes such an item instead.
    if by_triage {
        let task_id = current.task_id.as_deref().or(current.about_task.as_deref());
        if let Some(t) = match task_id {
            Some(t) => o.task(t).await?,
            None => None,
        } && crate::triage::finished(&t)
        {
            bail!(
                "Q-{id}'s task is {}: pass it to the owner instead",
                t.status
            );
        }
    }
    // Claim the item atomically so a double click or a web+Telegram race answers once. Triage
    // only while the owner has not been shown it: once it is in front of them, it is theirs.
    let claimed: Option<HumanItemRow> = sqlx::query_as(
        "update human_items set state = 'answered', answered_at = now()
          where id = $1 and state = 'open' and (not $2 or carded_at is null) returning *",
    )
    .bind(id)
    .bind(by_triage)
    .fetch_optional(&o.db)
    .await?;
    let Some(row) = claimed else {
        let row = item(o, id).await?;
        if by_triage && row.state == "open" {
            bail!("Q-{id} is with the owner now");
        }
        // A questionnaire answered meanwhile (Accept all recommended from Telegram, another
        // tab): the answers sent now are not recorded, and the page must say so, not "sent".
        if matches!(ans, Answer::Form(_)) {
            bail!(
                "Q-{id} is already {}: these answers were not recorded. Reload to see what was",
                row.state
            );
        }
        // The agent closed its own question (`close_own_question`) while the owner was writing
        // their answer: it may say something else than what the agent took as settled ("no, use
        // the VPN"), so it still goes to the agent rather than nowhere. Only the owner's: anyone
        // else's late words would reach the agent as theirs.
        if by == By::Owner
            && let Some(said) = late_answer(&row, &ans)
        {
            let task = o
                .task(row.task_id.as_deref().context("question has no task")?)
                .await?
                .context("task gone")?;
            tasks::deliver(
                o,
                &task,
                format!(
                    "[Late answer to Q-{id} from the human, after you closed it] {said}\n\
                     It may change what you concluded: read it before going on."
                ),
            )
            .await?;
            o.audit(
                "owner",
                "item.late_answer",
                json!({"item": id, "answer": clip(&said, 200)}),
            )
            .await;
            return Ok(format!(
                "Q-{id} was already closed by its agent; your answer was passed on to it anyway."
            ));
        }
        return Ok(format!("Q-{id} is already {}", row.state));
    };
    let result = apply(o, &row, ans, &by).await;
    match &result {
        Ok((summary, stored)) => {
            // Who answered goes with the answer, so every view can say so.
            let mut stored = stored.clone();
            if let Some(m) = stored.as_object_mut() {
                m.insert("by".into(), json!(by.tag()));
                // Triage says why, and the owner reads it beside what it decided.
                if let By::Triage { reason } = &by {
                    m.insert("reason".into(), json!(clip(reason, 500)));
                }
            }
            sqlx::query(
                "update human_items set answer = coalesce(answer, '{}'::jsonb) || $2 where id = $1",
            )
            .bind(id)
            .bind(&stored)
            .execute(&o.db)
            .await?;
            // Every copy now shows the outcome, wherever it was answered.
            retire_copies(o, vec![row.clone()], &format!("answered: {summary}"));
            if let Some(task_id) = &row.task_id {
                // Still waiting if another blocking question of the task is open.
                sqlx::query(
                    "update tasks set status = 'running', updated_at = now() where id = $1 and status = 'waiting'
                     and not exists (select 1 from human_items where task_id = $1 and state = 'open' and blocking)",
                )
                .bind(task_id)
                    .execute(&o.db)
                    .await?;
            }
            o.audit(
                &by.actor(),
                "item.answer",
                json!({"item": id, "kind": row.kind, "answer": summary}),
            )
            .await;
        }
        Err(_) => {
            // Re-open so the owner can try again.
            sqlx::query("update human_items set state = 'open', answered_at = null where id = $1")
                .bind(id)
                .execute(&o.db)
                .await?;
        }
    }
    result.map(|(s, _)| format!("Q-{id}: {s}"))
}

async fn apply(
    o: &Arc<Orchestrator>,
    row: &HumanItemRow,
    ans: Answer,
    by: &By,
) -> Result<(String, Value)> {
    let p = &row.payload.0;
    match (row.kind.as_str(), ans) {
        // Closed as not needed (`snooze`): the agent hears so, and goes on without it.
        ("ask", Answer::NotNeeded) => {
            let task = o
                .task(row.task_id.as_deref().context("question has no task")?)
                .await?
                .context("task gone")?;
            tasks::deliver(
                o,
                &task,
                format!(
                    "[Answer to Q-{} from the human] Not needed: they closed this question. Go on \
                     without it.",
                    row.id
                ),
            )
            .await?;
            Ok((
                "not needed".into(),
                json!({"not_needed": true, "text": "Not needed (closed by the owner)"}),
            ))
        }
        ("question", Answer::NotNeeded) => {
            reply_permission(
                o,
                row,
                json!({"behavior": "deny", "message": "The human closed these questions as not needed. Go on without them."}),
            )?;
            Ok((
                "not needed".into(),
                json!({"not_needed": true, "text": "Not needed (closed by the owner)"}),
            ))
        }
        ("permission", Answer::NotNeeded) => {
            reply_permission(
                o,
                row,
                json!({"behavior": "deny", "message": "The human closed this request as not needed. Go on without it, another way."}),
            )?;
            Ok((
                "not needed (denied)".into(),
                json!({"allow": false, "not_needed": true}),
            ))
        }
        // Closed as not needed: its agent goes on without the answers.
        (crate::questionnaire::KIND, Answer::NotNeeded) => {
            let task = o
                .task(
                    row.task_id
                        .as_deref()
                        .context("questionnaire has no task")?,
                )
                .await?
                .context("task gone")?;
            tasks::deliver(
                o,
                &task,
                format!(
                    "[Answer to Q-{} from the human] Not needed: they closed this questionnaire. \
                     Go on without it.",
                    row.id
                ),
            )
            .await?;
            Ok((
                "not needed".into(),
                json!({"not_needed": true, "text": "Not needed (closed by the owner)"}),
            ))
        }
        (crate::questionnaire::KIND, Answer::Form(form)) => {
            crate::questionnaire::apply(o, row, form, by).await
        }
        (crate::questionnaire::KIND, _) => {
            bail!("Q-{} is a questionnaire: answer it on the web", row.id)
        }
        (crate::features::FEATURE_REPLAN, Answer::Accept) => {
            crate::features::answer_replan(o, row, true).await
        }
        (crate::features::FEATURE_REPLAN, Answer::Dismiss) => {
            crate::features::answer_replan(o, row, false).await
        }
        (crate::refine::PROPOSAL, Answer::Accept) => {
            crate::refine::answer_proposal(o, row, true).await
        }
        (crate::refine::PROPOSAL, Answer::Dismiss) => {
            crate::refine::answer_proposal(o, row, false).await
        }
        ("ask", ans) => {
            let text = match ans {
                Answer::Choice(i) => p["options"][i]
                    .as_str()
                    .context("no such option")?
                    .to_owned(),
                Answer::Text(t) => t,
                // Only a question that asked for several takes several.
                Answer::Picks(picks) => {
                    ensure!(
                        p["multi"] == true || picks.len() == 1,
                        "Q-{} takes one option",
                        row.id
                    );
                    picks_text(p, &picks)?
                }
                _ => bail!("answer Q-{} with an option or text", row.id),
            };
            let task = o
                .task(row.task_id.as_deref().context("question has no task")?)
                .await?
                .context("task gone")?;
            tasks::deliver(
                o,
                &task,
                format!("[Answer to Q-{} from {}] {text}", row.id, by.who()),
            )
            .await?;
            Ok((text.clone(), json!({"text": text})))
        }
        ("plan", Answer::Approve) => {
            // A feature owner's plan becomes its feature's (members, what waits on what), as
            // approved, before the session hears it: what it may do next is read from there. Only
            // the plan of its current session: a stale card's plan would make the feature active
            // while the session that is planning now is never approved.
            if p["feature_plan"].is_object() {
                let current: bool = sqlx::query_scalar(
                    "select exists(select 1 from tasks where id = $1
                                     and (dispatched_at is null or dispatched_at <= $2))",
                )
                .bind(row.task_id.as_deref().unwrap_or_default())
                .bind(row.created_at)
                .fetch_one(&o.db)
                .await?;
                if !current {
                    reply_permission(
                        o,
                        row,
                        json!({"behavior": "deny", "message": "A newer session plans now; present your plan again."}),
                    )?;
                    return Ok((
                        "not applied: the feature owner plans again in a newer session; approve its newer plan".into(),
                        json!({"approved": false, "stale": true}),
                    ));
                }
                crate::features::apply_plan(o, row).await?;
            }
            if let Some(t) = &row.task_id {
                // Approved: from now on a resumed run of this round continues in auto mode. Only
                // a plan of the task's current run closes its round: a stale card of a lost run
                // (still open when a newer run started planning) must not approve the newer plan
                // nobody has read, nor mark the task running while it still plans.
                //
                // Recorded before the agent hears it: what the agent may do outside the fleet
                // waits on this (`tools::handle`), and its first call after the approval can
                // arrive before a later write.
                sqlx::query(
                    "update tasks set status = 'running', plan_approved = true, updated_at = now()
                      where id = $1 and (dispatched_at is null or dispatched_at <= $2)",
                )
                .bind(t)
                .bind(row.created_at)
                .execute(&o.db)
                .await?;
            }
            reply_permission(
                o,
                row,
                json!({"behavior": "allow", "updatedInput": p["input"]}),
            )?;
            Ok(("plan approved".into(), json!({"approved": true})))
        }
        ("plan", Answer::Revise(feedback)) | ("plan", Answer::Text(feedback)) => {
            let message = format!(
                "{} asked for changes to the plan. Revise it and present it again with ExitPlanMode.\n\nFeedback:\n{feedback}",
                capitalised(by.who())
            );
            reply_permission(o, row, json!({"behavior": "deny", "message": message}))?;
            Ok((
                format!("changes requested: {feedback}"),
                json!({"approved": false, "feedback": feedback}),
            ))
        }
        ("question", ans) => {
            let qs = p["input"]["questions"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            // Claude gets the answers keyed by its own words; people see the redacted copy: each
            // question, and each chosen option, as `shown` has it (the owner's own words as is).
            let shown_qs = shown(p)["questions"].clone();
            let (answers, summary) = question_answers(&qs, &shown_qs, ans)?;
            let mut updated = p["input"].clone();
            updated["answers"] = Value::Object(answers.clone());
            reply_permission(
                o,
                row,
                json!({"behavior": "allow", "updatedInput": updated}),
            )?;
            Ok((summary, Value::Object(answers)))
        }
        ("permission", Answer::Allow) => {
            reply_permission(
                o,
                row,
                json!({"behavior": "allow", "updatedInput": p["input"]}),
            )?;
            Ok(("allowed".into(), json!({"allow": true})))
        }
        ("permission", Answer::Deny) => {
            reply_permission(
                o,
                row,
                json!({"behavior": "deny", "message": format!("{} denied this action. Find another way or ask with ask_human.", capitalised(by.who()))}),
            )?;
            Ok(("denied".into(), json!({"allow": false})))
        }
        // A typed reply to a permission prompt (its card or its pointer) is a "no, and here is
        // why": the agent gets the owner's words instead of a bare denial.
        ("permission", Answer::Text(t)) => {
            reply_permission(
                o,
                row,
                json!({"behavior": "deny", "message": format!("{} denied this action and wrote: {t}", capitalised(by.who()))}),
            )?;
            Ok((format!("denied: {t}"), json!({"allow": false, "note": t})))
        }
        ("task_proposal", Answer::Accept) => {
            let project = p["project"].as_str().unwrap_or_default().to_owned();
            let agent = pick_implementor(o, &project).await?;
            let task = tasks::create_task(
                o,
                tasks::CreateTask {
                    project: project.clone(),
                    title: p["title"].as_str().unwrap_or("Task").into(),
                    brief: p["brief"].as_str().unwrap_or_default().into(),
                    ticket: None,
                    agent: agent.clone(),
                    new_agent: agent.is_none().then(|| crate::model::NewAgent {
                        name: format!("{}-dev", tasks::slugify(&project)),
                        role: "implementor".into(),
                    }),
                    // The agent's defaults: a proposal does not choose them.
                    model: None,
                    effort: None,
                },
            )
            .await?;
            Ok((format!("created {}", task.id), json!({"task": task.id})))
        }
        // Claimed before this runs, so a draft is posted at most once; a failed post re-opens
        // it for another try.
        ("reply", Answer::Accept) => {
            let source = p["source"].as_str().unwrap_or_default();
            let poster = crate::feeds::poster(o, source).await.with_context(|| {
                format!(
                    "{} is not running, or cannot post; try again later",
                    crate::feeds::source_name(source)
                )
            })?;
            let text = p["text"].as_str().unwrap_or_default();
            let id = poster
                .post_reply(
                    p["conversation_id"].as_str().unwrap_or_default(),
                    p["thread_id"].as_str(),
                    text,
                )
                .await?;
            let link = poster
                .permalink(p["conversation_id"].as_str().unwrap_or_default(), &id)
                .await;
            let mut summary = format!("sent to {}", p["destination"].as_str().unwrap_or_default());
            if let Some(l) = &link {
                summary.push_str(&format!(": {l}"));
            }
            Ok((summary, json!({"sent": id, "text": text, "link": link})))
        }
        ("reply", Answer::Dismiss) => Ok(("cancelled".into(), json!({"cancelled": true}))),
        ("slack_reply", Answer::Accept) => {
            // The brain proposes Slack replies by channel; other sources go through `reply`.
            let source = p["source"].as_str().unwrap_or("slack");
            let poster = crate::feeds::poster(o, source).await.with_context(|| {
                format!("no {} source is running", crate::feeds::source_name(source))
            })?;
            let ts = poster
                .post_reply(
                    p["channel_id"].as_str().unwrap_or_default(),
                    p["thread_id"].as_str(),
                    p["text"].as_str().unwrap_or_default(),
                )
                .await?;
            Ok(("sent to Slack".into(), json!({"ts": ts})))
        }
        // The roadmap's old sprint plan card (one a rolled-back release made, say): whatever the
        // answer, it is closed as no longer used; tickets are planned on the roadmap page now.
        ("sprint_plan", _) => Ok(("no longer used".into(), json!({"obsolete": true}))),
        // A result handed over (`deliverables`): nothing to do but say whether it was used.
        (crate::deliverables::DELIVERABLE, Answer::Accept) => {
            Ok(("done".into(), json!({"done": true})))
        }
        (crate::deliverables::DELIVERABLE, Answer::Dismiss) => {
            Ok(("not needed".into(), json!({"done": false})))
        }
        // Triage proposing a standing order (`policy`): the owner's tap adds the line.
        (crate::policy::PROPOSAL, Answer::Accept) => {
            let said = crate::policy::accept(o, row).await?;
            Ok((said, json!({"accepted": true})))
        }
        (crate::policy::PROPOSAL, Answer::Dismiss) => {
            Ok(("dismissed".into(), json!({"accepted": false})))
        }
        ("task_proposal" | "slack_reply", Answer::Dismiss) => {
            Ok(("dismissed".into(), json!({"dismissed": true})))
        }
        // The orchestrator proposed running a ticket as a feature (see `features`).
        (crate::features::FEATURE_PROPOSAL, Answer::Accept) => {
            let task = crate::features::start(
                o,
                p["project"].as_str().unwrap_or_default(),
                p["key"].as_str().unwrap_or_default(),
                "owner",
            )
            .await?;
            Ok((
                format!("feature owner started: {}", task.key()),
                json!({"task": task.id}),
            ))
        }
        (crate::features::FEATURE_PROPOSAL, Answer::Dismiss) => {
            Ok(("dismissed".into(), json!({"dismissed": true})))
        }
        // One of the owner's own Claude Code sessions asked to join (see `sessions`).
        (crate::sessions::SESSION_JOIN, Answer::Accept | Answer::Approve | Answer::Allow) => {
            // A join that cannot be made is refused (and its session told so) rather than an
            // error that would open the card again for a session no longer waiting on it.
            let (said, joined) = crate::sessions::approve(o, row).await?;
            Ok((said, json!({"joined": joined})))
        }
        (crate::sessions::SESSION_JOIN, _) => {
            crate::sessions::refuse(o, row, "the owner refused this session's join").await?;
            Ok(("refused".into(), json!({"joined": false})))
        }
        // A joined session's action on other work: done exactly as asked, or refused.
        (crate::sessions::SESSION_ACTION, Answer::Accept | Answer::Approve | Answer::Allow) => {
            crate::sessions::perform(o, row).await
        }
        (crate::sessions::SESSION_ACTION, _) => crate::sessions::refuse_action(o, row).await,
        // The item was claimed before this runs, so an approved change runs at most once. From
        // here on nothing may fail: an error would re-open the item and allow a second run.
        ("admin_change", ans) => {
            // Too old to run whatever the answer: the fleet has likely moved on since.
            if Utc::now() - row.created_at
                > chrono::Duration::hours(crate::admin::PROPOSAL_TTL_HOURS)
            {
                let summary = format!(
                    "expired: proposals are only good for {}h; ask again if it is still needed",
                    crate::admin::PROPOSAL_TTL_HOURS
                );
                admin_outcome(o, row, &summary).await;
                return Ok((summary, json!({"expired": true})));
            }
            // A typed reply: a plain yes or no decides, anything else rejects with the owner's
            // words as the reason (the announcement says so).
            let (approve, reason) = match ans {
                Answer::Accept | Answer::Approve => (true, None),
                Answer::Dismiss | Answer::Deny => (false, None),
                Answer::Text(t) | Answer::Revise(t) => {
                    match t
                        .trim()
                        .trim_end_matches(['.', '!'])
                        .to_lowercase()
                        .as_str()
                    {
                        "yes" | "y" | "ok" | "okay" | "approve" | "approved" => (true, None),
                        "no" | "n" | "reject" | "rejected" => (false, None),
                        _ => (false, Some(t)),
                    }
                }
                _ => bail!("approve or reject Q-{}", row.id),
            };
            if approve {
                let (summary, stored) = crate::admin::run_approved(o, row).await?;
                admin_outcome(o, row, &summary).await;
                return Ok((summary, stored));
            }
            let summary = match &reason {
                Some(r) => format!("rejected: {r}"),
                None => "rejected by the owner".into(),
            };
            admin_outcome(o, row, &summary).await;
            Ok((summary, json!({"approved": false, "note": reason})))
        }
        (kind, _) => bail!("that answer does not fit a {kind} item"),
    }
}

/// Shows `outcome` ("answered: …", "cancelled: …") on every message that shows these items,
/// their cards and their pointers in task topics, and removes the buttons, so nothing answered
/// or cancelled still looks open anywhere. In the background, so a button press is answered at
/// once and node events never wait for Telegram; a failed edit is only logged.
pub fn retire_copies(o: &Arc<Orchestrator>, rows: Vec<HumanItemRow>, outcome: &str) {
    if rows.is_empty() {
        return;
    }
    let (o, outcome) = (o.clone(), outcome.to_owned());
    let icon = if outcome.starts_with("answered") {
        "✅"
    } else {
        "⏹"
    };
    tokio::spawn(async move {
        for row in rows {
            let html = format!("{icon} <b>Q-{}</b> {}", row.id, esc(&clip(&outcome, 500)));
            for msg in row
                .tg_msg
                .iter()
                .chain(&row.tg_msgs)
                .chain(&row.reminder_msg)
            {
                if let Err(e) = o.chat.edit(From::Orchestrator, *msg, &html, vec![]).await {
                    tracing::debug!("updating a copy of Q-{} failed: {e:#}", row.id);
                }
            }
        }
    });
}

/// What the owner said in answer to `row`, if it is an `ask` its agent closed itself before
/// their answer arrived (see [`answer`]).
fn late_answer(row: &HumanItemRow, ans: &Answer) -> Option<String> {
    let closed_by_agent = row.kind == "ask"
        && row
            .answer
            .as_ref()
            .is_some_and(|a| a.0.get("settled_elsewhere").is_some());
    if !closed_by_agent {
        return None;
    }
    match ans {
        Answer::Text(t) => Some(t.clone()),
        Answer::Choice(i) => row.payload.0["options"][*i].as_str().map(str::to_owned),
        Answer::Picks(picks) => picks_text(&row.payload.0, picks).ok(),
        _ => None,
    }
}

/// The options of an `ask` picked, as its agent reads them: each label, quoted, in the order the
/// agent gave them.
pub(crate) fn picks_text(p: &Value, picks: &[usize]) -> Result<String> {
    let mut picks = picks.to_vec();
    picks.sort_unstable();
    picks.dedup();
    ensure!(!picks.is_empty(), "pick at least one option");
    let labels = picks
        .iter()
        .map(|i| {
            p["options"][*i]
                .as_str()
                .map(|l| format!("“{l}”"))
                .with_context(|| format!("there is no option {i}"))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(format!("Picked {}", labels.join(", ")))
}

/// The agent's own question (an `ask` of its task), settled another way: the owner told the
/// orchestrator, which passed it on, or wrote in the topic rather than answering the card. It is
/// closed as answered, with what settled it, so the owner's board stops showing it as waiting on
/// them. Only an `ask`: a plan, a question or a permission holds a Claude call, and only the
/// owner's answer lets it go.
pub async fn close_own_question(
    o: &Arc<Orchestrator>,
    task: &TaskRow,
    by: &str,
    id: i64,
    note: Option<&str>,
) -> Result<String> {
    let note = note
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(|n| clip(n, 300));
    let closed: Option<HumanItemRow> = sqlx::query_as(
        "update human_items
            set state = 'answered', answered_at = now(),
                answer = coalesce(answer, '{}'::jsonb)
                         || jsonb_build_object('settled_elsewhere', coalesce($3::text, ''), 'by', $4::text)
          where id = $1 and task_id = $2 and kind = 'ask' and state = 'open'
          returning *",
    )
    .bind(id)
    .bind(&task.id)
    .bind(&note)
    .bind(by)
    .fetch_optional(&o.db)
    .await?;
    let Some(row) = closed else {
        return match sqlx::query_as::<_, HumanItemRow>("select * from human_items where id = $1")
            .bind(id)
            .fetch_optional(&o.db)
            .await?
        {
            Some(r) if r.task_id.as_deref() == Some(task.id.as_str()) && r.kind == "ask" => {
                Ok(format!("Q-{id} is already {}.", r.state))
            }
            Some(r) if r.task_id.as_deref() == Some(task.id.as_str()) => bail!(
                "Q-{id} is a {} prompt, not a question you asked: only the human's answer closes it",
                r.kind
            ),
            _ => bail!("Q-{id} is not a question of this task"),
        };
    };
    // Said as the agent's doing, not as an answer: the owner must never take a card closed this
    // way for their own approval. A reply to it still reaches the agent (`late_answer`).
    let outcome = match &note {
        Some(n) => format!("closed by its agent, answered another way: {n}"),
        None => "closed by its agent, answered another way".to_owned(),
    };
    retire_copies(o, vec![row], &outcome);
    // Still waiting if another blocking item of the task is open, as after an answer.
    sqlx::query(
        "update tasks set status = 'running', updated_at = now() where id = $1 and status = 'waiting'
         and not exists (select 1 from human_items where task_id = $1 and state = 'open' and blocking)",
    )
    .bind(&task.id)
    .execute(&o.db)
    .await?;
    o.audit(
        by,
        "item.close",
        json!({"item": id, "task": task.id, "note": note}),
    )
    .await;
    Ok(format!(
        "Q-{id} is closed: the human's board no longer shows it as waiting on them."
    ))
}

/// What a new blocking question of the agent's did to the ones its task already had open.
#[derive(Debug, Default)]
pub struct Superseded {
    /// Withdrawn: the same question asked again, or an `AskUserQuestion` the session left.
    pub withdrawn: Vec<i64>,
    /// Still open: other questions, each waiting for its own answer.
    pub still_open: Vec<i64>,
}

/// The agent asks something blocking: what it asked before that this one asks again is withdrawn,
/// so the owner never sees one question on two cards. So is a blocking `question` (an
/// `AskUserQuestion` call): an agent running a command is not inside that call any more, so the
/// session has moved on from it.
///
/// An earlier `ask` about something else stays open. Withdrawing every earlier one made the agent
/// ask the withdrawn one again once the new one was answered, and the owner got the same question
/// twice (F-2096, 2026-12-07: "where should the eval run?", withdrawn by a question about a
/// migration file, then asked again as Q-161).
///
/// Deliberately not scoped to a run: the question being retired usually belongs to the run that
/// walked away from it, which is the whole reason it is still open. Only blocking items are
/// touched — a `--fyi` note is fire-and-forget by design and may wait for its answer as long as
/// it likes.
pub async fn supersede(
    o: &Arc<Orchestrator>,
    task_id: &str,
    question: &str,
    options: &Value,
    why: &str,
) -> Result<Superseded> {
    let open: Vec<HumanItemRow> = sqlx::query_as(
        "select * from human_items where task_id = $1 and state = 'open' and blocking
           and kind in ('ask', 'question') order by id",
    )
    .bind(task_id)
    .fetch_all(&o.db)
    .await?;
    let (again, other): (Vec<&HumanItemRow>, Vec<&HumanItemRow>) = open.iter().partition(|r| {
        r.kind == "question"
            || same_question(
                r.payload.0["question"].as_str().unwrap_or_default(),
                &r.payload.0["options"],
                question,
                options,
            )
    });
    let ids: Vec<i64> = again.iter().map(|r| r.id).collect();
    let withdrawn = if ids.is_empty() {
        vec![]
    } else {
        cancel(o, task_id, &[], true, true, Some(&ids), why).await?
    };
    Ok(Superseded {
        withdrawn,
        still_open: other.iter().map(|r| r.id).collect(),
    })
}

/// Whether two of an agent's questions ask the same thing. A rewording keeps its choices or most
/// of its words; two questions about different things share neither.
///
/// - The same choices (in any case and order) are the same question when they say something of
///   their own (three or more, or one of several words); "Yes"/"No" says nothing of the question,
///   so with those the questions must also share a word that means something.
/// - Otherwise most of the same meaningful words (two thirds of all the words either has, and at
///   least three). Ticket keys, numbers and the small words every question has do not count: an
///   agent starts every question with its ticket's key, and "deploy to dev now?" is not "merge to
///   dev now?".
fn same_question(a: &str, a_options: &Value, b: &str, b_options: &Value) -> bool {
    let options = |v: &Value| {
        let mut o: Vec<String> = v
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        o.sort();
        o
    };
    let (aw, bw) = (meaningful_words(a), meaningful_words(b));
    let shared = aw.intersection(&bw).count();
    let (ao, bo) = (options(a_options), options(b_options));
    if !ao.is_empty() && ao == bo {
        let telling = ao.len() >= 3 || ao.iter().any(|o| o.split_whitespace().count() >= 3);
        return telling || shared >= 1;
    }
    let all = aw.union(&bw).count();
    shared >= 3 && shared * 3 >= all * 2
}

/// The words of a question that say what it is about: three letters or more, lowercased, without
/// ticket and fleet keys (`BIOINS-6249`, `F-41`, `Q-12`), bare numbers, or the small words any
/// question has.
fn meaningful_words(s: &str) -> std::collections::HashSet<String> {
    const SMALL: &[&str] = &[
        "the", "and", "for", "you", "your", "should", "would", "could", "can", "this", "that",
        "these", "those", "with", "from", "into", "onto", "are", "was", "were", "will", "what",
        "which", "when", "where", "who", "how", "why", "now", "then", "there", "here", "our",
        "its", "has", "have", "had", "does", "did", "not", "but", "all", "any", "may", "might",
        "shall", "let", "yes", "please", "want", "need", "like", "about", "before", "after",
        "again", "also", "just", "still", "yet", "one", "both", "either",
    ];
    // A key is letters, a hyphen and digits; the hyphen is what tells it from two words, so keys
    // go before the text is split at every other character.
    let is_key = |t: &str| {
        let t = t.trim_matches(|c: char| !c.is_alphanumeric() && c != '-');
        t.split_once('-').is_some_and(|(k, n)| {
            !k.is_empty()
                && k.chars().all(|c| c.is_ascii_alphanumeric())
                && !n.is_empty()
                && n.chars().all(|c| c.is_ascii_digit())
        })
    };
    s.split_whitespace()
        .filter(|t| !is_key(t))
        .flat_map(|t| t.split(|c: char| !c.is_alphanumeric()))
        .filter(|w| w.chars().count() >= 3 && !w.chars().all(|c| c.is_ascii_digit()))
        .map(str::to_lowercase)
        .filter(|w| !SMALL.contains(&w.as_str()))
        .collect()
}

/// Nothing waits on the owner for a task that is over: every open item of it is closed, blocking
/// or not. No denial is sent, because the session is ending anyway and a prompt the node asks
/// again after a reconnect is answered from the item's own state (`tools::permission`); denying
/// here would instead let the agent take another turn on a task already reported as finished.
pub async fn close_all(o: &Arc<Orchestrator>, task_id: &str, why: &str) -> Result<Vec<i64>> {
    cancel(o, task_id, &[], false, false, None, why).await
}

/// Cancels the task's open items and shows `why` as the outcome on every copy of them, Telegram
/// included ("cancelled: …"). `kinds` narrows which; empty is every kind. `ids`, when given,
/// narrows it to those items. With `release_calls`, an item that blocked a tool call gets a
/// denial, so an agent still waiting on an answer that will never come is let go instead of
/// hanging. If this leaves the task with no blocking item, it goes back to running, exactly as
/// answering the last one would.
async fn cancel(
    o: &Arc<Orchestrator>,
    task_id: &str,
    kinds: &[&str],
    only_blocking: bool,
    release_calls: bool,
    ids: Option<&[i64]>,
    why: &str,
) -> Result<Vec<i64>> {
    let kinds: Vec<String> = kinds.iter().map(|k| (*k).to_owned()).collect();
    let rows: Vec<HumanItemRow> = sqlx::query_as(
        "update human_items set state = 'cancelled',
                answer = coalesce(answer, '{}'::jsonb) || jsonb_build_object('cancelled', $4::text)
         where task_id = $1 and state = 'open'
           and (cardinality($2::text[]) = 0 or kind = any($2::text[]))
           and (not $3::bool or blocking)
           and ($5::bigint[] is null or id = any($5::bigint[]))
         returning *",
    )
    .bind(task_id)
    .bind(&kinds)
    .bind(only_blocking)
    .bind(why)
    .bind(ids)
    .fetch_all(&o.db)
    .await?;
    let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
    if rows.is_empty() {
        return Ok(ids);
    }
    if release_calls {
        for row in &rows {
            // Both are set together, and `reply_permission` needs both.
            if row.node_id.is_some()
                && row.call_id.is_some()
                && let Err(e) = reply_permission(
                    o,
                    row,
                    json!({
                        "behavior": "deny",
                        "message": format!("Withdrawn ({why}); ask again if you still need an answer."),
                    }),
                )
            {
                tracing::debug!("letting Q-{} go failed: {e:#}", row.id);
            }
        }
    }
    sqlx::query(
        "update tasks set status = 'running', updated_at = now() where id = $1 and status = 'waiting'
         and not exists (select 1 from human_items where task_id = $1 and state = 'open' and blocking)",
    )
    .bind(task_id)
    .execute(&o.db)
    .await?;
    // Audited like an answer: the owner's queue losing an item is a change worth a record.
    o.audit(
        "orchestrator",
        "item.cancel",
        json!({"items": ids, "task": task_id, "why": why}),
    )
    .await;
    retire_copies(o, rows, &format!("cancelled: {why}"));
    Ok(ids)
}

/// Reports an admin change's outcome to the brain. Queued, in order with the brain's other
/// reports: the change already happened, and the owner's button press is answered without
/// waiting for the brain's session to start.
fn tell_brain(o: &Orchestrator, id: i64, outcome: &str) {
    o.tell_brain(format!("[Admin change Q-{id}] {outcome}"));
}

/// How an admin change went, told to whoever proposed it: an agent's task while it is still open
/// (it waits for the new ticket's key to link it), else the brain. A task that finished, stopped
/// or failed is not woken for it — a delivery would start it again, against the owner's stop — so
/// the brain hears it, with the task named, and decides whether it matters.
async fn admin_outcome(o: &Arc<Orchestrator>, row: &HumanItemRow, outcome: &str) {
    use crate::model::status;
    if let Some(task_id) = &row.about_task {
        let task = match o.task(task_id).await {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!("reading {task_id} for Q-{}: {e:#}", row.id);
                None
            }
        };
        match task {
            Some(task)
                if ![status::DONE, status::STOPPED, status::FAILED]
                    .contains(&task.status.as_str()) =>
            {
                match tasks::deliver(o, &task, format!("[Your proposal Q-{}] {outcome}", row.id))
                    .await
                {
                    Ok(_) => return,
                    Err(e) => tracing::warn!("telling {task_id} how Q-{} went: {e:#}", row.id),
                }
            }
            Some(task) => {
                o.tell_brain(format!(
                    "[Admin change Q-{}, proposed by the agent of {} ({}), which is {}] {outcome}",
                    row.id,
                    task.key(),
                    task.id,
                    task.status
                ));
                return;
            }
            None => {}
        }
    }
    tell_brain(o, row.id, outcome);
}

pub(crate) async fn pick_implementor(o: &Orchestrator, project: &str) -> Result<Option<String>> {
    Ok(sqlx::query_scalar(
        "select a.id from agents a where a.project = $1 and a.role = 'implementor'
         order by (select count(*) from tasks t where t.agent_id = a.id and t.status in ('running','planning','waiting')), a.last_active desc nulls last limit 1",
    )
    .bind(project)
    .fetch_optional(&o.db)
    .await?)
}

/// Answers a blocked permission tool call on its node.
fn reply_permission(o: &Orchestrator, row: &HumanItemRow, decision: Value) -> Result<()> {
    let node = row.node_id.as_deref().context("item has no node")?;
    let call_id = row.call_id.clone().context("item has no call")?;
    // Kept so a prompt the node sends again (after an orchestrator restart lost the answer in
    // flight) is answered the same way. Merged, so it commutes with the summary written later.
    let (db, id, stored) = (
        o.db.clone(),
        row.id,
        json!({ "decision": decision.clone() }),
    );
    tokio::spawn(async move {
        let _ = sqlx::query(
            "update human_items set answer = coalesce(answer, '{}'::jsonb) || $2 where id = $1",
        )
        .bind(id)
        .bind(stored)
        .execute(&db)
        .await;
    });
    o.server.send(
        node.parse()?,
        Body::ToolResult(ToolResult {
            call_id,
            ok: true,
            result: decision.to_string(),
        }),
    );
    Ok(())
}

/// Re-pings blocking items nobody answered.
pub async fn remind(o: &Orchestrator) -> Result<()> {
    // A reminder is a call for the owner, and the owner is away: the items wait, are counted in
    // the catch-up, and are reminded of as usual once they are back (see `away`). An away whose
    // end has passed but that is not cleared yet counts too: clearing it restarts every item's
    // reminder, and reminding first would ring for all of them at once.
    if o.away.get().is_some() {
        return Ok(());
    }
    let due: Vec<HumanItemRow> = sqlx::query_as(
        // What triage holds has not been put to the owner yet, and what it put on a card is
        // reminded of with the card, at most once a day (`triage::remind`): only a request on a
        // message of its own is reminded of here.
        // One the owner snoozed waits for its time (`snooze`, which also moves `reminded_at` so
        // that the reminder falls due right then).
        "select * from human_items where state = 'open' and blocking
         and (route is distinct from 'triage' or tg_msg is not null)
         and (snoozed_until is null or snoozed_until <= now())
         and coalesce(reminded_at, created_at) < now() - make_interval(mins => $1::int)
         and not (kind = 'admin_change' and created_at < now() - make_interval(hours => $2::int))",
    )
    .bind(o.cfg.remind_after_minutes as i32)
    // Expired proposals are not worth a reminder; answering one only says it expired.
    .bind(crate::admin::PROPOSAL_TTL_HOURS as i32)
    .fetch_all(&o.db)
    .await?;
    for row in due {
        let Some(project) = &row.project else {
            continue;
        };
        let topic = tasks::needs_you(o, project).await?;
        let text = crate::snooze::reminder_text(&row);
        // An agent's request can be put off from its reminder: what got the owner's attention
        // is where they say it can wait.
        let snoozable = crate::snooze::snoozable(&row);
        let keyboard = if snoozable {
            vec![crate::snooze::buttons(&row)]
        } else {
            vec![]
        };
        let sent = o
            .chat
            // A reminder is a call for the owner.
            .send(
                From::Orchestrator,
                Some(topic),
                &text,
                keyboard,
                row.tg_msg,
                Notify::Sound,
            )
            .await
            .ok();
        // Only the latest reminder carries the buttons (the one before loses them), and it is
        // retired with the request's copies when the request is answered. It is not one of
        // `tg_msgs`: a reply to it is not an answer, and an item nobody was shown a card of
        // (a plan the gate let through) must still read as never shown.
        let state: Option<String> = sqlx::query_scalar(
            "update human_items set reminded_at = now(),
                    reminder_msg = case when $3 and $2::bigint is not null then $2 else reminder_msg end
              where id = $1 returning state",
        )
        .bind(row.id)
        .bind(sent)
        .bind(snoozable)
        .fetch_optional(&o.db)
        .await?;
        if snoozable && let Some(msg) = sent {
            if let Some(previous) = row.reminder_msg {
                let _ = o
                    .chat
                    .edit(
                        From::Orchestrator,
                        previous,
                        &crate::snooze::reminder_text(&row),
                        vec![],
                    )
                    .await;
            }
            // Answered while the reminder was on its way: it gets the outcome, as a late card does.
            if let Some(state) = state.filter(|s| s != "open") {
                settle_late_copy(o, row.id, msg, &state).await;
            }
        }
    }
    Ok(())
}

/// Finds the open item a Telegram reply refers to.
pub async fn by_message(o: &Orchestrator, msg_id: i64) -> Result<Option<HumanItemRow>> {
    Ok(
        // A reply to any copy of the item (the card or its pointer) answers it. So does a reply
        // to a question its agent closed itself, which `answer` passes on as a late answer: the
        // card sits in a topic of no task, where the reply would otherwise go nowhere.
        sqlx::query_as(
            "select * from human_items where (tg_msg = $1 or $1 = any(tg_msgs))
               and (state = 'open' or (kind = 'ask' and answer ? 'settled_elsewhere'))",
        )
        .bind(msg_id)
        .fetch_optional(&o.db)
        .await?,
    )
}

pub async fn open_items(o: &Orchestrator) -> Result<Vec<HumanItemRow>> {
    Ok(sqlx::query_as(
        // What the owner put off (`snooze`) waits at the bottom, still listed.
        "select * from human_items where state = 'open'
          order by coalesce(snoozed_until > now(), false), blocking desc, created_at",
    )
    .fetch_all(&o.db)
    .await?)
}

/// Marks a task waiting/running consistently when its agent asks something non-blocking.
pub fn is_waiting(task: &TaskRow) -> bool {
    task.status == status::WAITING
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A question is answered by an option, the owner's own words, or an option with details;
    /// Claude gets one string per question keyed by its own words, people the shown labels.
    #[test]
    fn a_question_takes_an_option_words_or_both() {
        let qs = vec![
            json!({"question": "Gate with token abc?", "multiSelect": false,
                   "options": [{"label": "Design MR"}, {"label": "Wait for abc"}]}),
            json!({"question": "Which parts?", "multiSelect": true,
                   "options": [{"label": "A5"}, {"label": "A8"}]}),
        ];
        // The page's copy, with a secret redacted from the first question and an option.
        let shown_qs = json!([
            {"question": "Gate with token [secret]?",
             "options": [{"label": "Design MR"}, {"label": "Wait for [secret]"}]},
            {"question": "Which parts?", "options": [{"label": "A5"}, {"label": "A8"}]},
        ]);
        let web = |v: Value| {
            question_answers(
                &qs,
                &shown_qs,
                Answer::Questions(v.as_object().unwrap().clone()),
            )
        };

        // An option with details, keyed by place; a redacted label still names the real option.
        let (a, summary) = web(json!({
            "0": {"picked": ["Wait for [secret]"], "text": " until Friday "},
            "1": {"picked": ["A5", "A8"], "text": ""},
        }))
        .unwrap();
        assert_eq!(a["Gate with token abc?"], "Wait for abc — until Friday");
        assert_eq!(a["Which parts?"], "A5, A8");
        assert!(
            summary.contains("Wait for [secret] — until Friday"),
            "{summary}"
        );
        assert!(
            !summary.contains("abc"),
            "people never see the secret: {summary}"
        );

        // Words alone are Claude's "Other"; a question left blank is left out.
        let (a, _) = web(json!({"0": {"picked": [], "text": "Ask Olha first"},
                                "1": {"picked": [], "text": "  "}}))
        .unwrap();
        assert_eq!(a["Gate with token abc?"], "Ask Olha first");
        assert!(a.get("Which parts?").is_none());

        // The older shapes still read: by its own words, a label or a list of them.
        let (a, _) =
            web(json!({"Gate with token abc?": "Design MR", "Which parts?": ["A8"]})).unwrap();
        assert_eq!(a["Gate with token abc?"], "Design MR");
        assert_eq!(a["Which parts?"], "A8");

        // As the page sends a pick: by its place, so two labels redacted alike stay apart.
        let (a, summary) = web(json!({"0": {"picked": [1], "text": ""},
                                       "1": {"picked": [0, 1], "text": "both"}}))
        .unwrap();
        assert_eq!(a["Gate with token abc?"], "Wait for abc");
        assert_eq!(a["Which parts?"], "A5, A8 — both");
        assert!(!summary.contains("abc"), "{summary}");

        // Nothing given, an option or a question that is not there, two picks for a question
        // that takes one, the same question twice.
        assert!(web(json!({"0": {"picked": [], "text": ""}})).is_err());
        assert!(web(json!({"0": {"picked": ["Start now"]}})).is_err());
        assert!(web(json!({"0": {"picked": [5]}})).is_err());
        assert!(web(json!({"7": "Design MR"})).is_err());
        assert!(web(json!({"0": {"picked": [0, 1]}})).is_err());
        assert!(web(json!({"0": "Design MR", "Gate with token abc?": "Design MR"})).is_err());
    }

    #[test]
    fn same_question_is_a_rewording_not_another_question() {
        let none = Value::Null;
        // F-2096: the eval question, asked again with the same choices after another question.
        let eval = json!([
            "I run it on my machine; send me the steps",
            "Use the dev deploy (BIOINS-4951); you may migrate and build vectors there",
            "Another environment (I'll say which)"
        ]);
        assert!(same_question(
            "BIOINS-6249 eval: where should the harness run?",
            &eval,
            "BIOINS-6249 eval, again: where do I run compare.py?",
            &eval,
        ));
        // The question about the migration file, asked in between, is another question.
        assert!(!same_question(
            "BIOINS-6249 eval: the sid-sandbox harness (compare.py) runs TrustCore's retrieve in Docker. Where should it run?",
            &eval,
            "BIOINS-6249: my tool permissions blocked writing the migration file V87. Write it?",
            &json!(["Yes, write the V87 migration as planned", "No, wait"]),
        ));
        // The same choices in another order and case are the same choices.
        assert!(same_question(
            "Should I push?",
            &json!(["Yes", "No"]),
            "Push the branch?",
            &json!(["no", " yes"]),
        ));
        // Without choices, mostly the same words.
        assert!(same_question(
            "Which database should the migration run against?",
            &none,
            "Which database should I run the migration against?",
            &none,
        ));
        assert!(!same_question(
            "Which database should the migration run against?",
            &none,
            "Can I open the merge request now?",
            &none,
        ));
        // Too short to tell by words.
        assert!(!same_question("Ok?", &none, "Ok?", &none));
        // Two different Yes/No questions: the choices say nothing of what is asked.
        let yes_no = json!(["Yes", "No"]);
        assert!(!same_question(
            "Run the V87 migration on dev?",
            &yes_no,
            "Open the MR now?",
            &yes_no,
        ));
        // The ticket's key and the small words make no two questions alike.
        assert!(!same_question(
            "BIOINS-6249: deploy to dev now?",
            &none,
            "BIOINS-6249: merge to dev now?",
            &none,
        ));
        assert_eq!(
            meaningful_words("BIOINS-6249 (F-41): should the 2 harness run 46.7k vectors?"),
            ["harness", "run", "vectors"]
                .into_iter()
                .map(str::to_owned)
                .collect()
        );
    }

    fn item(kind: &str, payload: Value, route: Option<&str>) -> HumanItemRow {
        HumanItemRow {
            id: 7,
            project: Some("demo".into()),
            task_id: Some("demo-1".into()),
            agent_id: Some("alice".into()),
            kind: kind.into(),
            blocking: true,
            payload: sqlx::types::Json(payload),
            state: "open".into(),
            answer: None,
            tg_chat: None,
            tg_msg: None,
            node_id: None,
            call_id: None,
            created_at: Utc::now(),
            tg_msgs: vec![],
            about_task: None,
            route: route.map(str::to_owned),
            carded_at: None,
            snoozed_until: None,
            reminder_msg: None,
            picked: None,
            draft: None,
        }
    }

    /// What triage may never decide, whatever its standing orders say: the code's limit.
    #[test]
    fn triage_answers_only_what_is_not_the_owners() {
        let triage = By::Triage {
            reason: "the orders cover it".into(),
        };
        let ask = item("ask", json!({"question": "Red or blue?"}), Some("triage"));
        assert!(check_actor(&ask, &Answer::Choice(0), &triage).is_ok());
        // Not given to it, or without a reason.
        let direct = item("ask", json!({}), None);
        assert!(check_actor(&direct, &Answer::Choice(0), &triage).is_err());
        let bare = By::Triage { reason: " ".into() };
        assert!(check_actor(&ask, &Answer::Choice(0), &bare).is_err());
        // Once the owner has been shown it, it is theirs.
        let shown = HumanItemRow {
            carded_at: Some(Utc::now()),
            ..item("ask", json!({}), Some("triage"))
        };
        assert!(check_actor(&shown, &Answer::Choice(0), &triage).is_err());
        assert!(check_actor(&shown, &Answer::Choice(0), &By::Owner).is_ok());
        // A reply in the owner's name and a deliverable are theirs; dismissing a draft is not.
        let reply = item("slack_reply", json!({"text": "hi"}), Some("triage"));
        assert!(check_actor(&reply, &Answer::Accept, &triage).is_err());
        assert!(check_actor(&reply, &Answer::Dismiss, &triage).is_ok());
        let handed = item(crate::deliverables::DELIVERABLE, json!({}), Some("triage"));
        assert!(check_actor(&handed, &Answer::Dismiss, &triage).is_err());
        // A permission that reaches credentials is the owner's; an ordinary one is not.
        let ssh = item(
            "permission",
            json!({"tool_name": "Bash", "input": {"command": "cat ~/.ssh/id_ed25519"}}),
            Some("triage"),
        );
        assert!(check_actor(&ssh, &Answer::Allow, &triage).is_err());
        assert!(check_actor(&ssh, &Answer::Deny, &triage).is_ok());
        let build = item(
            "permission",
            json!({"tool_name": "Bash", "input": {"command": "cargo build"}}),
            Some("triage"),
        );
        assert!(check_actor(&build, &Answer::Allow, &triage).is_ok());
        // A plan that says it needs a decision is the owner's to approve, not to send back.
        let plan = item(
            "plan",
            json!({"input": {"plan": "Step 1. Open question: which API?"}}),
            Some("triage"),
        );
        assert!(check_actor(&plan, &Answer::Approve, &triage).is_err());
        assert!(check_actor(&plan, &Answer::Revise("no".into()), &triage).is_ok());
        // The fleet's other approvers are unchanged: plans only.
        assert!(check_actor(&ask, &Answer::Choice(0), &By::PlanGate).is_err());
    }

    /// A reply in the owner's name in a conversation (Slack, Google Chat) is sent only on their
    /// press: the call that sends one appears here, in `apply`, which runs on their answer, and
    /// nowhere else, so no new path can send without one.
    #[test]
    fn replies_in_the_owners_name_wait_for_their_press() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        // Built here, so this test's own text does not count.
        let call = format!(".{}(", "post_reply");
        let mut callers = vec![];
        for entry in std::fs::read_dir(&src).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            // Where it is defined, and the end-to-end test's fakes.
            if name.ends_with(".rs")
                && !["feeds.rs", "e2e.rs"].contains(&name.as_str())
                && std::fs::read_to_string(&path).unwrap().contains(&call)
            {
                callers.push(name);
            }
        }
        assert_eq!(callers, ["human.rs"]);
    }
}
