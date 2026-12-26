//! The JSON API behind the web UI.
//!
//! The UI is a single-page app, so this is the whole of what it can see and do. Two rules hold
//! everywhere in here:
//!
//! - **Explicit shapes.** Nothing serialises a database row straight to the wire. Rows carry
//!   things the browser must never see (`nodes.auth_secret` is the sharp one), so every
//!   response is built field by field. A new column is then invisible until someone adds it
//!   here on purpose.
//! - **No new authority.** Every mutation goes through the same `admin`, `human`, `tasks` and
//!   `secretary` entry points the Telegram side uses, with `Actor::Owner`. This module parses
//!   and validates; it never decides.
//!
//! Authentication is the session cookie [`super::web`] sets from a magic link. It is
//! `SameSite=Strict`, which is also what keeps another site from driving this API in the
//! owner's browser; mutations additionally require a JSON content type, which a cross-site
//! form post cannot send.

use std::sync::Arc;

use anyhow::{Context, Result};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    admin::{self, Actor, AdminAction, Ref},
    core::Orchestrator,
    human::{self, Answer},
    model::{AgentRow, HumanItemRow, NodeRow, RuleRow, TaskRow, TodoRow},
    secretary,
    stuck::{Doing, Turn},
};

type O = Arc<Orchestrator>;

pub fn router() -> Router<O> {
    Router::new()
        .route("/api/overview", get(overview))
        .route("/api/away", post(away_act))
        .route("/api/board", get(board))
        .route("/api/items/{id}", get(item).post(item_answer))
        .route("/api/tasks", get(tasks))
        .route("/api/tasks/{id}", get(task).post(task_act))
        .route("/api/tasks/{id}/events", get(task_events))
        .route("/api/tasks/{id}/history", get(task_history))
        .route("/api/refs", get(refs))
        .route("/api/tasks/{id}/stream", get(task_stream))
        .route("/api/tasks/{id}/links", post(task_link))
        .route("/api/tasks/{id}/attachments", post(task_attach))
        .route("/api/attachments/{id}", get(attachment))
        .route("/api/attachments/{id}/file", get(attachment_file))
        .route("/api/runs", get(runs))
        .route("/api/projects", get(projects).post(projects_act))
        .route("/api/projects/{slug}", get(project).post(project_act))
        .route("/api/secrets", get(secrets).post(secrets_act))
        .route("/api/secrets/{id}", get(secret).post(secret_act))
        .route("/api/nodes", get(nodes).post(nodes_act))
        .route("/api/nodes/{id}", get(node).post(node_act))
        .route("/api/agents", get(agents).post(agents_act))
        .route("/api/inbox", get(inbox).post(inbox_act))
        .route("/api/habits", get(habits).post(habits_act))
        .route("/api/rules", get(rules).post(rules_act))
        .route("/api/triage", get(triage).post(triage_act))
        .route("/api/retro", get(retro).post(retro_act))
        .route("/api/roadmap", get(roadmap).post(roadmap_act))
        .route("/api/features", get(features_list))
        .route("/api/features/{id}", get(feature_detail).post(feature_act))
        .route("/api/refine/{id}", get(refine_get).post(refine_act))
        .route("/api/roadmap/ticket", get(roadmap_ticket))
        .route("/api/jira", get(jira_issues).post(jira_act))
        .route("/api/jira/issue", get(jira_issue))
        .route("/api/calendar", get(calendar).post(calendar_act))
        .route(
            "/api/integrations",
            get(integrations).post(integrations_act),
        )
        .route("/api/accounts", get(accounts).post(accounts_act))
        .route("/api/people", get(people).post(people_act))
        .route("/api/people/{id}", get(person).post(person_act))
        .route("/api/kit", get(kit).post(kit_act))
        .route("/api/kit/{id}", get(kit_item))
        .route("/api/invite", post(invite))
}

// ---------------------------------------------------------------- plumbing

/// An API error the browser can render: a status and a message, as JSON.
struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": self.1}))).into_response()
    }
}

impl From<anyhow::Error> for ApiError {
    /// Anything a handler returns with `?`. The owner is the only reader, and the messages are
    /// the same ones Telegram shows them, so they are passed through rather than swallowed.
    fn from(e: anyhow::Error) -> Self {
        ApiError(StatusCode::BAD_REQUEST, format!("{e:#}"))
    }
}

impl From<sqlx::Error> for ApiError {
    /// A query that failed is the server's fault, not the request's, so it reads as a 500.
    fn from(e: sqlx::Error) -> Self {
        tracing::warn!("api query failed: {e:#}");
        ApiError(
            StatusCode::INTERNAL_SERVER_ERROR,
            "the database query failed".into(),
        )
    }
}

type Api = std::result::Result<Json<Value>, ApiError>;

/// Every handler starts here. Unauthenticated reads and writes both get a 401 with a hint the
/// UI turns into its sign-in screen.
async fn auth(o: &Orchestrator, h: &HeaderMap) -> std::result::Result<(), ApiError> {
    if super::web::authed(o, h).await {
        return Ok(());
    }
    Err(ApiError(
        StatusCode::UNAUTHORIZED,
        "Send /web to the orchestrator bot in Telegram for a login link.".into(),
    ))
}

/// A mutation additionally insists on a JSON body. The session cookie is `SameSite=Strict`, so
/// a cross-site request does not carry it at all; this is the second lock, because a form post
/// (`application/x-www-form-urlencoded`) is the one cross-site shape that needs no preflight.
fn json_only(h: &HeaderMap) -> std::result::Result<(), ApiError> {
    let ok = h
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"));
    if ok {
        return Ok(());
    }
    Err(ApiError(
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "expected a JSON body".into(),
    ))
}

macro_rules! guard {
    ($o:expr, $h:expr) => {
        auth(&$o, &$h).await?
    };
    ($o:expr, $h:expr, write) => {{
        auth(&$o, &$h).await?;
        json_only(&$h)?;
    }};
}

/// What a POST body says to do. The `op` names match what the old forms sent, so the actions
/// are the ones already covered by tests and audited by name.
#[derive(Deserialize, Default)]
struct Act {
    #[serde(default)]
    op: String,
    #[serde(default)]
    body: Value,
}

