//! The owner's own Claude Code sessions joined to the fleet (plan: `docs/plan.md`, "Your own
//! sessions").
//!
//! A session the owner opened themselves asks its node to join (`fleet session join`); the node
//! checks the request comes from inside an interactive `claude` process that is none of its own
//! runs and reports it (`SessionJoin`). The owner approves it on a card (`session_join`, owner
//! only). An approved session is given an agent of its own (role `session`) and a task, running on
//! that node under a run whose output is the session's transcript (the node follows it), with its
//! plan counted as approved: the owner is at the keyboard. From then on the node forwards the
//! session's fleet commands as that agent's, and `tools` gives it the orchestrator's powers (but
//! not the brain's own machinery) plus a worker's on its own task.
//!
//! `fleet session scope` says what it works on (a new task, a ticket, an existing task, whose run
//! is closed first); `fleet session leave` leaves the task waiting for the owner, and `--handoff`
//! has a worker of the project resume the same Claude session on that node once the interactive
//! process exits (`SpawnAgent.work_dir`: its own folder).

use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Utc};
use fleet_net::EndpointId;
use fleet_proto::{
    Body,
    session::{SessionDecision, SessionEnd, SessionJoin, SessionLeft},
};
use serde_json::{Value, json};

use crate::{
    chat::esc,
    core::Orchestrator,
    human::{self, NewItem},
    model::{HumanItemRow, SESSION_ROLE, TaskRow},
    tasks,
};

/// The owner's approval card for a join.
pub const SESSION_JOIN: &str = "session_join";
/// How long a join waits for the owner before it expires (the session's command gives up at 10
/// minutes).
const EXPIRE_MINUTES: i32 = 11;

/// A row of `owner_sessions`.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct OwnerSession {
    pub id: i64,
    pub node_id: String,
    pub request: String,
    pub cwd: String,
    pub claude_pid: i64,
    pub session_id: Option<String>,
    pub code: String,
    pub state: String,
    pub agent_id: Option<String>,
    pub task_id: Option<String>,
    pub run_id: Option<String>,
    pub item_id: Option<i64>,
    pub handoff: bool,
    pub created_at: DateTime<Utc>,
}

/// Interpolated into queries about running tasks: true for a task whose run is a joined
/// session's, which no node runs (it takes no slot, is never closed for one, and is not judged
/// silent: its owner is at the keyboard). Never with anything but this text.
pub const IS_SESSION_RUN: &str = "exists (select 1 from owner_sessions s where s.run_id = tasks.run_id and s.state in ('active', 'leaving'))";

/// On connect: a node level with this build is told joins are taken.
pub fn on_connect(o: &Orchestrator, peer: EndpointId, app_version: &str) {
    if fleet_proto::node_is_current(app_version) {
        o.server.send(peer, Body::SessionsWanted);
    }
}

/// A node reports a join: kept, and put to the owner on a card.
pub async fn join(o: &Arc<Orchestrator>, peer: EndpointId, j: SessionJoin) -> Result<()> {
    let node: Option<(String, String)> = sqlx::query_as("select id, name from nodes where id = $1")
        .bind(peer.to_string())
        .fetch_optional(&o.db)
        .await?;
    let Some((node_id, node_name)) = node else {
        return Ok(());
    };
    let inserted: Option<(i64,)> = sqlx::query_as(
        "insert into owner_sessions (node_id, request, cwd, claude_pid, pid_started, session_id,
                                     transcript_path, code)
         values ($1, $2, $3, $4, $5, $6, $7, $8)
         on conflict (request) do nothing returning id",
    )
    .bind(&node_id)
    .bind(&j.request)
    .bind(&j.cwd)
    .bind(i64::from(j.claude_pid))
    .bind(j.pid_started.map(|s| s as i64))
    .bind(&j.session_id)
    .bind(&j.transcript_path)
    .bind(&j.code)
    .fetch_optional(&o.db)
    .await?;
    let Some((id,)) = inserted else {
        return Ok(());
    };
    let item = human::create(
        o,
        NewItem {
            task: None,
            project: Some(o.cfg.brain_project.clone()),
            agent_id: None,
            kind: SESSION_JOIN,
            blocking: true,
            payload: json!({
                "node": node_name,
                "cwd": j.cwd,
                "code": j.code,
                "session": j.session_id,
                "transcript": j.transcript_path.is_some(),
                "join": id,
            }),
            node_id: None,
            call_id: None,
        },
    )
    .await?;
    sqlx::query("update owner_sessions set item_id = $2 where id = $1")
        .bind(id)
        .bind(item.id)
        .execute(&o.db)
        .await?;
    o.audit(
        "orchestrator",
        "session.join_asked",
        json!({"join": id, "node": node_id, "cwd": j.cwd, "item": item.id}),
    )
    .await;
    Ok(())
}