/// A string field of an action body, trimmed; absent and blank are the same thing.
fn s(v: &Value, key: &str) -> Option<String> {
    v[key]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn need(v: &Value, key: &str) -> Result<String> {
    s(v, key).with_context(|| format!("{key} is required"))
}

// ---------------------------------------------------------------- shapes

fn task_json(t: &TaskRow) -> Value {
    json!({
        "id": t.id,
        // The short handle the owner names this task by, everywhere a task is shown.
        "key": t.key(),
        "project": t.project,
        "title": t.title,
        "status": t.status,
        "running": t.running,
        "agent": t.agent_id,
        "node": t.node_id,
        "session": t.session_id,
        "created_at": t.created_at,
        "updated_at": t.updated_at,
        // Set while the nightly archive keeps this done task off the board.
        "archived_at": t.archived_at,
    })
}

type Turns = std::collections::HashMap<String, Turn<chrono::DateTime<chrono::Utc>>>;

/// What a task's agent is doing (see `stuck::doing`).
fn doing(t: &TaskRow, turns: &Turns) -> Doing {
    crate::stuck::doing(t.running, t.dispatched_at, turns.get(&t.id))
}

/// Whether a task's agent is at work this moment: its session is live and in the middle of a
/// turn. Claude keeps a session open after it answers, idle until the node closes it, so `running`
/// (a live session) alone says an agent is busy that finished its turn minutes ago.
fn working(t: &TaskRow, turns: &Turns) -> bool {
    matches!(doing(t, turns), Doing::Working(_))
}

/// Where the turn of each of these tasks with a live session stands (see `stuck::turns`): enough
/// to say which are at work.
async fn live_turns(o: &Orchestrator, rows: &[TaskRow]) -> Result<Turns> {
    let live: Vec<String> = rows
        .iter()
        .filter(|t| t.running)
        .map(|t| t.id.clone())
        .collect();
    crate::stuck::turns(o, &live).await
}

/// The same for every task in progress, live or not, which is what a card needs to say how long
/// its agent has been idle since its last answer, before and after its session closes, and what
/// the inferred review waits since (`external::of_tasks`).
async fn open_turns(o: &Orchestrator, rows: &[TaskRow]) -> Result<Turns> {
    let open: Vec<String> = rows
        .iter()
        .filter(|t| t.running || t.status == crate::model::status::RUNNING)
        .map(|t| t.id.clone())
        .collect();
    crate::stuck::turns(o, &open).await
}

/// Tasks as `task_json` shows them, each with whether its agent is at work (`working`).
async fn tasks_json(o: &Orchestrator, rows: &[TaskRow]) -> Result<Vec<Value>> {
    Ok(tasks_json_with(rows, &live_turns(o, rows).await?))
}

/// The same, from turns already read (they must cover every live one of `rows`).
fn tasks_json_with(rows: &[TaskRow], turns: &Turns) -> Vec<Value> {
    rows.iter()
        .map(|t| {
            let mut v = task_json(t);
            v["working"] = json!(working(t, turns));
            v
        })
        .collect()
}

fn node_json(n: &NodeRow) -> Value {
    // Deliberately not `auth_secret`: it never leaves the vault side of the process. The UI
    // only needs to know whether one is set.
    json!({
        "id": n.id,
        "name": n.name,
        "os": n.os,
        "version": n.app_version,
        "online": n.online,
        "last_seen": n.last_seen,
        "command": n.claude_command.0,
        "auth_mode": n.auth_mode,
        "has_auth_secret": n.auth_secret.is_some(),
        "max_agents": n.max_agents,
        "running": n.running.0,
        "projects": n.projects.0.iter().map(|p| json!({"project": p.project, "path": p.path})).collect::<Vec<_>>(),
        "disk": crate::disk::json(n),
        "claude_usage": crate::usage::json(n),
        // Where it clones assigned projects (null: its default, ~/fleet-projects).
        "projects_root": n.projects_root,
    })
}

fn item_json(i: &HumanItemRow) -> Value {
    json!({
        "id": i.id,
        "kind": i.kind,
        // A task's page lists every item it ever had, so each one has to say whether it is still
        // waiting: without this an answered question read as open (`state` undefined), and the
        // page told the owner they were being waited on after they had answered.
        "state": i.state,
        "blocking": i.blocking,
        "project": i.project,
        "task": i.task_id,
        "agent": i.agent_id,
        "created_at": i.created_at,
        "summary": crate::web::item_summary(i),
        // An agent's request can be put off or closed (see `snooze`): what the page offers.
        "snoozed_until": i.snoozed_until.filter(|u| *u > chrono::Utc::now()),
        "snoozable": crate::snooze::snoozable(i),
        "closable": crate::snooze::closable(i),
    })
}

fn agent_json(a: &AgentRow) -> Value {
    json!({
        "id": a.id,
        "name": a.name,
        "role": a.role,
        "project": a.project,
        "preferred_node": a.preferred_node,
        "model": a.model,
        "effort": a.effort,
    })
}

// ---------------------------------------------------------------- overview

async fn overview(State(o): State<O>, h: HeaderMap) -> Api {
    guard!(o, h);
    let items = human::open_items(&o).await?;
    // Work only: not the fleet's own sessions, nor a planner's estimate sessions.
    let tasks: Vec<TaskRow> = sqlx::query_as(
        "select * from tasks where id <> all($1) and status <> 'done'
           and kind is distinct from 'estimate' order by updated_at desc limit 50",
    )
    .bind(crate::model::BUILTIN_TASKS)
    .fetch_all(&o.db)
    .await?;
    let nodes: Vec<NodeRow> = sqlx::query_as("select * from nodes order by name")
        .fetch_all(&o.db)
        .await?;
    // One row per project for the landing page, so the owner sees where the work is without
    // opening anything.
    let per_project: Vec<(String, String, Option<String>, i64, i64, i64)> = sqlx::query_as(
        "select p.slug, p.name, p.color,
                count(t.id) filter (where t.status not in ('done','stopped','failed')) as open,
                count(t.id) filter (where t.running) as running,
                count(t.id) as total
         from projects p left join tasks t on t.project = p.slug and t.id not in ('brain','secretary','retro','triage')
                                           and t.kind is distinct from 'estimate'
         group by p.slug, p.name, p.color order by p.slug",
    )
    .fetch_all(&o.db)
    .await?;
    // How many agents are at work in each, which is not how many sessions are open: Claude keeps a
    // session open, idle, for a while after it answers.
    let live: Vec<TaskRow> = sqlx::query_as(
        "select * from tasks where running and id <> all($1) and kind is distinct from 'estimate'",
    )
    .bind(crate::model::BUILTIN_TASKS)
    .fetch_all(&o.db)
    .await?;
    let turns = live_turns(&o, &live).await?;
    let working_in = |slug: &str| {
        live.iter()
            .filter(|t| t.project == slug && working(t, &turns))
            .count()
    };
    let (todos, sessions_today): (i64, i64) = sqlx::query_as(
        "select (select count(*) from todos where status = 'open'),
                (select count(*) from runs where started_at > now() - interval '24 hours')",
    )
    .fetch_one(&o.db)
    .await?;
    Ok(Json(json!({
        "items": items.iter().map(item_json).collect::<Vec<_>>(),
        // Every live one of them is in `live`, whose turns are read already.
        "tasks": tasks_json_with(&tasks, &turns),
        "nodes": nodes.iter().map(node_json).collect::<Vec<_>>(),
        // With each project's colour: the web UI marks everything of a project with it.
        "projects": per_project.iter().map(|(slug, name, color, open, running, total)| json!({
            "slug": slug, "name": name, "open": open, "running": running, "total": total,
            "working": working_in(slug),
            "color": crate::admin::project_color(slug, color.as_deref()),
        })).collect::<Vec<_>>(),
        "todos_open": todos,
        "sessions_today": sessions_today,
        // What the web UI's sidebar says it runs: this orchestrator's release.
        "release": fleet_proto::BUILD_VERSION,
        // The owner's away setting while it holds (see `away`), so every page can say why the
        // fleet is quiet and offer the way back.
        "away": o.away.current().map(|a| json!({"since": a.since, "until": a.until})),
    })))
}

/// The owner's away setting: `set` (`until`: a date, a duration such as `7d`, or nothing for
/// "until I am back") and `clear`, which posts the catch-up. The same entry points as `/away`
/// and `/back` in Telegram.
async fn away_act(State(o): State<O>, h: HeaderMap, Json(a): Json<Act>) -> Api {
    guard!(o, h, write);
    let done = match a.op.as_str() {
        "set" => {
            let until = crate::away::parse_until(&s(&a.body, "until").unwrap_or_default())?;
            let until = crate::away::resolve(&o, &until).await?;
            crate::away::set(&o, Actor::Owner.audit_name(), until).await?
        }
        "clear" => crate::away::clear(&o, Actor::Owner.audit_name()).await?,
        other => return Err(anyhow::anyhow!("unknown action {other:?}").into()),
    };
    Ok(Json(json!({"done": done})))
}

/// Everything the board needs, in one call: one card per task, already carrying what the card
/// shows, so the page runs no query of its own and the columns are a pure grouping.
///
/// Unlike the overview this includes work that has just finished — a board with no "done" column
/// would hide the thing the owner most wants to see at a glance, that the fleet got somewhere.
async fn board(State(o): State<O>, h: HeaderMap) -> Api {
    guard!(o, h);
    // Open work always, finished work only while it is still news, and never what the nightly
    // archive has put away: that is the point of archiving. (The archive leaves `updated_at`
    // alone, so without the explicit test a task archived in the evening would stay on the board
    // until the next one.) A task counts as archived only while it is still done, so one worked
    // on again is never hidden. `limit` is a backstop: a fleet that somehow has hundreds of open
    // tasks should still render.
    // A planner's estimate session is not work, and has no column of its own to be in.
    let rows: Vec<TaskRow> = sqlx::query_as(
        "select * from tasks
         where id <> all($1)
           and kind is distinct from 'estimate'
           and (archived_at is null or status <> 'done')
           and (status not in ('done', 'stopped', 'failed')
                or updated_at > now() - interval '24 hours')
         order by updated_at desc limit 120",
    )
    .bind(crate::model::BUILTIN_TASKS)
    .fetch_all(&o.db)
    .await?;
    let ids: Vec<String> = rows.iter().map(|t| t.id.clone()).collect();
    // Two counts per card, both in one query each rather than one per row.
    let sessions: Vec<(String, i64)> = sqlx::query_as(
        "select task_id, count(*) from runs where task_id = any($1) group by task_id",
    )
    .bind(&ids)
    .fetch_all(&o.db)
    .await?;
    // Whether its agent is asleep until something wakes it: the next timer, and whether it also
    // waits on a condition (which has no time to show). An agent following its merge request
    // spends most of its life this way, and "Idle" would say nobody is on it.
    let wakeups: Vec<(String, Option<chrono::DateTime<chrono::Utc>>, bool)> = sqlx::query_as(
        "select task_id, min(fires_at) filter (where kind = 'timer'),
                coalesce(bool_or(kind in ('script', 'watch')), false)
         from wakeups where task_id = any($1) and state in ('armed', 'drafting')
         group by task_id",
    )
    .bind(&ids)
    .fetch_all(&o.db)
    .await?;
    let milestones: Vec<(String, i64, i64)> = sqlx::query_as(
        "select task_id, count(*) filter (where done), count(*)
         from milestones where task_id = any($1) group by task_id",
    )
    .bind(&ids)
    .fetch_all(&o.db)
    .await?;
    // What each has cost so far, all its runs together.
    let costs = crate::usage::cost_of_tasks(&o, &ids).await?;
    // What each task is waiting on, if anything. The blocking one wins: it is the one that has
    // actually stopped an agent, and a card has room to name one thing.
    let open = human::open_items(&o).await?;
    // What each task is about outside the fleet, for the whole board in one query.
    let links = crate::links::of_tasks(&o, &ids).await?;
    // And what each has produced, so a card can say there is something to open.
    let attachments = crate::attachments::of_tasks(&o, &ids).await?;
    // The ticket each works on, with its estimate and what the work has taken so far.
    let tickets = crate::estimates::TaskTickets::load(&o, &ids).await?;
    // Whether each agent is at work, or idle since its last answer; read once, so the card's
    // column and its review below agree.
    let turns = open_turns(&o, &rows).await?;
    // Whom each waits on outside the fleet, for the External approval column.
    let mut waits = crate::external::of_tasks(&o, &ids, &turns).await?;
    // Which Claude account each runs under (see `accounts`); none while no project has one.
    let mut chips = crate::accounts::task_chips(&o, &ids).await?;
    let cards: Vec<Value> = rows
        .iter()
        .map(|t| {
            let mut v = task_json(t);
            let doing = doing(t, &turns);
            v["working"] = json!(matches!(doing, Doing::Working(_)));
            v["links"] = json!(
                links
                    .iter()
                    .filter(|l| l.task_id == t.id)
                    .map(crate::links::json)
                    .collect::<Vec<_>>()
            );
            v["attachments"] = json!(
                attachments
                    .iter()
                    .filter(|a| a.task_id == t.id)
                    .map(crate::attachments::json)
                    .collect::<Vec<_>>()
            );
            v["sessions"] = json!(
                sessions
                    .iter()
                    .find(|(id, _)| *id == t.id)
                    .map_or(0, |(_, n)| *n)
            );
            let (done, total) = milestones
                .iter()
                .find(|(id, _, _)| *id == t.id)
                .map_or((0, 0), |(_, d, n)| (*d, *n));
            v["milestones_done"] = json!(done);
            v["milestones"] = json!(total);
            v["cost"] = crate::usage::cost_json(costs.iter().find(|c| c.0 == t.id));
            v["wakeup"] = match wakeups.iter().find(|(id, _, _)| *id == t.id) {
                Some((_, at, condition)) => json!({"at": at, "condition": condition}),
                None => Value::Null,
            };
            v["ticket"] = tickets.json(&t.id);
            v["external"] = waits.remove(&t.id).unwrap_or(Value::Null);
            v["account"] = chips.remove(&t.id).unwrap_or(Value::Null);
            v["brief"] = json!(crate::chat::clip(&t.brief, 240));
            // When the state on the card began, so it can count up: the turn its agent is
            // working through, the last answer of an agent in progress that is idle (whether its
            // session is still open or has closed, so the count does not start again when it
            // closes), and otherwise the last thing that happened to the task.
            v["since"] = json!(match doing {
                Doing::Working(at) => at.unwrap_or(t.updated_at),
                Doing::Idle(Some(at)) if t.status == crate::model::status::RUNNING => at,
                Doing::Idle(_) => t.updated_at,
            });
            v["needs_you"] = match open
                .iter()
                .find(|i| i.task_id.as_deref() == Some(t.id.as_str()))
            {
                Some(i) => json!({
                    "id": i.id, "kind": i.kind, "blocking": i.blocking, "since": i.created_at,
                }),
                None => Value::Null,
            };
            v
        })
        .collect();
    Ok(Json(json!({ "tasks": cards })))
}

// ---------------------------------------------------------------- tasks and sessions

#[derive(Deserialize)]
struct TaskQuery {
    project: Option<String>,
    status: Option<String>,
    agent: Option<String>,
    /// Words to look for, each anywhere in the task: its id or F-key, title, brief, summary,
    /// status, agent, links and attachments (see `search`).
    q: Option<String>,
    /// Include the fleet's own standing sessions (the brain and the secretary), which are
    /// hidden by default because they are never "work".
    #[serde(default)]
    builtin: bool,
    /// Include archived tasks without searching. A query, or `status=archived` (only the archived
    /// ones), includes them anyway: someone looking for a task should find it however old it is.
    #[serde(default)]
    archived: bool,
    limit: Option<i64>,
    offset: Option<i64>,
}

/// Every task, filtered — the question the old dashboard could not answer, which only listed
/// what was unfinished and never per project.
async fn tasks(State(o): State<O>, h: HeaderMap, Query(q): Query<TaskQuery>) -> Api {
    guard!(o, h);
    let blank = |s: Option<String>| s.filter(|s| !s.trim().is_empty());
    let (rows, total) = crate::search::tasks(
        &o,
        &crate::search::Filter {
            project: blank(q.project),
            status: blank(q.status),
            agent: blank(q.agent),
            q: blank(q.q),
            builtin: q.builtin,
            estimates: false,
            archived: q.archived,
            limit: q.limit.unwrap_or(100).clamp(1, 500),
            offset: q.offset.unwrap_or(0).max(0),
        },
    )
    .await?;
    // How many sessions each listed task has had, so the list can say so without a query per
    // row.
    let ids: Vec<String> = rows.iter().map(|t| t.id.clone()).collect();
    let counts: Vec<(String, i64)> = sqlx::query_as(
        "select task_id, count(*) from runs where task_id = any($1) group by task_id",
    )
    .bind(&ids)
    .fetch_all(&o.db)
    .await?;
    let turns = live_turns(&o, &rows).await?;
    let tasks: Vec<Value> = rows
        .iter()
        .map(|t| {
            let mut v = task_json(t);
            v["working"] = json!(working(t, &turns));
            let n = counts
                .iter()
                .find(|(id, _)| *id == t.id)
                .map(|(_, n)| *n)
                .unwrap_or(0);
            v["sessions"] = json!(n);
            v
        })
        .collect();
    Ok(Json(json!({"tasks": tasks, "total": total})))
}

#[derive(Deserialize)]
struct RunQuery {
    project: Option<String>,
    task: Option<String>,
    agent: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

/// The fleet's sessions, newest first: every agent process the fleet has started, filterable by
/// project, task or agent.
async fn runs(State(o): State<O>, h: HeaderMap, Query(q): Query<RunQuery>) -> Api {
    guard!(o, h);
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    let offset = q.offset.unwrap_or(0).max(0);
    const WHERE: &str = "where ($1::text is null or r.project = $1)
           and ($2::text is null or r.task_id = $2)
           and ($3::text is null or r.agent_id = $3)";
    let rows: Vec<(
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        String,
        Option<String>,
        chrono::DateTime<chrono::Utc>,
        Option<chrono::DateTime<chrono::Utc>>,
        Option<String>,
        Option<f64>,
    )> = sqlx::query_as(&format!(
        "select r.run_id, r.task_id, r.project, r.agent_id, r.node_id, r.session_id, r.status,
                r.outcome, r.started_at, r.ended_at, t.title, {cost}::float8
         from runs r left join tasks t on t.id = r.task_id
         {WHERE} order by r.started_at desc limit $4 offset $5",
        cost = crate::usage::RUN_COST_SQL
    ))
    .bind(&q.project)
    .bind(&q.task)
    .bind(&q.agent)
    .bind(limit)
    .bind(offset)
    .fetch_all(&o.db)
    .await?;
    let total: i64 = sqlx::query_scalar(&format!("select count(*) from runs r {WHERE}"))
        .bind(&q.project)
        .bind(&q.task)
        .bind(&q.agent)
        .fetch_one(&o.db)
        .await?;
    Ok(Json(json!({
        "runs": rows.iter().map(|r| json!({
            "run_id": r.0, "task": r.1, "project": r.2, "agent": r.3, "node": r.4,
            "session": r.5, "status": r.6, "outcome": r.7,
            "started_at": r.8, "ended_at": r.9, "title": r.10, "cost_usd": r.11,
        })).collect::<Vec<_>>(),
        "total": total,
    })))
}

async fn task(State(o): State<O>, h: HeaderMap, Path(id): Path<String>) -> Api {
    guard!(o, h);
    let t = o.task(&id).await?.context("no such task")?;
    let milestones: Vec<(i32, String, bool)> =
        sqlx::query_as("select idx, title, done from milestones where task_id = $1 order by idx")
            .bind(&id)
            .fetch_all(&o.db)
            .await?;
    #[allow(clippy::type_complexity)]
    let sessions: Vec<(
        String,
        Option<String>,
        Option<String>,
        String,
        Option<String>,
        chrono::DateTime<chrono::Utc>,
        Option<chrono::DateTime<chrono::Utc>>,
        Option<f64>,
        Option<String>,
    )> = sqlx::query_as(&format!(
        "select r.run_id, r.node_id, r.session_id, r.status, r.outcome, r.started_at, r.ended_at,
                    {}::float8,
                    (select coalesce(a.label, a.name) from claude_accounts a where a.id = r.claude_account)
             from runs r where r.task_id = $1 order by r.started_at desc",
        crate::usage::RUN_COST_SQL
    ))
    .bind(&id)
    .fetch_all(&o.db)
    .await?;
    let items: Vec<HumanItemRow> =
        sqlx::query_as("select * from human_items where task_id = $1 order by id desc limit 50")
            .bind(&id)
            .fetch_all(&o.db)
            .await?;
    let mut v = task_json(&t);
    let turns = open_turns(&o, std::slice::from_ref(&t)).await?;
    v["working"] = json!(working(&t, &turns));
    // Its refinement board, if it has one (see `refine`).
    v["refine"] = crate::refine::summary(&o, &t.id).await?;
    v["brief"] = json!(t.brief);
    v["model"] = json!(t.model);
    v["effort"] = json!(t.effort);
    v["run_id"] = json!(t.run_id);
    v["topic_id"] = json!(t.topic_id);
    // A workflow's settings, which the owner controls here (`workflows::apply`).
    v["workflow"] = json!(crate::workflows::info(&o, &t.id).await?);
    v["links"] = json!(
        crate::links::of_task(&o, &t.id)
            .await?
            .iter()
            .map(crate::links::json)
            .collect::<Vec<_>>()
    );
    v["attachments"] = json!(
        crate::attachments::of_task(&o, &t.id)
            .await?
            .iter()
            .map(crate::attachments::json)
            .collect::<Vec<_>>()
    );
    // The agent's closing words, kept since the archive made "what did that task end up as" a
    // question asked weeks later.
    v["summary"] = json!(
        sqlx::query_scalar::<_, Option<String>>("select summary from tasks where id = $1")
            .bind(&t.id)
            .fetch_one(&o.db)
            .await?
    );
    v["cost"] = crate::usage::cost_json(
        crate::usage::cost_of_tasks(&o, std::slice::from_ref(&t.id))
            .await?
            .first(),
    );
    v["ticket"] = crate::estimates::TaskTickets::load(&o, std::slice::from_ref(&t.id))
        .await?
        .json(&t.id);
    v["external"] = crate::external::of_tasks(&o, std::slice::from_ref(&t.id), &turns)
        .await?
        .remove(&t.id)
        .unwrap_or(Value::Null);
    v["account"] = crate::accounts::task_chips(&o, std::slice::from_ref(&t.id))
        .await?
        .remove(&t.id)
        .unwrap_or(Value::Null);
    Ok(Json(json!({
        // What the page offers for "waiting on someone else": the server's list, so the two
        // never disagree about a kind.
        "external_kinds": crate::external::kinds_json(),
        "task": v,
        "milestones": milestones.iter().map(|(i, title, done)| json!({"idx": i, "title": title, "done": done})).collect::<Vec<_>>(),
        "sessions": sessions.iter().map(|r| json!({
            "run_id": r.0, "node": r.1, "session": r.2, "status": r.3,
            "outcome": r.4, "started_at": r.5, "ended_at": r.6, "cost_usd": r.7,
            // The Claude account it signed in with (null: the node's own login).
            "account": r.8,
        })).collect::<Vec<_>>(),
        "items": items.iter().map(item_json).collect::<Vec<_>>(),
    })))
}

/// A task's history (see `history`): its stages and how long each took, a few totals, and
/// everything that happened to it in order, with its ticket's status changes read from Jira.
async fn task_history(State(o): State<O>, h: HeaderMap, Path(id): Path<String>) -> Api {
    guard!(o, h);
    Ok(Json(
        crate::history::of_task(&o, &id)
            .await?
            .context("no such task")?,
    ))
}

#[derive(Deserialize)]
struct RefsQuery {
    /// Codes, comma-separated: `F-1064,Q-87,W-38`.
    codes: String,
}

/// What the fleet's short codes stand for (see `refs`): a card for each one that names something,
/// for the page's hover cards; a code that names nothing is left out.
async fn refs(State(o): State<O>, h: HeaderMap, Query(q): Query<RefsQuery>) -> Api {
    guard!(o, h);
    let codes: Vec<String> = q
        .codes
        .split(',')
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .take(crate::refs::MAX_CODES)
        .map(str::to_owned)
        .collect();
    Ok(Json(
        json!({ "refs": crate::refs::resolve(&o, &codes).await? }),
    ))
}

/// Where a text handed to a task went, as the UI says it.
fn delivered_json(d: crate::tasks::Delivered) -> &'static str {
    match d {
        crate::tasks::Delivered::ToRun => "to_run",
        crate::tasks::Delivered::Queued => "queued",
    }
}

/// The owner's own changes to a task: its fields, stopping it, and writing to it. Each one is a
/// `tasks::owner_*` entry point, the same delivery and stop Telegram's topic and `/stop` use.
async fn task_act(
    State(o): State<O>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(a): Json<Act>,
) -> Api {
    guard!(o, h, write);
    match a.op.as_str() {
        "edit" => {
            // Absent or null: unchanged. Anything else must be a string (empty model or effort:
            // back to the agent's default).
            let field = |k: &str| -> Result<Option<String>> {
                match &a.body[k] {
                    Value::Null => Ok(None),
                    Value::String(v) => Ok(Some(v.clone())),
                    other => anyhow::bail!("{k} must be a string, not {other}"),
                }
            };
            let e = crate::tasks::owner_edit(
                &o,
                &id,
                crate::tasks::TaskEdit {
                    title: field("title")?,
                    brief: field("brief")?,
                    model: field("model")?,
                    effort: field("effort")?,
                },
            )
            .await?;
            let mut task = task_json(&e.task);
            task["working"] = json!(working(
                &e.task,
                &live_turns(&o, std::slice::from_ref(&e.task)).await?
            ));
            task["brief"] = json!(e.task.brief);
            task["model"] = json!(e.task.model);
            task["effort"] = json!(e.task.effort);
            let mut done = String::from("Saved.");
            match (e.brief_sent, &e.brief_error) {
                (Some(crate::tasks::Delivered::ToRun), _) => {
                    done.push_str(" The agent was sent the new brief.")
                }
                (Some(crate::tasks::Delivered::Queued), _) => done.push_str(
                    " The new brief is kept for the agent: no node can take the task right now.",
                ),
                (None, Some(why)) => {
                    done = format!("Saved, but the agent could not be told of the new brief: {why}")
                }
                (None, None) => {}
            }
            if e.changed.iter().any(|c| *c == "model" || *c == "effort") {
                done.push_str(" The model and effort apply from the task's next run.");
            }
            Ok(Json(json!({
                "task": task,
                "changed": e.changed,
                "brief_sent": e.brief_sent.map(delivered_json),
                "brief_error": e.brief_error,
                "done": done,
            })))
        }
        "stop" => {
            let (t, stopping) = crate::tasks::owner_stop(&o, &id).await?;
            Ok(Json(json!({
                "stopped": stopping,
                "done": if stopping {
                    format!("Stopping {}.", t.key())
                } else {
                    format!("{} has nothing to stop: it is {}.", t.key(), t.status)
                },
            })))
        }
        // A workflow's controls (`workflows::apply`): a schedule preset, pause, resume, delete,
        // who approves its plans, or run it now.
        "workflow" => {
            let action = need(&a.body, "action")?;
            let t = crate::tasks::owner_task(&o, &id).await?;
            let said = crate::workflows::apply(&o, &t.id, &action).await?;
            Ok(Json(json!({"done": said})))
        }
        "send" => {
            let text = need(&a.body, "text")?;
            // The brain is the one standing session the owner talks to; the others refuse
            // (`tasks::owner_task`).
            let d = if id == crate::model::BRAIN_TASK {
                crate::tasks::owner_send_brain(&o, &text).await?
            } else {
                crate::tasks::owner_send(&o, &id, &text).await?
            };
            Ok(Json(json!({
                "delivered": delivered_json(d),
                "done": match d {
                    crate::tasks::Delivered::ToRun => "Sent to the agent.",
                    crate::tasks::Delivered::Queued => {
                        "Kept for the agent: no node can take the task right now."
                    }
                },
            })))
        }
        // Whom it waits on outside the fleet (see `external`): the owner's word for it, which
        // replaces whatever an agent said, and the way back.
        "external_set" => {
            let s = crate::external::set(
                &o,
                &id,
                &need(&a.body, "kind")?,
                a.body["note"].as_str().unwrap_or_default(),
                Actor::Owner.audit_name(),
            )
            .await?;
            Ok(Json(json!({
                "done": format!("{} is {}.", s.task.key(), crate::external::label(s.kind)),
            })))
        }
        "external_clear" => {
            let (t, was) = crate::external::clear(&o, &id, Actor::Owner.audit_name()).await?;
            Ok(Json(json!({
                "cleared": was,
                "done": if was {
                    format!("{} no longer waits on anyone else.", t.key())
                } else {
                    format!("{} was not waiting on anyone.", t.key())
                },
            })))
        }
        other => Err(ApiError(
            StatusCode::BAD_REQUEST,
            format!("unknown operation {other:?}"),
        )),
    }
}

/// Attaches or removes one of a task's outside references. The owner's own hand: an agent does
/// the same thing through `link_add` (see `tools`), and the brain through the same tool.
async fn task_link(
    State(o): State<O>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(a): Json<Act>,
) -> Api {
    guard!(o, h, write);
    let reference = need(&a.body, "ref")?;
    if a.op == "remove" {
        let gone = crate::links::remove(&o, &id, &reference, "owner").await?;
        return Ok(Json(json!({"removed": gone})));
    }
    let l = crate::links::add(&o, &id, &reference, "owner").await?;
    crate::roadmap::on_link(&o, &l);
    Ok(Json(json!({"link": crate::links::json(&l)})))
}

/// The owner attaching to a task by hand: a link (`url`), a file in pieces (`begin`, one `chunk`
/// per piece of at most 1 MiB as base64, `finish`), or taking one away (`remove`). The same
/// checks as an agent's upload, in `attachments`.
async fn task_attach(
    State(o): State<O>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(a): Json<Act>,
) -> Api {
    guard!(o, h, write);
    let b = &a.body;
    match a.op.as_str() {
        "url" => {
            let row = crate::attachments::add_url(
                &o,
                &id,
                &need(b, "url")?,
                &need(b, "title")?,
                "owner",
                None,
            )
            .await?;
            Ok(Json(json!({"attachment": crate::attachments::json(&row)})))
        }
        "begin" => {
            let upload = crate::attachments::begin(
                &o,
                &id,
                &need(b, "title")?,
                &need(b, "file_name")?,
                b["size"].as_i64().context("size is required")?,
                &need(b, "sha256")?,
                "owner",
                None,
            )
            .await?;
            Ok(Json(
                json!({"upload": upload, "chunk_size": crate::attachments::CHUNK}),
            ))
        }
        "chunk" => {
            let data = data_encoding::BASE64
                .decode(need(b, "data")?.as_bytes())
                .context("data must be base64")?;
            crate::attachments::chunk(
                &o,
                b["upload"].as_i64().context("upload is required")?,
                &id,
                "owner",
                b["index"].as_i64().context("index is required")?,
                &data,
            )
            .await?;
            Ok(Json(json!({"ok": true})))
        }
        "finish" => {
            let row = crate::attachments::finish(
                &o,
                b["upload"].as_i64().context("upload is required")?,
                &id,
                "owner",
                None,
            )
            .await?;
            Ok(Json(json!({"attachment": crate::attachments::json(&row)})))
        }
        "remove" => {
            let n = b["id"]
                .as_i64()
                .map(Ok)
                .unwrap_or_else(|| crate::attachments::parse_id(&need(b, "id")?))?;
            let gone = crate::attachments::remove(&o, &id, n, "owner", None).await?;
            Ok(Json(json!({"removed": gone})))
        }
        other => Err(anyhow::anyhow!("unknown op {other:?}").into()),
    }
}

/// One attachment as a task's page lists it, with its task: what the web UI's viewer opens from
/// anywhere an `A-12` is (`?attachment=A-12`), so it needs no task page around it.
async fn attachment(State(o): State<O>, h: HeaderMap, Path(id): Path<String>) -> Api {
    guard!(o, h);
    let n = crate::attachments::parse_id(&id)?;
    let a = crate::attachments::get(&o, n)
        .await?
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("no attachment A-{n}")))?;
    let task = o.task(&a.task_id).await?;
    // Whether its `?view` shows it as a PDF (`attachment_file`), so the viewer frames only what
    // will show and never a download.
    let pdf = a.kind == "file"
        && a.mime.as_deref() == Some("application/pdf")
        && crate::attachments::chunk_count(&a) > 0
        && crate::attachments::read_chunk(&o, n, 0)
            .await?
            .starts_with(b"%PDF-");
    Ok(Json(json!({
        "attachment": crate::attachments::json(&a),
        "task": task.map(|t| json!({"id": t.id, "key": t.key(), "title": t.title})),
        "pdf": pdf,
    })))
}

/// A file attachment, streamed out of its stored pieces.
///
/// Always a download, except for the raster images a page may preview: whatever name or type
/// an agent gave a file, the owner's browser never renders it as a page (`nosniff`, and a
/// sandboxing CSP in case anything tries).
///
/// `?view` is the web UI's viewer asking to show it, not to save it, and changes only two kinds:
/// an SVG is served as one, still under the sandboxing CSP (the viewer draws it in an `<img>`,
/// where its scripts never run, and opened on its own it is a sandboxed page with none), and a
/// PDF whose bytes start as a PDF does is served as one, under a policy that lets only this site
/// frame it and loads nothing (the browser's PDF viewer will not run in a sandboxed document).
/// Anything else, HTML above all, is a download however it is asked for.
async fn attachment_file(
    State(o): State<O>,
    h: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> std::result::Result<axum::response::Response, ApiError> {
    guard!(o, h);
    let n = crate::attachments::parse_id(&id)?;
    let a = crate::attachments::get(&o, n)
        .await?
        .filter(|a| a.kind == "file")
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("no file A-{n}")))?;
    let name = a.file_name.clone().unwrap_or_else(|| format!("A-{n}"));
    let view = q.contains_key("view");
    let count = crate::attachments::chunk_count(&a);
    // A PDF is shown only once its first bytes say it is one; they are read for that and then
    // sent first.
    let mut first: Option<axum::body::Bytes> = None;
    let pdf = view && a.mime.as_deref() == Some("application/pdf") && count > 0 && {
        let head = crate::attachments::read_chunk(&o, n, 0).await?;
        let is = head.starts_with(b"%PDF-");
        first = Some(axum::body::Bytes::from(head));
        is
    };
    let svg = view && a.mime.as_deref() == Some("image/svg+xml");
    let inline = a.inline() || svg || pdf;
    let mime = if inline {
        a.mime.clone().unwrap_or_default()
    } else {
        "application/octet-stream".into()
    };
    let policy = if pdf {
        "default-src 'none'; frame-ancestors 'self'"
    } else {
        "sandbox; default-src 'none'"
    };
    let db = o.clone();
    let start = i64::from(first.is_some());
    let head = futures_util::stream::iter(first.map(Ok::<_, std::io::Error>));
    let rest = futures_util::stream::unfold(start, move |idx| {
        let o = db.clone();
        async move {
            if idx >= count {
                return None;
            }
            let piece = crate::attachments::read_chunk(&o, n, idx)
                .await
                .map(axum::body::Bytes::from)
                .map_err(std::io::Error::other);
            Some((piece, idx + 1))
        }
    });
    let disposition = format!(
        "{}; filename=\"{}\"; filename*=UTF-8''{}",
        if inline { "inline" } else { "attachment" },
        name.replace(|c: char| !c.is_ascii() || c == '"' || c == '\\', "_"),
        utf8_percent(&name)
    );
    use futures_util::StreamExt;
    let mut r = axum::response::Response::new(axum::body::Body::from_stream(head.chain(rest)));
    let hs = r.headers_mut();
    let hv = |s: &str| {
        header::HeaderValue::from_str(s)
            .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
    };
    hs.insert(header::CONTENT_TYPE, hv(&mime)?);
    hs.insert(header::CONTENT_DISPOSITION, hv(&disposition)?);
    hs.insert(
        header::CONTENT_LENGTH,
        hv(&a.size.unwrap_or(0).to_string())?,
    );
    hs.insert(header::X_CONTENT_TYPE_OPTIONS, hv("nosniff")?);
    hs.insert(header::CONTENT_SECURITY_POLICY, hv(policy)?);
    hs.insert(header::CACHE_CONTROL, hv("private, no-cache")?);
    if let Some(sha) = &a.sha256 {
        hs.insert(header::ETAG, hv(&format!("\"{sha}\""))?);
    }
    Ok(r)
}