/// The approval card's text and buttons.
pub fn card(row: &HumanItemRow) -> (String, Vec<Vec<crate::chat::Button>>) {
    let p = &row.payload.0;
    (
        format!(
            "🖥 <b>Q-{}</b> A Claude Code session on <b>{}</b> asks to join the fleet\nFolder: <code>{}</code>\nCode it shows: <b>{}</b>\nOnce joined it speaks to the fleet as the orchestrator does (reads the database and every task, starts, stops and messages tasks, moves tickets), on a task of its own. Allow it only if this is your session and the code matches.",
            row.id,
            esc(p["node"].as_str().unwrap_or_default()),
            esc(p["cwd"].as_str().unwrap_or_default()),
            esc(p["code"].as_str().unwrap_or_default()),
        ),
        vec![vec![
            crate::chat::Button::callback("Allow", format!("x|{}|y", row.id)),
            crate::chat::Button::callback("Refuse", format!("x|{}|n", row.id)),
        ]],
    )
}

/// The owner allowed a join: the session gets an agent, a task on its node and a run, and is told.
pub async fn approve(o: &Arc<Orchestrator>, item: &HumanItemRow) -> Result<String> {
    let s: Option<OwnerSession> = sqlx::query_as(
        "update owner_sessions set state = 'active'
          where item_id = $1 and state = 'pending' returning *",
    )
    .bind(item.id)
    .fetch_optional(&o.db)
    .await?;
    let s = s.context("this join is no longer waiting (it expired, or was answered)")?;
    let node: crate::model::NodeRow = sqlx::query_as("select * from nodes where id = $1")
        .bind(&s.node_id)
        .fetch_one(&o.db)
        .await?;
    let project =
        project_of(&node.projects.0, &s.cwd).unwrap_or_else(|| o.cfg.brain_project.clone());
    let agent_id = format!("session-{}", s.id);
    sqlx::query(
        "insert into agents (id, name, role, project) values ($1, $2, $3, $4)
         on conflict (id) do update set project = excluded.project",
    )
    .bind(&agent_id)
    .bind(format!("session {}", s.id))
    .bind(SESSION_ROLE)
    .bind(&project)
    .execute(&o.db)
    .await?;
    let run_id = crate::web::random_token()[..12].to_owned();
    let task = new_task(
        o,
        &project,
        None,
        &format!("Your session in {}", s.cwd),
        &format!(
            "A Claude Code session the owner opened in {} on {}, joined to the fleet on their \
             approval (code {}). It says what it works on with `fleet session scope`.",
            s.cwd, node.name, s.code
        ),
        &agent_id,
        &s,
        &run_id,
    )
    .await?;
    sqlx::query("update owner_sessions set agent_id = $2, task_id = $3, run_id = $4 where id = $1")
        .bind(s.id)
        .bind(&agent_id)
        .bind(&task.id)
        .bind(&run_id)
        .execute(&o.db)
        .await?;
    o.note(
        &task,
        "note",
        &format!(
            "🖥 Your Claude Code session in <code>{}</code> on <b>{}</b> joined the fleet.",
            esc(&s.cwd),
            esc(&node.name)
        ),
    )
    .await;
    o.audit(
        "owner",
        "session.join",
        json!({"join": s.id, "task": task.id, "agent": agent_id, "node": s.node_id}),
    )
    .await;
    decide(o, &s, true, &guide(&task), &agent_id, &task.id, &run_id);
    Ok(format!("joined as {}", task.key()))
}