/// RFC 5987 encoding of a file name, for `filename*`.
fn utf8_percent(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[derive(Deserialize)]
struct EventQuery {
    /// Page backwards through the transcript: the oldest id already seen.
    before: Option<i64>,
    limit: Option<i64>,
}

/// A task's transcript. The rows are raw agent output — a tool result can hold anything a
/// repository or a Slack message does — so they are sent as data and the UI renders them as
/// text, never as markup.
async fn task_events(
    State(o): State<O>,
    h: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<EventQuery>,
) -> Api {
    guard!(o, h);
    let limit = q.limit.unwrap_or(200).clamp(1, 500);
    let rows: Vec<(i64, chrono::DateTime<chrono::Utc>, String, String)> = sqlx::query_as(
        "select id, at, kind, data from task_events
         where task_id = $1 and ($2::bigint is null or id < $2)
         order by id desc limit $3",
    )
    .bind(&id)
    .bind(q.before)
    .bind(limit)
    .fetch_all(&o.db)
    .await?;
    Ok(Json(json!({
        "events": rows.iter().rev().map(|(id, at, kind, data)| event_json(*id, at, kind, data)).collect::<Vec<_>>(),
        "more": rows.len() as i64 == limit,
    })))
}

/// One transcript line as the UI gets it. Long lines are clipped — a transcript page must not
/// become a megabyte because one tool read a file — and an agent's output line is clipped inside
/// its strings, so it stays the JSON the session page reads it as.
fn event_json(id: i64, at: &chrono::DateTime<chrono::Utc>, kind: &str, data: &str) -> Value {
    json!({"id": id, "at": at, "kind": kind, "data": clip_line(kind, data)})
}

/// The longest a line reaches the UI.
const LINE_MAX: usize = 20_000;
/// The longest any one string inside an output line reaches the UI.
const LINE_STRING_MAX: usize = 4_000;

fn clip_line(kind: &str, data: &str) -> String {
    if data.len() <= LINE_MAX {
        return data.to_owned();
    }
    if kind == "out"
        && let Ok(mut v) = serde_json::from_str::<Value>(data)
    {
        clip_strings(&mut v);
        let s = v.to_string();
        if s.len() <= LINE_MAX * 2 {
            return s;
        }
    }
    crate::chat::clip(data, LINE_MAX)
}

fn clip_strings(v: &mut Value) {
    match v {
        Value::String(s) if s.len() > LINE_STRING_MAX => {
            *s = crate::chat::clip(s, LINE_STRING_MAX);
        }
        Value::Array(a) => a.iter_mut().for_each(clip_strings),
        Value::Object(m) => m.values_mut().for_each(clip_strings),
        _ => {}
    }
}

#[derive(Deserialize)]
struct StreamQuery {
    /// The newest line the page already has; without it, the stream starts from now.
    after: Option<i64>,
}

/// A task's session, live, as server-sent events: every transcript line recorded after `after`
/// (`line`, with its id, so a reconnecting browser resumes from `Last-Event-ID`), and what a run
/// is writing before Claude finishes it (`partial`: the block so far, never stored). Woken by
/// [`Orchestrator::events`] rather than polling, so a line shows the moment it is recorded.
async fn task_stream(
    State(o): State<O>,
    h: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<StreamQuery>,
) -> std::result::Result<Response, ApiError> {
    use axum::response::sse::{Event, KeepAlive, Sse};
    guard!(o, h);
    o.task(&id).await?.context("no such task")?;
    let resume = h
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<i64>().ok());
    let after = match resume.or(q.after) {
        Some(a) => a,
        None => {
            sqlx::query_scalar("select coalesce(max(id), 0) from task_events where task_id = $1")
                .bind(&id)
                .fetch_one(&o.db)
                .await?
        }
    };
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Event>(64);
    tokio::spawn(follow(o, id, after, tx));
    let stream = futures_util::stream::poll_fn(move |cx| {
        rx.poll_recv(cx)
            .map(|e| e.map(Ok::<_, std::convert::Infallible>))
    });
    let mut r = Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(std::time::Duration::from_secs(15)))
        .into_response();
    // Not to be buffered or rewritten by a proxy on the way (nginx honours the first; Caddy
    // flushes event streams on its own).
    r.headers_mut().insert(
        header::HeaderName::from_static("x-accel-buffering"),
        header::HeaderValue::from_static("no"),
    );
    r.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-cache, no-transform"),
    );
    Ok(r)
}

/// Feeds one page's stream until the page goes away (the channel closes), watching the task for
/// as long.
async fn follow(
    o: O,
    id: String,
    mut after: i64,
    tx: tokio::sync::mpsc::Sender<axum::response::sse::Event>,
) {
    use axum::response::sse::Event;
    use tokio::sync::broadcast::error::RecvError;
    let _watch = crate::live::watch(&o, &id);
    // Subscribed before the first read, so nothing recorded in between is missed.
    let mut seen = o.events.subscribe();
    let mut partials = o.live.partials.subscribe();
    // Lines are recorded from several tasks at once (node events, the web, tool calls), so one
    // can commit after a line with a higher id has been read: every read looks back this far
    // and sends what it has not sent yet. The page drops what it already has.
    const SLACK: i64 = 500;
    let mut sent = std::collections::BTreeSet::new();
    loop {
        // Every line since the last one sent, in order, in pages.
        let mut floor = after - SLACK;
        loop {
            let rows: Vec<(i64, chrono::DateTime<chrono::Utc>, String, String)> =
                match sqlx::query_as(
                    "select id, at, kind, data from task_events
                     where task_id = $1 and id > $2 order by id limit 200",
                )
                .bind(&id)
                .bind(floor)
                .fetch_all(&o.db)
                .await
                {
                    Ok(r) => r,
                    Err(e) => {
                        tracing::warn!("following {id} failed: {e:#}");
                        return;
                    }
                };
            let n = rows.len();
            for (row, at, kind, data) in rows {
                floor = row;
                if !sent.insert(row) {
                    continue;
                }
                let ev = Event::default()
                    .id(row.to_string())
                    .event("line")
                    .data(event_json(row, &at, &kind, &data).to_string());
                if tx.send(ev).await.is_err() {
                    return;
                }
                after = after.max(row);
            }
            if n < 200 {
                break;
            }
        }
        sent = sent.split_off(&(after - SLACK));
        // The run whose partials belong on this page: the task's current one. A node sends
        // partials only for runs it has, but the page shows one session, not a late straggler.
        let run = match o.task(&id).await {
            Ok(Some(t)) => t.run_id,
            _ => None,
        };
        // Then wait: a new line anywhere (read again), or this task's run writing.
        loop {
            tokio::select! {
                changed = seen.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    break;
                }
                p = partials.recv() => match p {
                    Ok((line, p)) if p.task_id == id && run.as_deref() == Some(p.run_id.as_str()) => {
                        // `after`: the newest line when it arrived. The page ignores a partial
                        // older than a finished line it has, which it may receive first.
                        let data = json!({"run_id": p.run_id, "kind": p.kind, "text": p.text, "after": line});
                        if tx.send(Event::default().event("partial").data(data.to_string())).await.is_err() {
                            return;
                        }
                    }
                    Ok(_) | Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => return,
                },
                _ = tx.closed() => return,
            }
        }
    }
}

// ---------------------------------------------------------------- the human queue

async fn item(State(o): State<O>, h: HeaderMap, Path(id): Path<String>) -> Api {
    guard!(o, h);
    let id = item_id(&id)?;
    let it = human::item(&o, id).await?;
    // A plan page gathers the task's other open items, the way the Telegram card does: the
    // questions belonging to a plan are answered together with it.
    let related: Vec<HumanItemRow> = match &it.task_id {
        Some(task) => {
            sqlx::query_as(
                "select * from human_items where task_id = $1 and state = 'open' order by id",
            )
            .bind(task)
            .fetch_all(&o.db)
            .await?
        }
        None => vec![],
    };
    let shape = |i: &HumanItemRow| {
        let mut v = item_json(i);
        // `human::owner_payload` is what the owner may see, with secrets redacted and the
        // question, plan or summary where the page looks for it.
        v["payload"] = human::owner_payload(i);
        v["state"] = json!(i.state);
        // A questionnaire's answers in progress, and how it was answered.
        if i.kind == crate::questionnaire::KIND {
            v["draft"] = json!(i.draft.as_ref().map(|d| &d.0));
            v["answer"] = json!(i.answer.as_ref().map(|a| &a.0));
        }
        v
    };
    let mut v = shape(&it);
    // The page answers a question on its own, so it says which task is waiting, by name.
    if let Some(id) = &it.task_id
        && let Some(task) = o.task(id).await?
    {
        v["task_title"] = json!(task.title);
    }
    v["related"] = json!(
        related
            .iter()
            .filter(|r| r.id != it.id)
            .map(shape)
            .collect::<Vec<_>>()
    );
    Ok(Json(v))
}

/// An item's id as a page's URL has it: `119`, or `Q-119` as the fleet writes it everywhere else
/// (a person types that, and links quote it). Anything else is a JSON error like every other:
/// a path the extractor refused would answer in plain text, which the page cannot read.
fn item_id(raw: &str) -> std::result::Result<i64, ApiError> {
    let t = raw.trim();
    t.strip_prefix("Q-")
        .or_else(|| t.strip_prefix("q-"))
        .unwrap_or(t)
        .parse::<i64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| {
            ApiError(
                StatusCode::NOT_FOUND,
                format!("{raw:?} is not an item: they look like Q-119"),
            )
        })
}

/// Answering an item. Every branch hands the decision to `human::answer`, which is what
/// Telegram's buttons call, so an approval means exactly the same thing from either side.
async fn item_answer(
    State(o): State<O>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(a): Json<Act>,
) -> Api {
    guard!(o, h, write);
    let id = item_id(&id)?;
    let it = human::item(&o, id).await?;
    // Putting an agent's request off, or closing it as not needed (see `snooze`): the same calls
    // Telegram's buttons make. The page asks before Not needed.
    match a.op.as_str() {
        "snooze" => {
            let until = match s(&a.body, "until").as_deref() {
                Some("2h") => crate::snooze::Until::TwoHours,
                Some("tomorrow") => crate::snooze::Until::TomorrowMorning,
                _ => {
                    return Err(ApiError(
                        StatusCode::BAD_REQUEST,
                        "until is 2h or tomorrow".into(),
                    ));
                }
            };
            let said = crate::snooze::snooze(&o, id, until).await?;
            return Ok(Json(json!({"done": said})));
        }
        "not_needed" => {
            let said = crate::snooze::not_needed(&o, id).await?;
            return Ok(Json(json!({"done": said})));
        }
        // A questionnaire's answers in progress, kept as the owner goes.
        "draft" => {
            let said = crate::questionnaire::save_draft(&o, id, &a.body["answers"])
                .await
                .map_err(|e| ApiError(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
            return Ok(Json(json!({"done": said})));
        }
        _ => {}
    }
    let mut done: Vec<String> = Vec::new();
    // Questions submitted alongside a plan decision, keyed by the question item's id.
    if let Some(map) = a.body["questions"].as_object() {
        for (qid, answers) in map {
            let qid: i64 = qid.parse().context("question id")?;
            // Each question by its place in the list (or its own words), with the options picked
            // and the owner's own words; `human::question_answers` maps the picks back to the
            // real option labels.
            let picked = answers.as_object().cloned().unwrap_or_default();
            done.push(human::answer(&o, qid, Answer::Questions(picked), human::By::Owner).await?);
        }
    }
    let answer = match (it.kind.as_str(), a.op.as_str()) {
        (_, "approve") => Some(Answer::Approve),
        (_, "revise") => Some(Answer::Revise(
            s(&a.body, "feedback").context("write feedback to request changes")?,
        )),
        // Every question of a questionnaire, one answer each (see `questionnaire`).
        (crate::questionnaire::KIND, "answer") => Some(Answer::Form(
            crate::questionnaire::parse_form(&a.body["form"])
                .map_err(|e| ApiError(StatusCode::BAD_REQUEST, format!("{e:#}")))?,
        )),
        // A pick-several question (`ask --multi`): the options ticked, by their place.
        ("ask", "answer") if a.body["choices"].is_array() => {
            let picks: Vec<usize> = a.body["choices"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_u64)
                .map(|c| c as usize)
                .collect();
            if picks.is_empty() {
                return Err(ApiError(
                    StatusCode::BAD_REQUEST,
                    "tick at least one option".into(),
                ));
            }
            // Only a question that asked for several takes several, words or not.
            if picks.len() > 1 && it.payload.0["multi"] != true {
                return Err(ApiError(
                    StatusCode::BAD_REQUEST,
                    "this question takes one option".into(),
                ));
            }
            // With details of the owner's own, one answer: the picks first, then their words.
            Some(match s(&a.body, "text") {
                Some(t) => Answer::Text(format!(
                    "{} — {}",
                    human::picks_text(&it.payload.0, &picks)
                        .map_err(|e| ApiError(StatusCode::BAD_REQUEST, format!("{e:#}")))?,
                    t.trim()
                )),
                None => Answer::Picks(picks),
            })
        }
        ("ask", "answer") => Some(match (s(&a.body, "text"), a.body["choice"].as_u64()) {
            // An option with details of the owner's own: one answer, the option's words first,
            // as an `AskUserQuestion` pick with details reads (`human::question_answers`).
            (Some(t), Some(c)) => {
                let label = it.payload.0["options"][c as usize]
                    .as_str()
                    .ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "no such option".into()))?;
                Answer::Text(format!("{label} — {}", t.trim()))
            }
            (Some(t), None) => Answer::Text(t),
            (None, Some(c)) => Answer::Choice(c as usize),
            _ => {
                return Err(ApiError(
                    StatusCode::BAD_REQUEST,
                    "pick an option or write an answer".into(),
                ));
            }
        }),
        ("permission", "allow") => Some(Answer::Allow),
        ("permission", "deny") => Some(Answer::Deny),
        (
            "task_proposal"
            | "slack_reply"
            | "reply"
            | "admin_change"
            | "sprint_plan"
            | crate::deliverables::DELIVERABLE
            | crate::policy::PROPOSAL
            | crate::features::FEATURE_PROPOSAL
            | crate::refine::PROPOSAL
            | crate::features::FEATURE_REPLAN,
            "accept",
        ) => Some(Answer::Accept),
        (
            "task_proposal"
            | "slack_reply"
            | "reply"
            | "admin_change"
            | "sprint_plan"
            | crate::deliverables::DELIVERABLE
            | crate::policy::PROPOSAL
            | crate::features::FEATURE_PROPOSAL
            | crate::refine::PROPOSAL
            | crate::features::FEATURE_REPLAN,
            "dismiss",
        ) => Some(Answer::Dismiss),
        // Only the questions above were asked for.
        (_, "questions") => None,
        (kind, op) => {
            return Err(ApiError(
                StatusCode::BAD_REQUEST,
                format!("{op:?} is not something a {kind} can answer"),
            ));
        }
    };
    if let Some(answer) = answer {
        // A plan decision may arrive on a question's page; the plan is the item that takes it.
        let target = if matches!(answer, Answer::Approve | Answer::Revise(_)) && it.kind != "plan" {
            sqlx::query_scalar(
                "select id from human_items where task_id = $1 and state = 'open' and kind = 'plan'",
            )
            .bind(&it.task_id)
            .fetch_optional(&o.db)
            .await?
            .context("there is no open plan to decide")?
        } else {
            it.id
        };
        done.push(human::answer(&o, target, answer, human::By::Owner).await?);
    }
    if done.is_empty() {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "nothing to answer".into(),
        ));
    }
    Ok(Json(json!({"done": done})))
}

// ---------------------------------------------------------------- projects

async fn projects(State(o): State<O>, h: HeaderMap) -> Api {
    guard!(o, h);
    // `projects_json` answers with a bare array, because that is what the brain's `admin_read`
    // wants. Every response here is an object instead, so a field can be added later without
    // changing the shape the UI already parses.
    Ok(Json(json!({"projects": admin::projects_json(&o).await?})))
}

async fn projects_act(State(o): State<O>, h: HeaderMap, Json(a): Json<Act>) -> Api {
    guard!(o, h, write);
    match a.op.as_str() {
        "create" => {
            let action = AdminAction::ProjectCreate {
                slug: need(&a.body, "slug")?,
                name: s(&a.body, "name"),
                description: s(&a.body, "description").unwrap_or_default(),
            };
            let (action, summary) = admin::prepare(&o, action).await?;
            admin::execute(&o, Actor::Owner, &action).await?;
            Ok(Json(json!({"done": summary})))
        }
        other => Err(ApiError(
            StatusCode::BAD_REQUEST,
            format!("unknown operation {other:?}"),
        )),
    }
}

async fn project(State(o): State<O>, h: HeaderMap, Path(slug): Path<String>) -> Api {
    guard!(o, h);
    // Resolves the slug (and errors if there is no such project) before the rest is read.
    crate::tasks::project(&o, &slug).await?;
    let folders: Vec<(i64, String, bool)> = sqlx::query_as(
        "select f.id, f.name, exists(select 1 from project_secrets ps where ps.project = $1 and ps.folder_id = f.id)
         from secret_folders f order by f.name",
    )
    .bind(&slug)
    .fetch_all(&o.db)
    .await?;
    let channels: Vec<(String, String, String, bool)> = sqlx::query_as(
        "select source, channel_id, name, triage from feed_channels where project = $1 order by name",
    )
    .bind(&slug)
    .fetch_all(&o.db)
    .await?;
    let nodes: Vec<NodeRow> = sqlx::query_as("select * from nodes order by name")
        .fetch_all(&o.db)
        .await?;
    // Its work: not a planner's estimate sessions, which are the roadmap's business.
    let tasks: Vec<TaskRow> = sqlx::query_as(
        "select * from tasks where project = $1 and id not in ('brain','secretary','retro','triage')
           and kind is distinct from 'estimate' order by updated_at desc limit 100",
    )
    .bind(&slug)
    .fetch_all(&o.db)
    .await?;
    // Everything still open, however long ago it was touched: `tasks` is the latest 100, which a
    // busy project can fill while an old task still waits, and the overview's list of open work
    // must agree with its count. Bounded all the same, as every list here is.
    let open_rows: Vec<TaskRow> = sqlx::query_as(
        "select * from tasks where project = $1 and status not in ('done','stopped','failed')
           and id not in ('brain','secretary','retro','triage') and kind is distinct from 'estimate'
         order by updated_at desc limit 200",
    )
    .bind(&slug)
    .fetch_all(&o.db)
    .await?;
    let (sessions, open): (i64, i64) = sqlx::query_as(
        "select (select count(*) from runs where project = $1),
                (select count(*) from tasks where project = $1 and status not in ('done','stopped','failed')
                   and id not in ('brain','secretary','retro','triage') and kind is distinct from 'estimate')",
    )
    .bind(&slug)
    .fetch_one(&o.db)
    .await?;
    Ok(Json(json!({
        "project": admin::project_json(&o, &slug).await?,
        "folders": folders.iter().map(|(id, name, on)| json!({"id": id, "name": name, "bound": on})).collect::<Vec<_>>(),
        "channels": channels.iter().map(|(source, id, name, triage)| json!({
            "source": source, "channel_id": id, "name": name, "triage": triage,
        })).collect::<Vec<_>>(),
        "nodes": nodes.iter().filter(|n| n.has_project(&slug)).map(|n| json!({
            "id": n.id, "name": n.name, "online": n.online,
            "path": n.projects.0.iter().find(|m| m.project == slug).map(|m| m.path.clone()),
        })).collect::<Vec<_>>(),
        // The nodes it is assigned to (cloned there on demand), and how it stands on each.
        "assigned": crate::node_projects::project_json(&o, &slug).await?,
        "tasks": tasks_json(&o, &tasks).await?,
        "open": tasks_json(&o, &open_rows).await?,
        "sessions": sessions,
        "open_tasks": open,
        // Which Claude accounts its work runs under (see `accounts`), and every account to pick.
        "claude": {
            "primary": crate::accounts::for_project(&o, &slug).await?.primary.id,
            "fallback": crate::accounts::for_project(&o, &slug).await?.fallback.map(|f| f.id),
            "accounts": crate::accounts::list_json(&o).await?["accounts"],
        },
    })))
}

async fn project_act(
    State(o): State<O>,
    h: HeaderMap,
    Path(slug): Path<String>,
    Json(a): Json<Act>,
) -> Api {
    guard!(o, h, write);
    // Who approves the project's plans. Not an `AdminAction`, on purpose: those can be proposed
    // by the brain, and this one is the owner's alone (see `plan_gate`).
    if a.op == "plan_gate" {
        let gate = crate::plan_gate::Gate::parse(&need(&a.body, "gate")?)?;
        let done = crate::plan_gate::set_project(&o, &slug, gate).await?;
        return Ok(Json(json!({"done": done})));
    }
    // Where its code lives, for the nodes that clone it. The owner's alone, for the same reason.
    if a.op == "repo_url" {
        let done =
            admin::set_repo_url(&o, Actor::Owner, &slug, s(&a.body, "url").as_deref()).await?;
        return Ok(Json(json!({"done": done})));
    }
    // Which Claude accounts its work runs under (see `accounts`): the owner's alone too.
    if a.op == "accounts" {
        let done = crate::accounts::set_project(
            &o,
            Actor::Owner,
            &slug,
            a.body["primary"].as_i64(),
            a.body["fallback"].as_i64(),
        )
        .await?;
        return Ok(Json(json!({"done": done})));
    }
    // How many days ahead the roadmap plans it (`days`, 1 to 60; null or 0 for off; required):
    // the owner's.
    if a.op == "planning" {
        let days = match a.body.get("days") {
            None => {
                return Err(ApiError(
                    StatusCode::BAD_REQUEST,
                    "days is required: a number of days ahead (1 to 60), or null for off".into(),
                ));
            }
            Some(Value::Null) => None,
            Some(v) => Some(v.as_i64().filter(|d| *d >= 0).ok_or_else(|| {
                ApiError(
                    StatusCode::BAD_REQUEST,
                    "days is a number of days ahead, or null for off".into(),
                )
            })?),
        };
        let done = crate::roadmap::set_planning(&o, &slug, days.filter(|d| *d > 0)).await?;
        return Ok(Json(json!({"done": done})));
    }
    // Its colour in this UI: the owner's, like the two above.
    if a.op == "color" {
        let done =
            admin::set_project_color(&o, Actor::Owner, &slug, s(&a.body, "color").as_deref())
                .await?;
        return Ok(Json(json!({"done": done})));
    }
    let action = match a.op.as_str() {
        "edit" => AdminAction::ProjectEdit {
            slug,
            name: s(&a.body, "name"),
            description: s(&a.body, "description"),
            // Absent leaves the bindings alone; a list (even an empty one) replaces them.
            folders: a.body["folders"]
                .as_array()
                .map(|f| f.iter().filter_map(|v| v.as_i64()).collect::<Vec<_>>()),
        },
        // A channel may be named rather than given by id: `prepare` resolves a Slack name
        // against the conversations the owner is in.
        "channel" => AdminAction::ChannelAdd {
            project: slug,
            channel: need(&a.body, "channel")?,
            triage: a.body["triage"].as_bool().unwrap_or(false),
        },
        "unchannel" => AdminAction::ChannelRemove {
            project: slug,
            channel: need(&a.body, "channel")?,
        },
        "jira" => AdminAction::ProjectJira {
            project: slug,
            key: s(&a.body, "key").or(Some(String::new())),
            board: s(&a.body, "board").or(Some(String::new())),
            folder: s(&a.body, "folder").or(Some(String::new())),
        },
        other => {
            return Err(ApiError(
                StatusCode::BAD_REQUEST,
                format!("unknown operation {other:?}"),
            ));
        }
    };
    let (action, summary) = admin::prepare(&o, action).await?;
    admin::execute(&o, Actor::Owner, &action).await?;
    Ok(Json(json!({"done": summary})))
}

// ---------------------------------------------------------------- secrets

async fn secrets(State(o): State<O>, h: HeaderMap) -> Api {
    guard!(o, h);
    let folders: Vec<(i64, String, Option<String>, i64, Vec<String>)> = sqlx::query_as(
        "select f.id, f.name, f.preset, count(i.key), coalesce(array_agg(p.project) filter (where p.project is not null), '{}')
         from secret_folders f
         left join secret_items i on i.folder_id = f.id
         left join project_secrets p on p.folder_id = f.id
         group by f.id, f.name, f.preset order by f.name",
    )
    .fetch_all(&o.db)
    .await?;
    Ok(Json(json!({
        "folders": folders.iter().map(|(id, name, preset, keys, projects)| json!({
            "id": id, "name": name, "preset": preset, "keys": keys, "projects": projects,
        })).collect::<Vec<_>>(),
        "presets": admin::PRESETS.iter().map(|(name, keys)| json!({"name": name, "keys": keys})).collect::<Vec<_>>(),
    })))
}

async fn secrets_act(State(o): State<O>, h: HeaderMap, Json(a): Json<Act>) -> Api {
    guard!(o, h, write);
    match a.op.as_str() {
        "create" => {
            let (action, summary) = admin::prepare(
                &o,
                AdminAction::FolderCreate {
                    name: need(&a.body, "name")?,
                    preset: s(&a.body, "preset"),
                },
            )
            .await?;
            admin::execute(&o, Actor::Owner, &action).await?;
            Ok(Json(json!({"done": summary})))
        }
        other => Err(ApiError(
            StatusCode::BAD_REQUEST,
            format!("unknown operation {other:?}"),
        )),
    }
}

/// A folder's keys. Values are never read back — not here, not anywhere: the vault is
/// write-only from the UI's side, and a key's presence is all the owner needs to see.
async fn secret(State(o): State<O>, h: HeaderMap, Path(id): Path<i64>) -> Api {
    guard!(o, h);
    let (name, preset): (String, Option<String>) =
        sqlx::query_as("select name, preset from secret_folders where id = $1")
            .bind(id)
            .fetch_optional(&o.db)
            .await?
            .context("no such folder")?;
    // Only the key names. A value is write-only from here, and the table keeps no timestamp.
    let keys: Vec<String> =
        sqlx::query_scalar("select key from secret_items where folder_id = $1 order by key")
            .bind(id)
            .fetch_all(&o.db)
            .await?;
    let projects: Vec<String> = sqlx::query_scalar(
        "select project from project_secrets where folder_id = $1 order by project",
    )
    .bind(id)
    .fetch_all(&o.db)
    .await?;
    Ok(Json(json!({
        "id": id,
        "name": name,
        "preset": preset,
        // The preset's suggested keys, so the UI can show which are still missing. A folder may
        // hold any keys regardless.
        "expected": admin::PRESETS.iter()
            .find(|(p, _)| Some(*p) == preset.as_deref())
            .map(|(_, keys)| *keys)
            .unwrap_or(&[]),
        "keys": keys.iter().map(|k| json!({"key": k})).collect::<Vec<_>>(),
        "projects": projects,
    })))
}

async fn secret_act(
    State(o): State<O>,
    h: HeaderMap,
    Path(id): Path<i64>,
    Json(a): Json<Act>,
) -> Api {
    guard!(o, h, write);
    match a.op.as_str() {
        "set" => {
            let key = need(&a.body, "key")?;
            let value = a.body["value"].as_str().context("value is required")?;
            admin::set_secret(&o, id, &key, value).await?;
            Ok(Json(json!({"done": format!("{key} is set")})))
        }
        "unset" => {
            let action = AdminAction::SecretUnset {
                folder: Ref::Id(id),
                key: need(&a.body, "key")?,
            };
            admin::execute(&o, Actor::Owner, &action).await?;
            Ok(Json(json!({"done": "removed"})))
        }
        "delete" => {
            admin::execute(
                &o,
                Actor::Owner,
                &AdminAction::FolderDelete {
                    folder: Ref::Id(id),
                },
            )
            .await?;
            Ok(Json(json!({"done": "the folder is gone"})))
        }
        other => Err(ApiError(
            StatusCode::BAD_REQUEST,
            format!("unknown operation {other:?}"),
        )),
    }
}

// ---------------------------------------------------------------- nodes and agents

async fn nodes(State(o): State<O>, h: HeaderMap) -> Api {
    guard!(o, h);
    let nodes: Vec<NodeRow> = sqlx::query_as("select * from nodes order by name")
        .fetch_all(&o.db)
        .await?;
    Ok(Json(
        json!({"nodes": nodes.iter().map(node_json).collect::<Vec<_>>()}),
    ))
}

async fn nodes_act(State(o): State<O>, h: HeaderMap, Json(a): Json<Act>) -> Api {
    guard!(o, h, write);
    match a.op.as_str() {
        "invite" => Ok(Json(json!({"ticket": crate::web::new_invite(&o).await?}))),
        other => Err(ApiError(
            StatusCode::BAD_REQUEST,
            format!("unknown operation {other:?}"),
        )),
    }
}

/// A fresh invite ticket, as its own route so the UI's "add a node" button is one call.
async fn invite(State(o): State<O>, h: HeaderMap) -> Api {
    guard!(o, h, write);
    Ok(Json(json!({"ticket": crate::web::new_invite(&o).await?})))
}