/// The owner refused a join, or it expired: the session is told why.
pub async fn refuse(o: &Orchestrator, item: &HumanItemRow, why: &str) -> Result<()> {
    let s: Option<OwnerSession> = sqlx::query_as(
        "update owner_sessions set state = 'refused', ended_at = now()
          where item_id = $1 and state = 'pending' returning *",
    )
    .bind(item.id)
    .fetch_optional(&o.db)
    .await?;
    if let Some(s) = s {
        decide(o, &s, false, why, "", "", "");
    }
    Ok(())
}

/// Joins nobody answered in time: expired, their cards closed, their sessions told.
pub async fn expire(o: &Arc<Orchestrator>) -> Result<()> {
    let stale: Vec<OwnerSession> = sqlx::query_as(
        "update owner_sessions set state = 'expired', ended_at = now()
          where state = 'pending' and created_at < now() - make_interval(mins => $1)
          returning *",
    )
    .bind(EXPIRE_MINUTES)
    .fetch_all(&o.db)
    .await?;
    for s in stale {
        if let Some(item) = s.item_id {
            let closed: Vec<HumanItemRow> = sqlx::query_as(
                "update human_items set state = 'cancelled' where id = $1 and state = 'open' returning *",
            )
            .bind(item)
            .fetch_all(&o.db)
            .await?;
            human::retire_copies(o, closed, "expired: nobody answered in time");
        }
        if let Ok(peer) = s.node_id.parse::<EndpointId>() {
            o.server.send(
                peer,
                Body::SessionEnd(SessionEnd {
                    request: s.request.clone(),
                    reason: "the owner did not answer in time".into(),
                }),
            );
        }
    }
    Ok(())
}

/// The active join an agent speaks for, if any: what lets `tools` treat its calls as the owner's
/// session.
pub async fn bound(o: &Orchestrator, agent_id: &str) -> Result<Option<OwnerSession>> {
    Ok(sqlx::query_as(
        "select * from owner_sessions where agent_id = $1 and state = 'active' order by id desc limit 1",
    )
    .bind(agent_id)
    .fetch_optional(&o.db)
    .await?)
}

/// `fleet session scope`: what the session works on. A new task (a title, in a project), a
/// ticket's task, or an existing task, whose run is closed first; the session's run moves there,
/// and the task it had until then goes (it held nothing but the session's first lines, which move
/// too).
pub async fn scope(
    o: &Arc<Orchestrator>,
    s: &OwnerSession,
    current: &TaskRow,
    args: &Value,
) -> Result<String> {
    let text = |k: &str| {
        args[k]
            .as_str()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    };
    let run_id = s.run_id.clone().context("the session has no run")?;
    let agent_id = s.agent_id.clone().context("the session has no agent")?;
    let node: crate::model::NodeRow = sqlx::query_as("select * from nodes where id = $1")
        .bind(&s.node_id)
        .fetch_one(&o.db)
        .await?;
    // The project: named, else the ticket's, else the folder's, else the task's.
    let named = text("project");
    if let Some(p) = &named
        && tasks::project(o, p).await.is_err()
    {
        return ask_project(o, current, &agent_id, p).await;
    }
    let target: TaskRow = if let Some(t) = text("task") {
        let t = o.task(&t).await?.with_context(|| format!("no task {t}"))?;
        ensure!(
            !crate::model::is_builtin_task(&t.id) && !t.is_estimate(),
            "{} is not a task a session can take over",
            t.key()
        );
        if t.id == current.id {
            return Ok(format!("You are already on {}.", t.key()));
        }
        // Its agent's session is closed first; its exit is then not the task's current run's,
        // and changes nothing.
        if t.running {
            let _ = tasks::stop_run(o, &t, true);
        }
        t
    } else if let Some(ticket) = text("ticket") {
        let project = match named.clone() {
            Some(p) => p,
            None => ticket_project(o, &ticket)
                .await?
                .with_context(|| format!("no project tracks {ticket}: say which with --project"))?,
        };
        let id = format!("{project}-{}", tasks::slugify_ticket(&ticket));
        match o.task(&id).await? {
            Some(t) => {
                if t.running {
                    let _ = tasks::stop_run(o, &t, true);
                }
                t
            }
            None => {
                let title = text("title").unwrap_or_else(|| ticket.clone());
                let brief = text("brief").unwrap_or_else(|| {
                    format!("Work on {ticket}, done in the owner's own session.")
                });
                let t = new_task(
                    o,
                    &project,
                    Some(&id),
                    &title,
                    &brief,
                    &agent_id,
                    s,
                    &run_id,
                )
                .await?;
                if let Err(e) = crate::links::add(o, &t.id, &ticket, "orchestrator").await {
                    tracing::debug!("not linking {ticket} to {}: {e:#}", t.id);
                }
                t
            }
        }
    } else {
        let title =
            text("title").context("say what this session works on: --title, --ticket or --task")?;
        let project = named.clone().unwrap_or_else(|| current.project.clone());
        if project == current.project {
            // Only a new name and brief for the task it is on.
            sqlx::query(
                "update tasks set title = $2, brief = coalesce($3, brief), updated_at = now() where id = $1",
            )
            .bind(&current.id)
            .bind(&title)
            .bind(text("brief"))
            .execute(&o.db)
            .await?;
            let t = o.task(&current.id).await?.context("the task vanished")?;
            tell_brain(o, &t, &node.name);
            return Ok(format!(
                "You now work on {} ({}): {}.",
                t.key(),
                t.id,
                t.title
            ));
        }
        let brief = text("brief").unwrap_or_else(|| title.clone());
        new_task(o, &project, None, &title, &brief, &agent_id, s, &run_id).await?
    };
    // The session's run (and its agent) move to the target, which runs on the session's node
    // with its plan approved.
    sqlx::query(
        "update tasks set agent_id = $2, run_id = $3, node_id = $4, running = true,
                status = 'running', plan_approved = true, dispatched_at = now(),
                session_id = coalesce($5, session_id), archived_at = null, updated_at = now()
          where id = $1",
    )
    .bind(&target.id)
    .bind(&agent_id)
    .bind(&run_id)
    .bind(&s.node_id)
    .bind(&s.session_id)
    .execute(&o.db)
    .await?;
    sqlx::query("update agents set project = $2 where id = $1")
        .bind(&agent_id)
        .bind(&target.project)
        .execute(&o.db)
        .await?;
    if target.id != current.id {
        // The session's first task held only its first lines: they, its run and its questions
        // follow it, and the empty task goes.
        for q in [
            "update task_events set task_id = $2 where task_id = $1",
            "update runs set task_id = $2, project = (select project from tasks where id = $2) where task_id = $1",
            "update human_items set task_id = $2 where task_id = $1",
            "update messages set task_id = $2 where task_id = $1",
        ] {
            sqlx::query(q)
                .bind(&current.id)
                .bind(&target.id)
                .execute(&o.db)
                .await?;
        }
        sqlx::query("delete from tasks where id = $1 and agent_id = $2")
            .bind(&current.id)
            .bind(&agent_id)
            .execute(&o.db)
            .await?;
        sqlx::query("update owner_sessions set task_id = $2 where id = $1")
            .bind(s.id)
            .bind(&target.id)
            .execute(&o.db)
            .await?;
    }
    let t = o.task(&target.id).await?.context("the task vanished")?;
    o.note(
        &t,
        "note",
        &format!(
            "🖥 The owner's own Claude Code session on <b>{}</b> took this task over.",
            esc(&node.name)
        ),
    )
    .await;
    // What waited for the task while nobody was on it, handed to the session now.
    let waiting: Vec<(i64, String)> = sqlx::query_as(
        "update messages set run_id = $2 where task_id = $1 and from_agent is null and run_id is null
         returning id, text",
    )
    .bind(&t.id)
    .bind(&run_id)
    .fetch_all(&o.db)
    .await
    .unwrap_or_default();
    let said = format!(
        "You now work on {} ({}), in project {}: {}.",
        t.key(),
        t.id,
        t.project,
        t.title
    );
    decide(o, s, true, &said, &agent_id, &t.id, &run_id);
    if let Ok(peer) = s.node_id.parse::<EndpointId>() {
        for (_, text) in waiting {
            o.server.send(
                peer,
                Body::SendToRun {
                    agent_id: agent_id.clone(),
                    task_id: t.id.clone(),
                    run_id: run_id.clone(),
                    text,
                },
            );
        }
    }
    tell_brain(o, &t, &node.name);
    Ok(said)
}