async fn node(State(o): State<O>, h: HeaderMap, Path(id): Path<String>) -> Api {
    guard!(o, h);
    let n = o.node(&id).await?.context("no such node")?;
    let projects: Vec<(String, String, Option<String>)> =
        sqlx::query_as("select slug, name, repo_url from projects order by slug")
            .fetch_all(&o.db)
            .await?;
    let sessions: Vec<(String, String, chrono::DateTime<chrono::Utc>, String)> = sqlx::query_as(
        "select run_id, task_id, started_at, status from runs where node_id = $1 order by started_at desc limit 50",
    )
    .bind(&id)
    .fetch_all(&o.db)
    .await?;
    let mut v = node_json(&n);
    v["known_projects"] = json!(
        projects
            .iter()
            .map(|(slug, name, repo_url)| json!({"slug": slug, "name": name, "repo_url": repo_url}))
            .collect::<Vec<_>>()
    );
    // The projects the owner assigned to it, and how each stands there.
    v["assignments"] = json!(crate::node_projects::node_json(&o, &n).await?);
    // Whether it reads assignments at all: an older node has to update before it clones.
    v["reads_assignments"] = json!(fleet_proto::node_is_current(&n.app_version));
    v["sessions"] = json!(
        sessions
            .iter()
            .map(|(run, task, at, st)| json!({
                "run_id": run, "task": task, "started_at": at, "status": st,
            }))
            .collect::<Vec<_>>()
    );
    Ok(Json(v))
}

async fn node_act(
    State(o): State<O>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(a): Json<Act>,
) -> Api {
    guard!(o, h, write);
    match a.op.as_str() {
        "save" => {
            let command: Option<Vec<String>> = a.body["command"]
                .as_str()
                .map(|c| c.lines().map(str::to_owned).collect());
            let max = a.body["max_agents"].as_i64().map(|m| m as i32);
            let saved = admin::save_node_settings(
                &o,
                Actor::Owner,
                &id,
                command.as_deref(),
                a.body["auth_mode"].as_str(),
                max,
                s(&a.body, "auth_secret").as_deref(),
            )
            .await?;
            // Saved either way; whether the node has it yet is a separate fact the UI shows.
            Ok(Json(json!({
                "done": "settings saved",
                "push_error": saved.push_error,
            })))
        }
        "revoke" => {
            admin::execute(&o, Actor::Owner, &AdminAction::NodeRevoke { node: id }).await?;
            Ok(Json(json!({"done": "the node is revoked"})))
        }
        // Which projects this node clones, and where: the owner's alone (see `node_projects`).
        "projects_root" => {
            let done =
                admin::set_projects_root(&o, Actor::Owner, &id, s(&a.body, "root").as_deref())
                    .await?;
            Ok(Json(json!({"done": done})))
        }
        "retry" => {
            let done =
                admin::retry_assignment(&o, Actor::Owner, &id, &need(&a.body, "project")?).await?;
            Ok(Json(json!({"done": done})))
        }
        "assign" | "unassign" => {
            let done = admin::assign_project(
                &o,
                Actor::Owner,
                &id,
                &need(&a.body, "project")?,
                a.op == "assign",
            )
            .await?;
            Ok(Json(json!({"done": done})))
        }
        other => Err(ApiError(
            StatusCode::BAD_REQUEST,
            format!("unknown operation {other:?}"),
        )),
    }
}

async fn agents(State(o): State<O>, h: HeaderMap) -> Api {
    guard!(o, h);
    let agents: Vec<AgentRow> = sqlx::query_as("select * from agents order by id")
        .fetch_all(&o.db)
        .await?;
    Ok(Json(json!({
        "agents": agents.iter().map(agent_json).collect::<Vec<_>>(),
        "efforts": crate::model::EFFORTS,
        // The model is free text (the owner is not held to the brain's allow-list); these are
        // what the UI offers as the default and as suggestions.
        "default_model": o.cfg.model,
        "suggested_models": o.cfg.allowed_models,
    })))
}

async fn agents_act(State(o): State<O>, h: HeaderMap, Json(a): Json<Act>) -> Api {
    guard!(o, h, write);
    match a.op.as_str() {
        // The owner may pick any valid model and effort; the allow-list is the brain's.
        "settings" => {
            admin::execute(
                &o,
                Actor::Owner,
                &AdminAction::AgentSettings {
                    agent: need(&a.body, "agent")?,
                    model: Some(s(&a.body, "model").unwrap_or_default()),
                    effort: Some(s(&a.body, "effort").unwrap_or_default()),
                },
            )
            .await?;
            Ok(Json(json!({"done": "saved"})))
        }
        other => Err(ApiError(
            StatusCode::BAD_REQUEST,
            format!("unknown operation {other:?}"),
        )),
    }
}

// ---------------------------------------------------------------- the secretary's inbox

async fn inbox(State(o): State<O>, h: HeaderMap) -> Api {
    guard!(o, h);
    let todos: Vec<TodoRow> = sqlx::query_as(
        "(select * from todos where status = 'open' order by id desc limit 200)
         union all (select * from todos where status <> 'open' order by updated_at desc limit 20)",
    )
    .fetch_all(&o.db)
    .await?;
    let rules: Vec<RuleRow> = sqlx::query_as(
        "select * from secretary_rules where active or created_at > now() - interval '30 days'
         order by active desc, id desc limit 100",
    )
    .fetch_all(&o.db)
    .await?;
    let triage: Vec<(chrono::DateTime<chrono::Utc>, Vec<String>, String, String)> = sqlx::query_as(
        "select at, refs, decision, note from secretary_triage order by id desc limit 50",
    )
    .fetch_all(&o.db)
    .await?;
    let (pending, batches_today, messages_today): (i64, i64, i64) = sqlx::query_as(
        "select (select count(*) from feed_messages where secretary = 'pending'),
                (select count(*) from secretary_batches where at > now() - interval '1 day'),
                (select coalesce(sum(messages), 0) from secretary_batches where at > now() - interval '1 day')",
    )
    .fetch_one(&o.db)
    .await?;
    // Every todo and triage row cites the messages behind it. Resolved here, in one lookup, so
    // the UI can show who wrote what instead of an opaque reference — including whether the
    // owner has that conversation muted, which is why the secretary left it alone.
    let mut refs: Vec<String> = todos.iter().flat_map(|t| t.refs.clone()).collect();
    refs.extend(triage.iter().flat_map(|t| t.1.clone()));
    let sources = secretary::messages_by_ref(&o, &refs).await?;
    let own = crate::inbox_context::own_batching(&o).await?;
    let configured = crate::inbox_context::Batching::configured(&o);
    Ok(Json(json!({
        // How long messages wait for it: the owner's, else the configuration's.
        "batching": own.unwrap_or(configured),
        "batching_default": configured,
        "batching_own": own.is_some(),
        "sources": sources.iter().map(|(r, m)| (r.clone(), json!({
            "label": m.label(),
            "link": m.web_link(),
            "attention": m.attention,
            // Clipped: a source line is a hint, not the message.
            "text": crate::chat::clip(&m.text, 400),
        }))).collect::<serde_json::Map<_, _>>(),
        "todos": todos.iter().map(|t| json!({
            "id": t.id, "title": t.title, "detail": t.detail, "refs": t.refs,
            "status": t.status, "created_by": t.created_by, "created_at": t.created_at,
            "updated_at": t.updated_at, "due": t.due, "workflow": t.workflow_task,
            "settled_by": t.updated_by.as_ref().filter(|_| t.status != "open"),
            "settled_why": t.settled_why,
        })).collect::<Vec<_>>(),
        "rules": rules.iter().map(|r| json!({
            "id": r.id, "text": r.text, "active": r.active,
            "source": r.source, "cited": r.cited, "created_at": r.created_at,
        })).collect::<Vec<_>>(),
        "triage": triage.iter().map(|(at, refs, decision, note)| json!({
            "at": at, "refs": refs, "decision": decision, "note": note,
        })).collect::<Vec<_>>(),
        "stats": {"pending": pending, "batches_today": batches_today, "messages_today": messages_today},
    })))
}

async fn inbox_act(State(o): State<O>, h: HeaderMap, Json(a): Json<Act>) -> Api {
    guard!(o, h, write);
    match a.op.as_str() {
        // The same four actions as the Inbox buttons in Telegram, by the same code path.
        "todo" => {
            let id = a.body["id"].as_i64().context("id is required")?;
            let action = need(&a.body, "action")?;
            if !matches!(action.as_str(), "d" | "x" | "m" | "o") {
                return Err(ApiError(
                    StatusCode::BAD_REQUEST,
                    format!("unknown action {action:?}"),
                ));
            }
            let note = secretary::button(&o, &format!("t|{id}|{action}")).await?;
            Ok(Json(json!({"done": note})))
        }
        "rule_remove" => {
            let id = a.body["id"].as_i64().context("id is required")?;
            let note = secretary::button(&o, &format!("r|{id}|u")).await?;
            Ok(Json(json!({"done": note})))
        }
        "rule_add" => {
            secretary::owner_rule(&o, &need(&a.body, "text")?).await?;
            Ok(Json(json!({"done": "the rule is noted"})))
        }
        // How long messages wait for the secretary; with nothing given, back to the defaults.
        "batching" => {
            let to = match &a.body {
                b if b["reset"].as_bool() == Some(true) => None,
                b => Some(
                    serde_json::from_value::<crate::inbox_context::Batching>(b.clone())
                        .context("give the four waits as whole numbers")?,
                ),
            };
            crate::inbox_context::set_batching(&o, to).await?;
            Ok(Json(json!({"done": "saved"})))
        }
        // The same as /secretary_reset.
        "reset" => {
            secretary::reset(&o).await?;
            Ok(Json(
                json!({"done": "the secretary starts a fresh session with its next batch"}),
            ))
        }
        other => Err(ApiError(
            StatusCode::BAD_REQUEST,
            format!("unknown operation {other:?}"),
        )),
    }
}

// ---------------------------------------------------------------- habits

async fn habits(State(o): State<O>, h: HeaderMap) -> Api {
    guard!(o, h);
    Ok(Json(crate::habits::json(&o, false).await?))
}

/// The same three things the buttons on a habit's card do, by the same code path, so the web and
/// Telegram cannot disagree about what pausing one means.
async fn habits_act(State(o): State<O>, h: HeaderMap, Json(a): Json<Act>) -> Api {
    guard!(o, h, write);
    let id = a.body["id"].as_i64().context("id is required")?;
    let action = match a.op.as_str() {
        "pause" => "p",
        "resume" => "r",
        "delete" => "d",
        other => {
            return Err(ApiError(
                StatusCode::BAD_REQUEST,
                format!("unknown operation {other:?}"),
            ));
        }
    };
    let note = crate::habits::button(&o, &format!("hb|{id}|{action}")).await?;
    Ok(Json(json!({"done": note})))
}

// ---------------------------------------------------------------- triage

/// Triage (`triage`) as the owner oversees it: whether it is on and can run, their standing
/// orders (`policy`), what it holds now, its cards, and what it settled lately and why.
async fn triage(State(o): State<O>, h: HeaderMap) -> Api {
    guard!(o, h);
    let orders: Vec<Value> = crate::policy::all(&o)
        .await?
        .into_iter()
        .map(|(scope, text, at, by)| json!({"scope": scope, "text": text, "updated_at": at, "updated_by": by}))
        .collect();
    let projects: Vec<String> = sqlx::query_scalar("select slug from projects order by slug")
        .fetch_all(&o.db)
        .await?;
    let item = |i: &HumanItemRow| {
        json!({
            "id": i.id,
            "kind": i.kind,
            "project": i.project,
            "task": i.task_id.clone().or_else(|| i.about_task.clone()),
            "summary": crate::web::item_summary(i),
            "created_at": i.created_at,
            "carded_at": i.carded_at,
            "state": i.state,
            "reason": i.answer.as_ref().and_then(|a| a.0["reason"].as_str().map(str::to_owned)),
        })
    };
    let held: Vec<HumanItemRow> = sqlx::query_as(
        "select * from human_items where route = 'triage' and state = 'open' order by id",
    )
    .fetch_all(&o.db)
    .await?;
    let settled: Vec<HumanItemRow> = sqlx::query_as(
        "select * from human_items where answer->>'by' = 'triage'
          order by answered_at desc nulls last limit 30",
    )
    .fetch_all(&o.db)
    .await?;
    let cards: Vec<crate::triage::CardRow> = sqlx::query_as(
        "select * from triage_cards where state = 'open' or closed_at > now() - interval '7 days'
          order by id desc limit 30",
    )
    .fetch_all(&o.db)
    .await?;
    Ok(Json(json!({
        "enabled": crate::triage::enabled(&o).await,
        "runnable": crate::triage::runnable(&o).await,
        "orders": orders,
        "default_orders": crate::triage::DEFAULT_ORDERS,
        "max_orders": crate::policy::MAX_TEXT,
        "projects": projects,
        "held": held.iter().map(item).collect::<Vec<_>>(),
        "settled": settled.iter().map(item).collect::<Vec<_>>(),
        "cards": cards.iter().map(|c| json!({
            "id": c.id,
            "project": c.project,
            "items": c.items,
            "text": c.text,
            "state": c.state,
            "created_by": c.created_by,
            "created_at": c.created_at,
            "closed_at": c.closed_at,
            "chose": c.answer.as_ref().and_then(|a| a.0["label"].as_str().map(str::to_owned)),
        })).collect::<Vec<_>>(),
        "log": crate::policy::log(&o, 20).await?,
    })))
}

/// The owner's controls: the switch, a scope's standing orders, a fresh session.
async fn triage_act(State(o): State<O>, h: HeaderMap, Json(a): Json<Act>) -> Api {
    guard!(o, h, write);
    let done = match a.op.as_str() {
        "switch" => {
            let on = a.body["on"].as_bool().context("on is required")?;
            crate::triage::set_enabled(&o, on, "owner").await?;
            if on {
                "triage is on".to_owned()
            } else {
                "triage is off: what it held goes to you".to_owned()
            }
        }
        "orders" => {
            crate::policy::set(
                &o,
                a.body["scope"].as_str().unwrap_or_default(),
                a.body["text"].as_str().context("text is required")?,
                "owner",
                None,
            )
            .await?;
            "standing orders saved".to_owned()
        }
        "reset" => {
            crate::tasks::reset_builtin(&o, crate::model::TRIAGE_TASK).await?;
            "triage starts a fresh session with its next batch".to_owned()
        }
        other => {
            return Err(ApiError(
                StatusCode::BAD_REQUEST,
                format!("unknown operation {other:?}"),
            ));
        }
    };
    Ok(Json(json!({"done": [done]})))
}

// ---------------------------------------------------------------- standing rules