/// The node says a session left, or its process exited.
pub async fn left(o: &Arc<Orchestrator>, peer: EndpointId, l: SessionLeft) -> Result<()> {
    let s: Option<OwnerSession> = sqlx::query_as(
        "select * from owner_sessions where request = $1 and node_id = $2 and state in ('active', 'leaving')",
    )
    .bind(&l.request)
    .bind(peer.to_string())
    .fetch_optional(&o.db)
    .await?;
    let Some(s) = s else {
        return Ok(());
    };
    let (Some(task_id), Some(run_id)) = (s.task_id.clone(), s.run_id.clone()) else {
        return Ok(());
    };
    // A hand-off asked for, the window still open: nothing goes to the fleet from it any more,
    // and the hand-off waits for the process to exit.
    if l.handoff && !l.exited {
        sqlx::query("update owner_sessions set state = 'leaving', handoff = true where id = $1")
            .bind(s.id)
            .execute(&o.db)
            .await?;
        return Ok(());
    }
    let handoff = l.handoff || s.handoff;
    sqlx::query("update owner_sessions set state = $2, ended_at = now() where id = $1")
        .bind(s.id)
        .bind(if handoff { "handed_off" } else { "left" })
        .execute(&o.db)
        .await?;
    sqlx::query(
        "update runs set status = 'ended', ended_at = now(), outcome = $2 where run_id = $1 and ended_at is null",
    )
    .bind(&run_id)
    .bind(if handoff { "handed off" } else { "left" })
    .execute(&o.db)
    .await?;
    let Some(task) = o.task(&task_id).await? else {
        return Ok(());
    };
    if task.run_id.as_deref() != Some(run_id.as_str()) {
        return Ok(());
    }
    if !handoff {
        sqlx::query(
            "update tasks set running = false, status = case when status = 'done' then status else 'waiting' end,
                    updated_at = now() where id = $1 and run_id = $2",
        )
        .bind(&task.id)
        .bind(&run_id)
        .execute(&o.db)
        .await?;
        o.note(
            &task,
            "note",
            "🖥 The owner's session left; the task waits for them (or a hand-off).",
        )
        .await;
        return Ok(());
    }
    // A worker of the project resumes the very Claude session, on that node, in its folder.
    let agent = match human::pick_implementor(o, &task.project).await? {
        Some(name) => tasks::find_agent(o, &name).await?,
        None => None,
    };
    let agent_id = match agent {
        Some(a) => a.id,
        None => {
            tasks::create_agent(
                o,
                &task.project,
                &crate::model::NewAgent {
                    name: format!("{}-dev", tasks::slugify(&task.project)),
                    role: "implementor".into(),
                },
            )
            .await?
            .id
        }
    };
    sqlx::query(
        "update tasks set running = false, status = 'queued', agent_id = $3, node_id = $4,
                session_id = coalesce($5, session_id), plan_approved = true, updated_at = now()
          where id = $1 and run_id = $2",
    )
    .bind(&task.id)
    .bind(&run_id)
    .bind(&agent_id)
    .bind(&s.node_id)
    .bind(&s.session_id)
    .execute(&o.db)
    .await?;
    o.note(
        &task,
        "note",
        "🖥 The owner handed their session over: the fleet resumes it to finish the task.",
    )
    .await;
    let task = o.task(&task.id).await?.context("the task vanished")?;
    let prompt = "[Handed over from the owner's own session] The owner closed their Claude Code \
                  window and asked the fleet to finish this task. Carry on from where the \
                  conversation stands; you now run as a fleet agent (your `fleet agent` commands \
                  are your own task's, as a worker's). Complete it with `fleet agent complete` \
                  when it is done."
        .to_owned();
    tasks::dispatch(o, &task, Some(prompt), task.session_id.clone()).await?;
    Ok(())
}