/// The owner's standing rules for agents (`agent_rules`): those in force, the recently removed,
/// and the projects one can be for.
async fn rules(State(o): State<O>, h: HeaderMap) -> Api {
    guard!(o, h);
    let rules = crate::agent_rules::all(&o).await?;
    let projects: Vec<String> = sqlx::query_scalar("select slug from projects order by slug")
        .fetch_all(&o.db)
        .await?;
    Ok(Json(json!({
        "rules": rules.iter().map(crate::agent_rules::json).collect::<Vec<_>>(),
        "projects": projects,
        "max_text": crate::agent_rules::MAX_TEXT,
    })))
}

/// The owner adds or removes a rule: at once, audited, as theirs.
async fn rules_act(State(o): State<O>, h: HeaderMap, Json(a): Json<Act>) -> Api {
    guard!(o, h, write);
    match a.op.as_str() {
        "add" => {
            let r = crate::agent_rules::add(
                &o,
                a.body["project"].as_str(),
                a.body["text"].as_str().context("text is required")?,
                None,
                "owner",
            )
            .await?;
            Ok(Json(
                json!({"done": [format!("rule #{} is in force", r.id)]}),
            ))
        }
        "remove" => {
            let id = a.body["id"].as_i64().context("id is required")?;
            crate::agent_rules::remove(&o, id, "owner").await?;
            Ok(Json(json!({"done": [format!("rule #{id} removed")]})))
        }
        other => Err(ApiError(
            StatusCode::BAD_REQUEST,
            format!("unknown operation {other:?}"),
        )),
    }
}

// ---------------------------------------------------------------- integrations

async fn integrations(State(o): State<O>, h: HeaderMap) -> Api {
    guard!(o, h);
    Ok(Json(crate::integrations::json(&o).await?))
}

/// The Claude accounts (see `accounts`): never a token, only whether one is set.
async fn accounts(State(o): State<O>, h: HeaderMap) -> Api {
    guard!(o, h);
    Ok(Json(crate::accounts::list_json(&o).await?))
}

/// The owner's changes to the Claude accounts: `create`, `update`, `delete`, and `test`. Not an
/// `AdminAction`: the brain may propose those, and accounts are the owner's alone.
async fn accounts_act(State(o): State<O>, h: HeaderMap, Json(a): Json<Act>) -> Api {
    guard!(o, h, write);
    let edit = |b: &Value| crate::accounts::AccountEdit {
        name: s(b, "name"),
        kind: s(b, "kind"),
        secret: b["secret"].as_str().map(str::to_owned),
        label: b["label"].as_str().map(str::to_owned),
        color: b["color"].as_str().map(str::to_owned),
        disabled: b["disabled"].as_bool(),
        sessions: b["sessions"].as_str().map(str::to_owned),
        window_minutes: b["window_minutes"].as_i64().map(|m| m as i32),
    };
    let id = || a.body["id"].as_i64().context("id is required");
    match a.op.as_str() {
        "create" => {
            let row = crate::accounts::create(&o, Actor::Owner, edit(&a.body)).await?;
            Ok(Json(
                json!({"done": format!("{} added", row.name), "id": row.id}),
            ))
        }
        "update" => {
            let done = crate::accounts::update(&o, Actor::Owner, id()?, edit(&a.body)).await?;
            Ok(Json(json!({"done": done})))
        }
        "delete" => {
            let done = crate::accounts::delete(&o, Actor::Owner, id()?).await?;
            Ok(Json(json!({"done": done})))
        }
        // A failed test is an answer, not an error: the page shows what Claude said.
        "test" => Ok(Json(
            match crate::accounts::test(&o, Actor::Owner, id()?, s(&a.body, "node").as_deref())
                .await
            {
                Ok(v) => v,
                Err(e) => json!({"result": "failed",
                                  "detail": crate::chat::clip(&format!("{e:#}"), 400)}),
            },
        )),
        other => Err(ApiError(
            StatusCode::BAD_REQUEST,
            format!("unknown operation {other:?}"),
        )),
    }
}

/// The owner's credentials for an integration: set or remove one key (values are write-only,
/// and only the keys that integration reads), or test the stored credential.
async fn integrations_act(State(o): State<O>, h: HeaderMap, Json(a): Json<Act>) -> Api {
    guard!(o, h, write);
    let id = need(&a.body, "id")?;
    match a.op.as_str() {
        "set" => {
            let key = need(&a.body, "key")?;
            let value = a.body["value"].as_str().context("value is required")?;
            let done = crate::integrations::set_key(&o, &id, &key, value).await?;
            Ok(Json(json!({"done": done})))
        }
        "unset" => {
            let key = need(&a.body, "key")?;
            let done = crate::integrations::unset_key(&o, &id, &key).await?;
            Ok(Json(json!({"done": done})))
        }
        // A failed test is an answer, not an error: the page shows what the service said.
        "test" => Ok(Json(match crate::integrations::test(&o, &id).await {
            Ok(v) => v,
            Err(e) => json!({"ok": false, "detail": crate::chat::clip(&format!("{e:#}"), 400)}),
        })),
        other => Err(ApiError(
            StatusCode::BAD_REQUEST,
            format!("unknown operation {other:?}"),
        )),
    }
}

// ---------------------------------------------------------------- calendar

#[derive(Deserialize)]
struct CalendarQuery {
    from: String,
    to: String,
}

/// The owner's Google Calendar from the fleet's copy (`calendar`): the calendars and the events
/// touching the days `from` to `to`.
async fn calendar(State(o): State<O>, h: HeaderMap, Query(q): Query<CalendarQuery>) -> Api {
    guard!(o, h);
    let day = |s: &str| {
        chrono::NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d")
            .with_context(|| format!("{s:?} is not a day (YYYY-MM-DD)"))
    };
    Ok(Json(
        crate::calendar::page_json(&o, day(&q.from)?, day(&q.to)?).await?,
    ))
}

/// The owner's changes to their calendar: written to Google first (see `calendar::act`).
async fn calendar_act(State(o): State<O>, h: HeaderMap, Json(a): Json<Act>) -> Api {
    guard!(o, h, write);
    Ok(Json(crate::calendar::act(&o, &a.op, &a.body).await?))
}

// ---------------------------------------------------------------- jira

#[derive(Deserialize)]
struct JiraQuery {
    project: Option<String>,
    sprint: Option<String>,
    assignee: Option<String>,
    status: Option<String>,
    fleet: Option<String>,
    q: Option<String>,
    limit: Option<i64>,
}

/// Every connected Jira's tickets, from the local copy (`jira_sync`): nothing here calls Jira.
async fn jira_issues(State(o): State<O>, h: HeaderMap, Query(q): Query<JiraQuery>) -> Api {
    guard!(o, h);
    let pick = |v: Option<String>, default: &str| {
        v.map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| default.to_owned())
    };
    if let Some(v) = q.fleet.as_deref().map(str::trim).filter(|v| !v.is_empty())
        && !["any", "waiting", "planned", "none"].contains(&v)
    {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            format!("fleet is any, waiting, planned or none, not {v:?}"),
        ));
    }
    let f = crate::jira_sync::IssueFilter {
        project: q.project.filter(|p| !p.trim().is_empty()),
        sprint: pick(q.sprint, "all"),
        assignee: pick(q.assignee, "any"),
        status: pick(q.status, "open"),
        fleet: pick(q.fleet, "any"),
        q: q.q.filter(|s| !s.trim().is_empty()),
        limit: q.limit.unwrap_or(500),
    };
    Ok(Json(crate::jira_sync::issues_json(&o, &f).await?))
}

#[derive(Deserialize)]
struct JiraIssueQuery {
    project: String,
    key: String,
}

/// One ticket as Jira has it now, for its details on the roadmap: the copy holds no
/// descriptions, so this one read goes to Jira (the orchestrator's credential, scoped to the
/// project's key). The description comes as Jira's own document, cleaned into a tree the page
/// lays out (`doc`, see `jira::adf_doc`), and as plain text; a Jira without that document format
/// (Server, Data Center) gives the text alone. Either way it is Jira's text, shown as text.
async fn jira_issue(State(o): State<O>, h: HeaderMap, Query(q): Query<JiraIssueQuery>) -> Api {
    guard!(o, h);
    let jira = crate::jira::for_project(&o, q.project.trim()).await?;
    let key = q.key.trim();
    match jira.issue_doc(key).await {
        Ok(v) => Ok(Json(v)),
        Err(e) if !crate::jira::Jira::no_document(&e) => Err(e.into()),
        Err(e) => {
            tracing::debug!("reading {key} as a document failed, reading its text: {e:#}");
            let mut v = jira.issue(key).await?;
            v["doc"] = Value::Null;
            Ok(Json(v))
        }
    }
}

/// Reading every Jira again now, in full: what the owner presses when the page looks stale.
async fn jira_act(State(o): State<O>, h: HeaderMap, Json(a): Json<Act>) -> Api {
    guard!(o, h, write);
    match a.op.as_str() {
        // In the background: a full read of every account can take a while, and the page shows
        // the result when it comes.
        "refresh" => {
            if !crate::jira_sync::sync_all_soon(&o, None) {
                return Ok(Json(json!({"done": "already reading Jira"})));
            }
            o.audit("owner", "jira.refresh", json!({})).await;
            Ok(Json(
                json!({"done": "reading Jira; this page updates when it is done"}),
            ))
        }
        // Any ticket onto the roadmap: one someone else holds, unassigned, or in the backlog.
        "roadmap_add" => {
            let project = a.body["project"].as_str().context("project is required")?;
            let key = a.body["key"].as_str().context("key is required")?;
            let done = crate::roadmap::add(&o, project, key, "owner").await?;
            Ok(Json(json!({"done": done})))
        }
        other => Err(ApiError(
            StatusCode::BAD_REQUEST,
            format!("unknown operation {other:?}"),
        )),
    }
}

// ---------------------------------------------------------------- roadmap

#[derive(Deserialize)]
struct TicketQuery {
    project: String,
    key: String,
}

/// One ticket's estimates and what its work took: every estimate it was given, oldest first, the
/// task the roadmap started (or adopted) for it, that task's measured actuals, and its planner's
/// session and review of the estimate (see `planner`), when it had one.
async fn roadmap_ticket(State(o): State<O>, h: HeaderMap, Query(q): Query<TicketQuery>) -> Api {
    guard!(o, h);
    let (project, key) = (q.project.trim(), q.key.trim().to_uppercase());
    let estimates = crate::estimates::history(&o, project, &key).await?;
    let task: Option<(String, Option<i64>, String)> = sqlx::query_as(
        "select t.id, t.key_no, t.status from roadmap_items r join tasks t on t.id = r.task_id
          where r.project = $1 and r.jira_key = $2 order by r.id desc limit 1",
    )
    .bind(project)
    .bind(&key)
    .fetch_optional(&o.db)
    .await?;
    let actual = match &task {
        Some((id, ..)) => Some(crate::estimates::actuals(&o, id).await?.json()),
        None => None,
    };
    // The planner's words are its own: shown as text, like every rationale.
    let (session, review) = crate::planner::ticket_json(&o, project, &key).await?;
    Ok(Json(json!({
        "estimates": estimates.iter().map(|e| e.json()).collect::<Vec<_>>(),
        "task": task.map(|(id, key_no, status)| json!({
            "id": id, "key": key_no.map_or_else(|| id.clone(), crate::model::task_key),
            "status": status,
        })),
        "actual": actual,
        "estimate_session": session,
        "review": review,
    })))
}

async fn roadmap(State(o): State<O>, h: HeaderMap) -> Api {
    guard!(o, h);
    Ok(Json(crate::roadmap::board_json(&o).await?))
}

/// Which features `/api/features` lists: one project's, or all.
#[derive(Deserialize)]
struct FeaturesQuery {
    project: Option<String>,
}

/// The fleet's features (see `features`), for the board and a project's page.
async fn features_list(State(o): State<O>, h: HeaderMap, Query(q): Query<FeaturesQuery>) -> Api {
    guard!(o, h);
    let project = q.project.filter(|p| !p.trim().is_empty());
    let mut v = crate::features::list_json(&o, project.as_deref()).await?;
    // What each waits on the owner for, so its card opens the question itself. One read for all.
    let ids: Vec<String> = v["features"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| f["task"].as_str().map(str::to_owned))
        .collect();
    let open: Vec<HumanItemRow> = sqlx::query_as(
        "select * from human_items where task_id = any($1) and state = 'open' order by id",
    )
    .bind(&ids)
    .fetch_all(&o.db)
    .await?;
    for f in v["features"].as_array_mut().into_iter().flatten() {
        let task = f["task"].as_str().unwrap_or_default().to_owned();
        f["refine"] = crate::refine::summary(&o, &task).await?;
        f["open_items"] = open
            .iter()
            .filter(|i| i.task_id.as_deref() == Some(task.as_str()))
            .map(item_json)
            .collect();
    }
    Ok(Json(v))
}

/// A task's refinement board (see `refine`): its cards, chat, rounds, decisions and questionnaire.
async fn refine_get(State(o): State<O>, h: HeaderMap, Path(id): Path<String>) -> Api {
    guard!(o, h);
    let task = crate::tasks::owner_task(&o, &id).await?;
    Ok(Json(crate::refine::json(&o, &task).await?))
}

/// The owner's changes to a board: `open`, `move`, `note`, `area`, `remove`, `place`, `say`,
/// `start`, `finish` and `decision`.
async fn refine_act(
    State(o): State<O>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(a): Json<Act>,
) -> Api {
    guard!(o, h, write);
    let task = crate::tasks::owner_task(&o, &id).await?;
    crate::refine::owner_act(&o, &task, &a.op, &a.body)
        .await
        .map(Json)
        .map_err(|e| ApiError(StatusCode::BAD_REQUEST, format!("{e:#}")))
}

/// One feature's page: its plan, its tickets and where each stands.
async fn feature_detail(State(o): State<O>, h: HeaderMap, Path(id): Path<String>) -> Api {
    guard!(o, h);
    let mut v = crate::features::detail_json(&o, &id).await?;
    // Every question and decision the feature put to the owner, newest first, as a task's page
    // lists them: what is open, and a record of what was decided.
    let items: Vec<HumanItemRow> =
        sqlx::query_as("select * from human_items where task_id = $1 order by id desc")
            .bind(v["task"].as_str().unwrap_or_default())
            .fetch_all(&o.db)
            .await?;
    v["items"] = items.iter().map(item_json).collect();
    // Its refinement board, for the page's Refine button.
    v["refine"] = crate::refine::summary(&o, v["task"].as_str().unwrap_or_default()).await?;
    Ok(Json(v))
}

/// The owner's moves of a feature's tickets (see `features::Move`): `move` with `to` (a day,
/// `YYYY-MM-DD`, or `plan`), `start_now`, `drop` and `restore`, each with `keys` (one ticket, or a
/// whole wave). Straight through and audited, as the roadmap's own planning is.
async fn feature_act(
    State(o): State<O>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(a): Json<Act>,
) -> Api {
    guard!(o, h, write);
    let keys: Vec<String> = a.body["keys"]
        .as_array()
        .context("keys is required")?
        .iter()
        .filter_map(|k| k.as_str().map(str::to_owned))
        .collect();
    let mv = crate::features::Move::parse(&a.op, a.body["to"].as_str())
        .map_err(|e| ApiError(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    let done = crate::features::owner_move(&o, &id, &keys, mv, "owner").await?;
    Ok(Json(json!({"done": done})))
}

/// A window of the roadmap as the page sends it: `{date: "YYYY-MM-DD", session}` (`day` is taken
/// for `date` too).
fn window_arg(v: &Value) -> Option<(chrono::NaiveDate, i32)> {
    let date = v["date"].as_str().or(v["day"].as_str())?;
    let date = chrono::NaiveDate::parse_from_str(date.trim(), "%Y-%m-%d").ok()?;
    let session = i32::try_from(v["session"].as_i64()?).ok()?;
    Some((date, session))
}

/// The owner's decisions on the roadmap (see `roadmap`): which tickets go on the plan, where one
/// goes by hand, how big one is, and reading Jira now. Straight through, audited there: nobody
/// but the owner can approve what starts, so there is no proposal to wait for.
async fn roadmap_act(State(o): State<O>, h: HeaderMap, Json(a): Json<Act>) -> Api {
    guard!(o, h, write);
    let ids = || -> Result<Vec<i64>, ApiError> {
        match (&a.body["ids"], a.body["id"].as_i64()) {
            (Value::Array(list), _) => Ok(list.iter().filter_map(Value::as_i64).collect()),
            (_, Some(id)) => Ok(vec![id]),
            _ => Err(ApiError(StatusCode::BAD_REQUEST, "ids is required".into())),
        }
    };
    match a.op.as_str() {
        "approve" | "decline" | "skip" | "restore" => {
            let n = crate::roadmap::set_state(&o, &ids()?, &a.op, "owner").await?;
            Ok(Json(json!({"done": format!("{n} changed")})))
        }
        // Tickets from the fleet's copy of Jira onto the roadmap.
        "plan" => {
            let tickets: Vec<(String, String)> = a.body["tickets"]
                .as_array()
                .context("tickets is required")?
                .iter()
                .filter_map(|t| {
                    Some((
                        t["project"].as_str()?.to_owned(),
                        t["key"].as_str()?.to_owned(),
                    ))
                })
                .collect();
            // A ticket dropped on the planner says where it goes, in the same step: `at` is a
            // window ({date, session}: a day, `YYYY-MM-DD`, and a window of it) or null for
            // wherever the plan puts it. Without `at`, a ticket placed by hand stays where it is.
            let bad = |m: &str| ApiError(StatusCode::BAD_REQUEST, m.into());
            let pin = match a.body.get("at") {
                None => crate::roadmap::Pin::Keep,
                Some(Value::Null) => crate::roadmap::Pin::At(None),
                Some(at) => {
                    let Some((d, s)) = window_arg(at) else {
                        return Err(bad("at is {date: YYYY-MM-DD, session} or null"));
                    };
                    let [(project, key)] = tickets.as_slice() else {
                        return Err(bad("a window takes one ticket"));
                    };
                    // The window is a cell of the lane the page showed (one account's windows):
                    // a ticket whose project plans in another lane cannot go there, since the same
                    // cell is another time in its own lane.
                    if let Some(shown) = a.body["lane"].as_u64() {
                        let lanes = crate::roadmap::lanes(&o).await?;
                        let own = lanes.of(project);
                        if own as u64 != shown {
                            return Err(bad(&format!(
                                "{key} is planned in {}'s windows, not {}'s: show its lane and drop it there",
                                lanes.lanes[own].label,
                                lanes
                                    .lanes
                                    .get(shown as usize)
                                    .map_or("another account", |l| l.label.as_str())
                            )));
                        }
                    }
                    crate::roadmap::Pin::At(Some((d, s)))
                }
            };
            let done = crate::roadmap::plan_tickets_pinned(&o, &tickets, pin, "owner").await?;
            Ok(Json(json!({"done": done})))
        }
        "spread" => {
            let n = crate::roadmap::spread(&o).await?;
            Ok(Json(
                json!({"done": format!("{n} back where the plan puts them")}),
            ))
        }
        // `{id, date, session}` puts it in that window; `{id}` alone, back where the plan puts it.
        "place" => {
            let id = a.body["id"].as_i64().context("id is required")?;
            let at = match a.body.get("date").or(a.body.get("day")) {
                None | Some(Value::Null) => None,
                Some(_) => Some(window_arg(&a.body).ok_or_else(|| {
                    ApiError(
                        StatusCode::BAD_REQUEST,
                        "a window is {date: YYYY-MM-DD, session}".into(),
                    )
                })?),
            };
            crate::roadmap::place(&o, id, at).await?;
            Ok(Json(json!({"done": "placed"})))
        }
        // The owner asks for a ticket's estimate (the page's Estimate button): from its project's
        // planner where one serves it, else from the brain; asked again by itself while nobody
        // answers. By roadmap item (`id`) or by ticket (`project`, `key`).
        "estimate_request" => {
            use crate::estimates::Target;
            let target = match (a.body["id"].as_i64(), a.body["key"].as_str()) {
                (Some(id), _) => Target::Item(id),
                (None, Some(key)) => Target::Key {
                    project: Some(a.body["project"].as_str().context("project is required")?),
                    key,
                },
                _ => {
                    return Err(ApiError(
                        StatusCode::BAD_REQUEST,
                        "name the roadmap item (id) or the ticket (project, key)".into(),
                    ));
                }
            };
            let ticket = crate::estimates::ticket_of(&o, target).await?;
            let said = crate::estimates::ask(&o, std::slice::from_ref(&ticket), "owner").await?;
            Ok(Json(json!({"done": format!("{}: {said}", ticket.1)})))
        }
        // The owner's estimate: by roadmap item (`id`) or by ticket (`project`, `key`), as
        // complexity and effort with a forecast, or as the share of a window alone.
        "estimate" => {
            use crate::estimates::{NewEstimate, Source, Target};
            let target = match (a.body["id"].as_i64(), a.body["key"].as_str()) {
                (Some(id), _) => Target::Item(id),
                (None, Some(key)) => Target::Key {
                    project: Some(a.body["project"].as_str().context("project is required")?),
                    key,
                },
                _ => {
                    return Err(ApiError(
                        StatusCode::BAD_REQUEST,
                        "name the roadmap item (id) or the ticket (project, key)".into(),
                    ));
                }
            };
            let e = NewEstimate::from_json(&a.body)
                .map_err(|e| ApiError(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
            let row =
                crate::estimates::record(&o, target, e, Source::Owner, "owner", None, None).await?;
            crate::roadmap::tick_soon(&o);
            Ok(Json(json!({"done": crate::estimates::said(&row)})))
        }
        // A ticket of the owner's run as a feature: a feature owner plans its tickets, and runs
        // them once the owner approves its plan (see `features`).
        "feature" => {
            let project = need(&a.body, "project")?;
            let key = need(&a.body, "key")?;
            let task = crate::features::start(&o, &project, &key, "owner").await?;
            Ok(Json(json!({
                "done": format!("{} plans {key} now: its plan comes to you to approve", task.key()),
                "task": task.id,
            })))
        }
        // Jira first, so the roadmap reads what Jira says now; both in the background.
        "sync" => {
            let then: Box<dyn FnOnce(O) + Send> = Box::new(|o: O| {
                tokio::spawn(async move {
                    if let Err(e) = crate::roadmap::sync_now(&o).await {
                        tracing::warn!("reading the roadmap failed: {e:#}");
                    }
                });
            });
            let started = crate::jira_sync::sync_all_soon(&o, Some(then));
            // A read already running: the roadmap is read again from the copy as it stands.
            if !started {
                let o = o.clone();
                tokio::spawn(async move {
                    if let Err(e) = crate::roadmap::sync_now(&o).await {
                        tracing::warn!("reading the roadmap failed: {e:#}");
                    }
                });
            }
            Ok(Json(json!({"done": if started {
                "reading Jira; this page updates when it is done"
            } else {
                "already reading Jira"
            }})))
        }
        other => Err(ApiError(
            StatusCode::BAD_REQUEST,
            format!("unknown operation {other:?}"),
        )),
    }
}

// ---------------------------------------------------------------- retrospective

async fn retro(State(o): State<O>, h: HeaderMap) -> Api {
    guard!(o, h);
    Ok(Json(crate::retro::json(&o).await?))
}

/// The same two decisions the cards offer, by the same code path.
async fn retro_act(State(o): State<O>, h: HeaderMap, Json(a): Json<Act>) -> Api {
    guard!(o, h, write);
    // A review on demand, over as many days as asked for; the scheduled one covers the last day.
    if a.op == "run" {
        let days = a.body["days"].as_i64().unwrap_or(1);
        let note = crate::retro::run_now(&o, days).await?;
        return Ok(Json(json!({"done": note})));
    }
    let id = a.body["id"].as_i64().context("id is required")?;
    let action = match a.op.as_str() {
        "make_task" => "t",
        "dismiss" => "x",
        other => {
            return Err(ApiError(
                StatusCode::BAD_REQUEST,
                format!("unknown operation {other:?}"),
            ));
        }
    };
    let note = crate::retro::button(&o, &format!("rt|{id}|{action}")).await?;
    Ok(Json(json!({"done": note})))
}

// ---------------------------------------------------------------- people

#[derive(Deserialize)]
struct PeopleQuery {
    /// A name, handle, tag, project or position, any part of it.
    q: Option<String>,
    tag: Option<String>,
    project: Option<String>,
    language: Option<String>,
    limit: Option<i64>,
}

/// The people records, filtered: what the retrospective has written and the owner reviews.
async fn people(State(o): State<O>, h: HeaderMap, Query(q): Query<PeopleQuery>) -> Api {
    guard!(o, h);
    let filter = crate::people::Filter {
        q: q.q,
        tag: q.tag,
        project: q.project,
        language: q.language,
        limit: Some(match q.limit {
            Some(n) if n > 0 => n.min(500),
            _ => 200,
        }),
    };
    Ok(Json(crate::people::list_json(&o, &filter).await?))
}

/// The owner adds someone the retrospective has not met yet.
async fn people_act(State(o): State<O>, h: HeaderMap, Json(a): Json<Act>) -> Api {
    guard!(o, h, write);
    if a.op != "create" {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            format!("unknown operation {:?}", a.op),
        ));
    }
    let id = crate::people::owner_create(&o, &need(&a.body, "name")?).await?;
    Ok(Json(json!({"done": format!("Added #{id}."), "id": id})))
}

async fn person(State(o): State<O>, h: HeaderMap, Path(id): Path<i64>) -> Api {
    guard!(o, h);
    Ok(Json(crate::people::detail_json(&o, id).await?))
}

/// The owner's edit (whatever the form sends replaces what is there) or delete.
async fn person_act(
    State(o): State<O>,
    h: HeaderMap,
    Path(id): Path<i64>,
    Json(a): Json<Act>,
) -> Api {
    guard!(o, h, write);
    let done = match a.op.as_str() {
        "edit" => crate::people::owner_edit(&o, id, &a.body).await?,
        "delete" => crate::people::owner_delete(&o, id).await?,
        other => {
            return Err(ApiError(
                StatusCode::BAD_REQUEST,
                format!("unknown operation {other:?}"),
            ));
        }
    };
    Ok(Json(json!({"done": done})))
}

// ---------------------------------------------------------------- the kit

async fn kit(State(o): State<O>, h: HeaderMap) -> Api {
    guard!(o, h);
    Ok(Json(crate::kit::json(&o).await?))
}

/// One item for its editor: a skill's files in full, an MCP server's config with placeholders.
async fn kit_item(State(o): State<O>, h: HeaderMap, Path(id): Path<i64>) -> Api {
    guard!(o, h);
    Ok(Json(crate::kit::item_json(&o, id).await?))
}

/// Every change to the kit, as the owner (the kit refuses anyone else; see `kit.rs`).
async fn kit_act(State(o): State<O>, h: HeaderMap, Json(a): Json<Act>) -> Api {
    use crate::kit;
    guard!(o, h, write);
    let b = &a.body;
    let id = || b["id"].as_i64().context("id is required");
    let done = match a.op.as_str() {
        // What a node has, to choose from. The answer carries no secret value.
        "capture" => {
            return Ok(Json(
                kit::capture(&o, Actor::Owner, &need(b, "node")?).await?,
            ));
        }
        "import" => {
            let sel: kit::Selection = serde_json::from_value(b.clone())
                .context("skills, plugins and mcp are lists of names")?;
            kit::import(&o, Actor::Owner, &need(b, "capture")?, &sel).await?
        }
        "enable" => kit::set_enabled(&o, Actor::Owner, id()?, true).await?,
        "disable" => kit::set_enabled(&o, Actor::Owner, id()?, false).await?,
        // An MCP server's tools called without asking, or asking again.
        "allow" => kit::set_allowed(&o, Actor::Owner, id()?, true).await?,
        "disallow" => kit::set_allowed(&o, Actor::Owner, id()?, false).await?,
        "delete" => kit::delete(&o, Actor::Owner, id()?).await?,
        "skill_save" => {
            let files: std::collections::BTreeMap<String, String> =
                serde_json::from_value(b["files"].clone()).context("files are {path: text}")?;
            kit::save_skill(&o, Actor::Owner, &need(b, "name")?, &files).await?
        }
        "mcp_save" => {
            // The editor sends the config as the text the owner typed.
            let config: Value = match &b["config"] {
                Value::String(text) => {
                    serde_json::from_str(text).context("the config is not valid JSON")?
                }
                other => other.clone(),
            };
            kit::save_mcp(&o, Actor::Owner, &need(b, "name")?, config).await?
        }
        "plugin_add" => {
            let p = fleet_proto::KitPlugin {
                plugin: need(b, "plugin")?,
                marketplace: need(b, "marketplace")?,
                marketplace_source: need(b, "source")?,
            };
            kit::add_plugin(&o, Actor::Owner, &p).await?
        }
        other => {
            return Err(ApiError(
                StatusCode::BAD_REQUEST,
                format!("unknown operation {other:?}"),
            ));
        }
    };
    Ok(Json(json!({"done": done})))
}