/// The folder a handed-off session's run works in: its own, when the task was handed over by one.
pub async fn work_dir(o: &Orchestrator, task_id: &str) -> Result<Option<String>> {
    Ok(sqlx::query_scalar(
        "select cwd from owner_sessions where task_id = $1 and state = 'handed_off'
          order by id desc limit 1",
    )
    .bind(task_id)
    .fetch_optional(&o.db)
    .await?)
}

/// Whether a task's agent is a joined session's: such a task is never started on a node; it
/// waits for the owner.
pub async fn waits_for_owner(o: &Orchestrator, task: &TaskRow) -> Result<bool> {
    let Some(agent) = &task.agent_id else {
        return Ok(false);
    };
    let role: Option<String> = sqlx::query_scalar("select role from agents where id = $1")
        .bind(agent)
        .fetch_optional(&o.db)
        .await?;
    Ok(role.as_deref() == Some(SESSION_ROLE))
}

fn decide(
    o: &Orchestrator,
    s: &OwnerSession,
    approved: bool,
    text: &str,
    agent: &str,
    task: &str,
    run: &str,
) {
    if let Ok(peer) = s.node_id.parse::<EndpointId>() {
        o.server.send(
            peer,
            Body::SessionDecision(Box::new(SessionDecision {
                request: s.request.clone(),
                approved,
                text: text.to_owned(),
                agent_id: agent.to_owned(),
                task_id: task.to_owned(),
                run_id: run.to_owned(),
            })),
        );
    }
}

/// What a session is told once it joined.
fn guide(task: &TaskRow) -> String {
    format!(
        "Joined the fleet: you are task {} ({}), in project {}, on the owner's approval.\n\
         - Say what you work on: `fleet session scope --title \"...\"` (in this folder's project, \
         or `--project p`), `--ticket BIOINS-6250`, or `--task F-2240` (its agent is stopped).\n\
         - You speak to the fleet as the orchestrator does: `fleet agent tasks`, `task-log F-n`, \
         `db \"select ...\" --gap \"why\"`, `create-task`, `send-to-task`, `stop-task`, `jira ...`, \
         and on your own task `milestones`, `done`, `link`, `external`, `complete`. Admin changes \
         are still proposals the owner approves.\n\
         - What the fleet writes to your task comes back with your next fleet command (and, once \
         `fleet session setup` ran, with the owner's next message).\n\
         - Leave with `fleet session leave` (the task waits for the owner) or \
         `fleet session leave --handoff` (the fleet finishes it once this window closes).",
        task.key(),
        task.id,
        task.project
    )
}

/// The project whose checkout on `node` holds `cwd`, the deepest one if several do.
pub fn project_of(mappings: &[fleet_proto::ProjectMapping], cwd: &str) -> Option<String> {
    let norm = |p: &str| {
        p.replace('\\', "/")
            .trim_end_matches('/')
            .to_ascii_lowercase()
    };
    let cwd = norm(cwd);
    mappings
        .iter()
        .filter(|m| {
            let root = norm(&m.path);
            !root.is_empty() && (cwd == root || cwd.starts_with(&format!("{root}/")))
        })
        .max_by_key(|m| m.path.len())
        .map(|m| m.project.clone())
}

/// The project that tracks a ticket's key (`BIOINS-6250` → the project whose Jira key is `BIOINS`).
async fn ticket_project(o: &Orchestrator, ticket: &str) -> Result<Option<String>> {
    let key = ticket
        .trim()
        .split('-')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    Ok(
        sqlx::query_scalar("select slug from projects where upper(jira_key) = $1 limit 1")
            .bind(key)
            .fetch_optional(&o.db)
            .await?,
    )
}

/// A project the fleet does not have: the owner decides (an `ask` on the session's task, whose
/// answer comes back with the session's next command).
async fn ask_project(
    o: &Arc<Orchestrator>,
    task: &TaskRow,
    agent_id: &str,
    project: &str,
) -> Result<String> {
    let row = human::create(
        o,
        NewItem {
            task: Some(task),
            project: None,
            agent_id: Some(agent_id.to_owned()),
            kind: "ask",
            blocking: true,
            payload: json!({
                "question": format!(
                    "Your own Claude Code session wants to work in project \"{project}\", which the fleet does not have. What should it do?"
                ),
                "options": [
                    {"label": "I'll add the project", "description": "Add it on the web (Projects), then tell the session to scope again."},
                    {"label": "Use the fleet's own project", "description": format!("Keep the work in {}", o.cfg.brain_project)},
                    {"label": "Another project", "description": "Reply with the project's name."}
                ],
            }),
            node_id: None,
            call_id: None,
        },
    )
    .await?;
    Ok(format!(
        "The fleet has no project \"{project}\": the owner was asked what to do (Q-{}). Their \
         answer comes back with your next fleet command; meanwhile you stay on {}.",
        row.id,
        task.key()
    ))
}

/// A task for the session, running on its node under its run, plan approved, never dispatched.
#[allow(clippy::too_many_arguments)]
async fn new_task(
    o: &Orchestrator,
    project: &str,
    id: Option<&str>,
    title: &str,
    brief: &str,
    agent_id: &str,
    s: &OwnerSession,
    run_id: &str,
) -> Result<TaskRow> {
    let id = match id {
        Some(id) => id.to_owned(),
        None => {
            let n: i32 = sqlx::query_scalar(
                "update projects set next_ticket = next_ticket + 1 where slug = $1 returning next_ticket - 1",
            )
            .bind(project)
            .fetch_one(&o.db)
            .await
            .with_context(|| format!("no project {project}"))?;
            format!("{project}-{n}")
        }
    };
    if o.task(&id).await?.is_some() {
        bail!("task {id} already exists");
    }
    sqlx::query(
        "insert into tasks (id, project, title, brief, agent_id, status, running, plan_approved,
                            node_id, run_id, dispatched_at, session_id)
         values ($1, $2, $3, $4, $5, 'running', true, true, $6, $7, now(), $8)",
    )
    .bind(&id)
    .bind(project)
    .bind(title)
    .bind(brief)
    .bind(agent_id)
    .bind(&s.node_id)
    .bind(run_id)
    .bind(&s.session_id)
    .execute(&o.db)
    .await?;
    sqlx::query(
        "insert into runs (run_id, task_id, project, agent_id, node_id, session_id)
         values ($1, $2, $3, $4, $5, $6) on conflict (run_id) do update set task_id = excluded.task_id",
    )
    .bind(run_id)
    .bind(&id)
    .bind(project)
    .bind(agent_id)
    .bind(&s.node_id)
    .bind(&s.session_id)
    .execute(&o.db)
    .await?;
    o.audit(
        "owner (via session)",
        "task.create",
        json!({"task": id, "agent": agent_id}),
    )
    .await;
    o.task(&id).await?.context("the task vanished")
}

fn tell_brain(o: &Arc<Orchestrator>, task: &TaskRow, node: &str) {
    tasks::notify_brain(
        o,
        task,
        format!(
            "[The owner's own Claude Code session joined the fleet] It works on {} ({}, project {}) \
             from {node}. It speaks with your powers; the work is the owner's own, so do not \
             direct it unless they ask.",
            task.key(),
            task.id,
            task.project
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_belongs_to_the_deepest_project_holding_it() {
        let node = vec![
            fleet_proto::ProjectMapping {
                project: "repos".into(),
                path: r"C:\repos".into(),
            },
            fleet_proto::ProjectMapping {
                project: "fleet".into(),
                path: r"C:\repos\agent-management".into(),
            },
        ];
        assert_eq!(
            project_of(&node, r"C:\Repos\agent-management\crates").as_deref(),
            Some("fleet")
        );
        assert_eq!(
            project_of(&node, r"C:\repos\other").as_deref(),
            Some("repos")
        );
        assert_eq!(
            project_of(&node, r"C:\repository"),
            None,
            "a prefix is not a folder"
        );
        assert_eq!(project_of(&node, r"C:\Users\me"), None);
    }
}
