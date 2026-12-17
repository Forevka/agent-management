//! Tasks and agents: creation, placement on nodes, and delivering messages to sessions.

use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Utc};
use fleet_proto::{Body, SecretFile, SpawnAgent, StopAgent};
use serde_json::{Value, json};

use crate::{
    chat::{From, Notify, clip, esc},
    core::Orchestrator,
    model::{
        AgentRow, BRAIN_AGENT, BRAIN_TASK, NewAgent, NodeRow, ProjectRow, RETRO_AGENT,
        SECRETARY_AGENT, TaskRow, status,
    },
    prompts,
};

pub struct CreateTask {
    pub project: String,
    pub title: String,
    pub brief: String,
    pub ticket: Option<String>,
    /// Existing agent name or id.
    pub agent: Option<String>,
    pub new_agent: Option<NewAgent>,
    /// The task's own Claude model and effort (None: the agent's). Checked to be valid here;
    /// whether the brain may choose them is checked where it asks (`tools`).
    pub model: Option<String>,
    pub effort: Option<String>,
}

pub async fn project(o: &Orchestrator, slug: &str) -> Result<ProjectRow> {
    sqlx::query_as("select * from projects where slug = $1")
        .bind(slug)
        .fetch_optional(&o.db)
        .await?
        .with_context(|| format!("unknown project {slug:?}; create it in the web UI first"))
}

/// The project's "needs you" topic, created on first use: the one place in Telegram where a
/// project asks something of the owner. Tasks have no topics of their own.
pub async fn needs_you(o: &Orchestrator, slug: &str) -> Result<i64> {
    let p = project(o, slug).await?;
    if let Some(t) = p.needs_you_topic {
        return Ok(t);
    }
    let topic = o
        .chat
        .create_topic(&format!("{} · needs you", p.slug))
        .await?;
    // Two first uses at once must not leave two topics: the first one recorded wins.
    let kept: i64 = sqlx::query_scalar(
        "update projects set needs_you_topic = coalesce(needs_you_topic, $2) where slug = $1
         returning needs_you_topic",
    )
    .bind(slug)
    .bind(topic)
    .fetch_one(&o.db)
    .await?;
    if kept != topic {
        let _ = o.chat.delete_topic(topic).await;
    }
    Ok(kept)
}

pub async fn find_agent(o: &Orchestrator, name_or_id: &str) -> Result<Option<AgentRow>> {
    Ok(
        sqlx::query_as("select * from agents where id = $1 or lower(name) = lower($1)")
            .bind(name_or_id.trim_start_matches('@'))
            .fetch_optional(&o.db)
            .await?,
    )
}

/// Agent names show up in Telegram, summaries the owner approves and messages to other agents,
/// so they are kept plain: 1-40 letters, digits, spaces and `_.-`.
pub fn check_agent_name(name: &str) -> Result<()> {
    let n = name.chars().count();
    ensure!(
        (1..=40).contains(&n)
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || " _.-".contains(c)),
        "agent name must be 1-40 characters of letters, digits, spaces, _ . and -"
    );
    Ok(())
}

/// Creates an agent identity. It has no Telegram bot of its own: only the orchestrator's bot
/// posts, and nothing of a task's work goes to Telegram anyway.
pub async fn create_agent(o: &Orchestrator, project: &str, new: &NewAgent) -> Result<AgentRow> {
    let name = new.name.trim();
    check_agent_name(name)?;
    if !matches!(new.role.as_str(), "implementor" | "reviewer" | "tester") {
        bail!("role must be implementor, reviewer or tester");
    }
    if find_agent(o, name).await?.is_some() {
        bail!("an agent named {name} already exists; reuse it or pick another name");
    }
    let id = format!(
        "{}-{}",
        slugify(name),
        crate::web::random_token()[..6].to_lowercase()
    );
    sqlx::query("insert into agents (id, name, role, project) values ($1, $2, $3, $4)")
        .bind(&id)
        .bind(name)
        .bind(&new.role)
        .bind(project)
        .execute(&o.db)
        .await?;
    o.audit(
        "orchestrator",
        "agent.create",
        json!({"agent": id, "project": project}),
    )
    .await;
    Ok(sqlx::query_as("select * from agents where id = $1")
        .bind(&id)
        .fetch_one(&o.db)
        .await?)
}

/// The agent that should run `task` now: the one it is assigned to, a free sibling, or a new
/// one, growing the project up to `FLEET_MAX_AGENTS_PER_PROJECT`.
///
/// `None` means every agent of the project is busy and it may not grow, so the task waits.
///
/// Two rules shape this:
/// - **A session belongs to the agent that opened it.** Resuming someone else's session would
///   hand an agent a transcript addressed to another name, so a task that has already run stays
///   with its agent however long that takes.
/// - **An agent is only worth adding if something can run it.** Growing the pool while no node
///   has a free slot for the project would leave a permanent agent behind for nothing.
async fn agent_for(
    o: &Orchestrator,
    task: &TaskRow,
    resume: Option<&str>,
    grow: bool,
) -> Result<Option<AgentRow>> {
    let assigned: AgentRow = match &task.agent_id {
        Some(a) => {
            sqlx::query_as("select * from agents where id = $1")
                .bind(a)
                .fetch_one(&o.db)
                .await?
        }
        None => bail!("task {} has no agent", task.id),
    };
    if is_free(o, &assigned.id, &task.id).await? {
        return Ok(Some(assigned));
    }
    // The fleet's own standing sessions are one of a kind, and a task that has already run is
    // bound to the agent that opened its session: in both cases the only answer is to wait. So is
    // a planner's estimate: one planner per project takes its tickets one at a time.
    // A feature owner too: its agent is the one that holds what it learned of its feature.
    if resume.is_some()
        || crate::model::is_builtin_task(&task.id)
        || task.is_estimate()
        || task.is_feature()
    {
        return Ok(None);
    }
    let siblings: Vec<AgentRow> = sqlx::query_as(
        "select * from agents where project = $1 and role = $2 and id <> $3 order by created_at",
    )
    .bind(&task.project)
    .bind(&assigned.role)
    .bind(&assigned.id)
    .fetch_all(&o.db)
    .await?;
    for a in &siblings {
        if is_free(o, &a.id, &task.id).await? {
            return Ok(Some(a.clone()));
        }
    }
    if !grow {
        return Ok(None);
    }
    // One grower per project at a time, or two tasks dispatched together both read "one below
    // the cap" and the project ends up one agent over it. Counted again inside the lock, since
    // the count above was taken outside it. (Lock order: task, project, agent.)
    let project_lock = o.project_lock(&task.project);
    let _project_held = project_lock.lock().await;
    let have: i64 =
        sqlx::query_scalar("select count(*) from agents where project = $1 and role = $2")
            .bind(&task.project)
            .bind(&assigned.role)
            .fetch_one(&o.db)
            .await?;
    if have >= o.cfg.max_agents_per_project {
        return Ok(None);
    }
    if !project_has_room(o, &task.project).await? {
        return Ok(None);
    }
    // Named after the project's first agent, so a reader can see they are the same role on the
    // same code: `bioins-dev`, then `bioins-dev 2`. The number is the first one free rather than
    // the count, because an agent removed earlier would otherwise collide on the unique name.
    let Some(name) = free_agent_name(o, &assigned.name).await? else {
        return Ok(None);
    };
    let new = crate::model::NewAgent {
        name,
        role: assigned.role.clone(),
    };
    match create_agent(o, &task.project, &new).await {
        Ok(a) => {
            // A grown agent is a second copy of the one it was cloned from, so it must run the
            // same way. Without this it would have no model or effort of its own and fall back
            // to the fleet default — a task would quietly change model (and cost) just because
            // its own specialist happened to be busy. The node preference comes along too: the
            // project is checked out there, and it stays a preference, not a pin.
            let a: AgentRow = sqlx::query_as(
                "update agents set model = $2, effort = $3, preferred_node = $4
                 where id = $1 returning *",
            )
            .bind(&a.id)
            .bind(&assigned.model)
            .bind(&assigned.effort)
            .bind(&assigned.preferred_node)
            .fetch_one(&o.db)
            .await?;
            tracing::info!(
                "project {} grew to {} agents so {} need not wait",
                task.project,
                have + 1,
                task.id
            );
            Ok(Some(a))
        }
        // Growing is an optimisation; if it fails the task simply waits for its own agent.
        Err(e) => {
            tracing::warn!("growing project {} failed: {e:#}", task.project);
            Ok(None)
        }
    }
}

/// The name a project's agents are numbered from: `bioins-dev 2` grows into `bioins-dev 3`,
/// not `bioins-dev 2 2`. A name that merely ends in a word is left alone.
fn agent_name_base(like: &str) -> &str {
    like.rsplit_once(' ')
        .filter(|(_, n)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
        .map_or(like, |(base, _)| base)
        .trim()
}

/// `"<base> 2"`, or the next number up if that name is taken. `None` when even a generous range
/// is used up, which means something is wrong rather than that the fleet should keep counting.
async fn free_agent_name(o: &Orchestrator, like: &str) -> Result<Option<String>> {
    let base = agent_name_base(like);
    for n in 2..=20 {
        let name = format!("{base} {n}");
        if check_agent_name(&name).is_err() {
            return Ok(None);
        }
        if find_agent(o, &name).await?.is_none() {
            return Ok(Some(name));
        }
    }
    Ok(None)
}

/// Whether `agent` has no live run other than `except_task`'s.
pub(crate) async fn is_free(o: &Orchestrator, agent: &str, except_task: &str) -> Result<bool> {
    Ok(!sqlx::query_scalar::<_, bool>(
        "select exists(select 1 from tasks where agent_id = $1 and running and id <> $2)",
    )
    .bind(agent)
    .bind(except_task)
    .fetch_one(&o.db)
    .await?)
}

/// Whether this task's project may still be given another agent, so that a dispatch attempt is
/// worth making even though every agent it has is busy.
async fn can_grow(o: &Orchestrator, task: &TaskRow) -> bool {
    if task.session_id.is_some()
        || crate::model::is_builtin_task(&task.id)
        || task.is_estimate()
        || task.is_feature()
    {
        return false;
    }
    // Counted per role, exactly as `agent_for` does it: the cap is on how many of a kind work
    // side by side, so a project may still have an implementor, a reviewer and a tester.
    let have: i64 = sqlx::query_scalar(
        "select count(*) from agents
         where project = $1 and role = (select role from agents where id = $2)",
    )
    .bind(&task.project)
    .bind(task.agent_id.as_deref().unwrap_or_default())
    .fetch_one(&o.db)
    .await
    .unwrap_or(i64::MAX);
    have < o.cfg.max_agents_per_project && project_has_room(o, &task.project).await.unwrap_or(false)
}

/// Whether some online node can run this project (mapped, or assigned to clone), has a free
/// agent slot, and disk space for the run. Only asked for the owner's tasks (the fleet's own
/// sessions never grow), so a node held for its disk counts as full.
async fn project_has_room(o: &Orchestrator, project: &str) -> Result<bool> {
    // Usable Claude usage is the project's accounts' (see `accounts`): Personal's is the node's.
    let pa = crate::accounts::for_project(o, project).await?;
    Ok(node_load(o).await?.iter().any(|(n, load)| {
        n.online
            && n.can_run(project)
            && *load < i64::from(n.max_agents.max(1))
            && !crate::disk::held(n, project)
            && pa.pick(n).is_some()
    }))
}

pub async fn create_task(o: &Arc<Orchestrator>, req: CreateTask) -> Result<TaskRow> {
    create_task_with(o, req, &[]).await
}

/// [`create_task`], with feed conversations (source, id, name) its agent may read besides its
/// project's channels (see `feeds::Scope`). Stored with the task in one transaction, so no
/// dispatch can find the task before its agent may read them.
pub async fn create_task_with(
    o: &Arc<Orchestrator>,
    req: CreateTask,
    feeds: &[(String, String, String)],
) -> Result<TaskRow> {
    create_task_of(o, req, feeds, None).await
}

/// [`create_task_with`], of a `kind` (`tasks.kind`): `None` for the fleet's ordinary work.
pub(crate) async fn create_task_of(
    o: &Arc<Orchestrator>,
    req: CreateTask,
    feeds: &[(String, String, String)],
    kind: Option<&str>,
) -> Result<TaskRow> {
    if let Some(m) = &req.model {
        crate::model::check_model_value("model", m)?;
    }
    if let Some(e) = &req.effort {
        crate::model::check_effort(e)?;
    }
    let proj = project(o, &req.project).await?;
    let agent = match (&req.agent, &req.new_agent) {
        (Some(a), _) => {
            let agent = find_agent(o, a)
                .await?
                .with_context(|| format!("no agent named {a}"))?;
            if agent.project.as_deref() != Some(proj.slug.as_str()) {
                bail!(
                    "agent {} belongs to project {:?}, not {}",
                    agent.name,
                    agent.project,
                    proj.slug
                );
            }
            // A planner only estimates roadmap tickets: its sessions are sealed read-only whatever
            // the task (see `build_spawn`), so a task given to it could never be worked.
            ensure!(
                agent.role != crate::model::PLANNER_ROLE,
                "{} is the project's planner: it only estimates tickets and takes no tasks",
                agent.name
            );
            // A feature owner runs its feature, and only that: another task given to it would take
            // the one session it keeps its feature in.
            ensure!(
                agent.role != crate::model::FEATURE_ROLE
                    || kind == Some(crate::model::FEATURE_KIND),
                "{} owns a feature: give its work to it with `feature route`, not a task of its own",
                agent.name
            );
            agent
        }
        (None, Some(new)) => create_agent(o, &proj.slug, new).await?,
        (None, None) => bail!("give either agent (an existing agent) or new_agent"),
    };

    let id = match &req.ticket {
        Some(t) if !t.trim().is_empty() => format!("{}-{}", proj.slug, slugify_ticket(t)),
        _ => {
            let n: i32 = sqlx::query_scalar("update projects set next_ticket = next_ticket + 1 where slug = $1 returning next_ticket - 1")
                .bind(&proj.slug)
                .fetch_one(&o.db)
                .await?;
            format!("{}-{n}", proj.slug)
        }
    };
    if o.task(&id).await?.is_some() {
        bail!("task {id} already exists; use send_to_task to continue it");
    }
    // `key_no` is not named here on purpose: the column defaults to the fleet-wide sequence, so
    // every task gets the handle the owner names it by (`F-41`) whichever path creates it.
    let mut tx = o.db.begin().await?;
    // No topic: a task lives on the web, and Telegram is only where it needs the owner.
    sqlx::query("insert into tasks (id, project, title, brief, agent_id, status, model, effort, kind) values ($1, $2, $3, $4, $5, 'queued', $6, $7, $8)")
        .bind(&id)
        .bind(&proj.slug)
        .bind(&req.title)
        .bind(&req.brief)
        .bind(&agent.id)
        .bind(&req.model)
        .bind(&req.effort)
        .bind(kind)
        .execute(&mut *tx)
        .await?;
    for (source, conversation, _) in feeds {
        sqlx::query(
            "insert into task_feeds (task_id, source, conversation_id, shared_by)
             values ($1, $2, $3, 'orchestrator') on conflict do nothing",
        )
        .bind(&id)
        .bind(source)
        .bind(conversation)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    let task = o.task(&id).await?.context("task vanished")?;
    o.audit(
        "orchestrator",
        "task.create",
        json!({"task": id, "agent": agent.id}),
    )
    .await;
    // A task made from a ticket is about that ticket: record it as a link so the board can say
    // so, rather than leaving it buried in the id. A ticket the fleet cannot classify (a bare
    // word someone typed) is simply not linked; it is still the task's id either way.
    if let Some(t) = req.ticket.as_deref().filter(|t| !t.trim().is_empty())
        && let Err(e) = crate::links::add(o, &task.id, t, "orchestrator").await
    {
        tracing::debug!("not linking {t:?} to {}: {e:#}", task.id);
    }
    if !feeds.is_empty() {
        o.audit(
            "orchestrator",
            "feed.share",
            json!({"task": task.id, "conversations": feeds.iter().map(|(s, c, _)| format!("{s}:{c}")).collect::<Vec<_>>()}),
        )
        .await;
        let names: Vec<String> = feeds.iter().map(|(_, _, n)| n.clone()).collect();
        o.post_task(&task, &crate::feeds::shared_note(&names), Notify::Silent)
            .await;
    }
    dispatch(o, &task, None, None).await?;
    Ok(o.task(&id).await?.unwrap_or(task))
}

/// Starts a task's agent on a suitable node, or leaves it queued with a note.
///
/// `prompt` overrides the first message (follow-ups); `resume` resumes the stored session.
pub async fn dispatch(
    o: &Arc<Orchestrator>,
    task: &TaskRow,
    prompt: Option<String>,
    resume: Option<String>,
) -> Result<Dispatched> {
    let lock = o.task_lock(&task.id);
    let _held = lock.lock().await;
    // The caller's copy may predate a run another caller started while we waited.
    let task = o.task(&task.id).await?.context("task vanished")?;
    if task.running {
        return Ok(Dispatched::Lost);
    }
    dispatch_locked(o, &task, prompt, resume, &Origin::Other).await
}

/// Starts a queued task (resuming its session), unless it stopped being queued in the meantime:
/// the caller's list of queued tasks may be stale by the time each one's turn comes.
async fn dispatch_if_queued(o: &Arc<Orchestrator>, task: &TaskRow) -> Result<Dispatched> {
    let lock = o.task_lock(&task.id);
    let _held = lock.lock().await;
    let task = o.task(&task.id).await?.context("task vanished")?;
    if task.running || task.status != status::QUEUED {
        return Ok(Dispatched::Lost);
    }
    let resume = task.session_id.clone();
    dispatch_locked(o, &task, None, resume, &Origin::Other).await
}

/// What [`dispatch`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dispatched {
    /// A run was claimed and sent to a node.
    Started,
    /// No node can take it now: the task waits (with any follow-up kept for later).
    Waiting,
    /// Another dispatch claimed the task first; nothing was sent.
    Lost,
}

/// [`dispatch`] with the task's lock already held.
async fn dispatch_locked(
    o: &Arc<Orchestrator>,
    task: &TaskRow,
    prompt: Option<String>,
    resume: Option<String>,
    origin: &Origin,
) -> Result<Dispatched> {
    // A task one of the owner's own sessions holds is never started on a node: it is theirs until
    // they come back to it (or hand it off, which gives it a worker first; see `sessions`). What
    // was sent meanwhile waits in the queue and is handed to the session when it takes the task.
    if crate::sessions::waits_for_owner(o, task).await? {
        let holder = task.agent_id.clone().unwrap_or_default();
        return queue(
            o,
            task,
            &holder,
            prompt.as_deref(),
            origin,
            Some("⏳ Waits for your own Claude Code session to come back to it (`fleet session join`, then `scope --task`).".into()),
        )
        .await;
    }
    // One agent runs one session at a time (the node would otherwise kill the running session),
    // so a task whose agent is busy is given a free sibling, or a new one if the project may
    // still grow. Only when none of that is possible does it wait.
    let Some(agent) = agent_for(o, task, resume.as_deref(), true).await? else {
        let assigned = task.agent_id.clone().unwrap_or_default();
        let name: String = sqlx::query_scalar("select name from agents where id = $1")
            .bind(&assigned)
            .fetch_optional(&o.db)
            .await?
            .unwrap_or_else(|| assigned.clone());
        let busy: Option<String> =
            sqlx::query_scalar("select id from tasks where agent_id = $1 and running limit 1")
                .bind(&assigned)
                .fetch_optional(&o.db)
                .await?;
        let note = match busy {
            Some(other) => format!(
                "⏳ Queued: {} is busy with <b>{}</b>.",
                esc(&name),
                esc(&other)
            ),
            None => format!("⏳ Queued: {} cannot start it yet.", esc(&name)),
        };
        return queue(o, task, &assigned, prompt.as_deref(), origin, Some(note)).await;
    };
    // `agent` is only a candidate until the claim below rewrites `tasks.agent_id`, so every
    // bail-out from here on must queue the owner's follow-up against the agent the task
    // actually has. Addressing it to a candidate the task never gets would leave the message in
    // the queue for an agent that is not on it: `release_run_messages` only clears `run_id`, and
    // the claim below takes messages by `to_agent`, so nothing would ever deliver it.
    let holder = task.agent_id.clone().unwrap_or_else(|| agent.id.clone());
    // Held from here to the claim: two tasks given this agent at once must not both find it
    // free. (Lock order: task, then agent.) `agent_for` read the same flag a moment ago, so a
    // race only costs this task a turn in the queue, never a killed session.
    let agent_lock = o.agent_lock(&agent.id);
    let _agent_held = agent_lock.lock().await;
    if !is_free(o, &agent.id, &task.id).await? {
        return queue(
            o,
            task,
            &holder,
            prompt.as_deref(),
            origin,
            Some(format!(
                "⏳ Queued: {} just took other work.",
                esc(&agent.name)
            )),
        )
        .await;
    }
    let nodes = node_load(o).await?;
    // Nodes with the project mapped, and nodes that would clone it first. A planner's session
    // only on a node level with this build: an older one would give it the worker's skill and
    // write into the project's shared memory, the seal it does not know of.
    let candidates: Vec<&(NodeRow, i64)> = nodes
        .iter()
        .filter(|(n, _)| {
            n.can_run(&task.project)
                && (!needs_current_node(task) || fleet_proto::node_is_current(&n.app_version))
        })
        .collect();
    if candidates.is_empty() {
        // A node that runs the project but is behind this release cannot take a session that
        // needs it level (a feature owner's, a planner's, triage's): it is updating, which it
        // does once its sessions are done with their turns, so its idle ones are closed for it.
        let behind = behind_nodes(task, &nodes);
        for n in &behind {
            if let Err(e) = hurry_update(o, n).await {
                tracing::warn!("closing idle sessions on {} failed: {e:#}", n.name);
            }
        }
        // The task waits (with the message kept) until a node with the project connects; the
        // owner is told once per wait, not once per message. A wait starts at the last dispatch
        // (or the task's creation), and the note is marked in the transcript.
        let told: bool = sqlx::query_scalar(
            "select exists(select 1 from task_events where task_id = $1 and kind = 'waiting' and at >= $2)",
        )
        .bind(&task.id)
        .bind(task.dispatched_at.unwrap_or(task.created_at))
        .fetch_one(&o.db)
        .await?;
        // For the fleet's own sessions the owner's own message is always told why it waits
        // (they are retried by the fleet's texts; the owner should not wonder).
        let tell_owner =
            crate::model::is_builtin_task(&task.id) && matches!(origin, Origin::Owner(_));
        let note = if told && !tell_owner {
            None
        } else {
            if !told {
                sqlx::query(
                    "insert into task_events (task_id, kind, data) values ($1, 'waiting', $2)",
                )
                .bind(&task.id)
                .bind(format!("no node has project {}", task.project))
                .execute(&o.db)
                .await?;
            }
            // Telling the owner to assign the project to a node that is only updating would send
            // them to fix what is not broken.
            let behind: Vec<&str> = behind.iter().map(|n| n.name.as_str()).collect();
            // A clone that failed holds the project off that node until the owner retries: say
            // so, rather than send them to assign what is assigned.
            let failed = crate::node_projects::failed_on(o, &task.project).await?;
            Some(if !behind.is_empty() {
                format!(
                    "⏳ Waiting for {} to update to {}: this session runs only on a node level with \
                     the orchestrator. A node updates once its sessions finish their turns (the idle \
                     ones are closed for it), and this starts then.",
                    esc(&behind.join(", ")),
                    esc(fleet_proto::BUILD_VERSION)
                )
            } else if failed.is_empty() {
                format!(
                    "⏳ Waiting for a node with project <b>{}</b>: assign it to a node on the node's page \
                     in the web UI (with the project's repository URL set, the node clones it), or run \
                     <code>fleet project map {} &lt;dir&gt;</code> on a host.",
                    esc(&task.project),
                    esc(&task.project)
                )
            } else {
                let names = failed
                    .iter()
                    .map(|(n, _)| esc(n))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "⏳ Waiting for a node with project <b>{}</b>: cloning it failed on <b>{names}</b> \
                     (the reason is on the node's page in the web UI). Fix that and press Retry there, \
                     or run <code>fleet project map {} &lt;dir&gt;</code> on a host.",
                    esc(&task.project),
                    esc(&task.project)
                )
            })
        };
        return queue(o, task, &holder, prompt.as_deref(), origin, note).await;
    }
    // A resumed session only exists on the node that ran it. Once that node is gone (revoked),
    // the session is gone with it: the task starts afresh elsewhere.
    let resume = resume.filter(|_| {
        task.node_id
            .as_deref()
            .is_none_or(|id| nodes.iter().any(|(n, _)| n.id == id))
    });
    let pinned = resume.as_ref().and(task.node_id.as_deref());
    let has_slot = |(n, load): &&(NodeRow, i64)| n.online && *load < i64::from(n.max_agents.max(1));
    // A node about to run out of disk starts no new task run: it would fail there and cut its
    // session's transcript short. The fleet's own sessions are exempt, so the owner can still
    // reach the fleet while they free space.
    let disk_held = |n: &NodeRow| {
        !crate::model::is_builtin_task(&task.id) && crate::disk::held(n, &task.project)
    };
    // Likewise a node where none of the project's Claude accounts can be used now (see
    // `accounts`: the primary, else the fallback; Personal's usage is the node's): the run would
    // end at its first request. The fleet's own sessions are not held here either; they fail and
    // say so, which the owner can read.
    let accounts = if crate::accounts::applies(task) {
        Some(crate::accounts::for_project(o, &task.project).await?)
    } else {
        None
    };
    let usage_held = |n: &NodeRow| accounts.as_ref().is_some_and(|pa| pa.pick(n).is_none());
    let free = |c: &&(NodeRow, i64)| has_slot(c) && !disk_held(&c.0) && !usage_held(&c.0);
    let chosen = match pinned {
        Some(node_id) => candidates
            .iter()
            .find(|(n, _)| n.id == node_id)
            .copied()
            .filter(free),
        None => {
            // A node where the project's primary account can be used beats one where only its
            // fallback can (the owner's choice of account comes before where the work runs; for
            // Personal that is a node with usage left), then a node that already has the project
            // beats one that would have to clone it (minutes, and a second copy of the code),
            // then the agent's own node, then the least busy.
            let preferred = agent.preferred_node.as_deref();
            let mut ok: Vec<&(NodeRow, i64)> = candidates.iter().copied().filter(free).collect();
            ok.sort_by_key(|(n, load)| {
                (
                    accounts.as_ref().is_some_and(|pa| !pa.primary.usable_on(n)),
                    !n.has_project(&task.project),
                    Some(n.id.as_str()) != preferred,
                    *load,
                )
            });
            ok.first().copied()
        }
    };
    let Some((node, _)) = chosen else {
        let waiting_for = pinned
            .and_then(|id| nodes.iter().find(|(n, _)| n.id == id))
            .map(|(n, _)| n.name.clone())
            .unwrap_or_else(|| {
                candidates
                    .iter()
                    .map(|(n, _)| n.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            });
        // Say so when it is the disk that holds it: the owner can do something about that, and
        // "at capacity" would send them looking at the wrong thing.
        let held_for_disk: Vec<&NodeRow> = candidates
            .iter()
            .filter(|(n, _)| pinned.is_none_or(|id| n.id == id))
            .map(|(n, _)| n)
            .filter(|n| n.online && disk_held(n))
            .collect();
        let held_for_usage: Vec<&NodeRow> = candidates
            .iter()
            .filter(|(n, _)| pinned.is_none_or(|id| n.id == id))
            .map(|(n, _)| n)
            .filter(|n| n.online && usage_held(n))
            .collect();
        // The usage limit is the reason only when every node that could take it is out of usage;
        // otherwise the task may well start sooner on one that is only busy.
        let online = candidates
            .iter()
            .filter(|(n, _)| pinned.is_none_or(|id| n.id == id) && n.online)
            .count();
        let note = if !held_for_usage.is_empty()
            && held_for_usage.len() == online
            && held_for_disk.is_empty()
        {
            match accounts.as_ref().filter(|pa| !pa.is_personal_only()) {
                // A project with accounts of its own waits for one of them.
                Some(pa) => format!(
                    "⏳ Queued: waits for {}. It starts once one of them can be used.",
                    esc(&pa.waiting_text(o).await)
                ),
                None => {
                    let names = held_for_usage
                        .iter()
                        .map(|n| n.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!(
                        "⏳ Queued: {} reached its Claude usage limit. It starts once the limit resets.",
                        esc(&names)
                    )
                }
            }
        } else if held_for_disk.is_empty() {
            format!(
                "⏳ Queued: waiting for {} (offline or at capacity).",
                esc(&waiting_for)
            )
        } else {
            let names = held_for_disk
                .iter()
                .map(|n| match crate::disk::least_free(n) {
                    Some(free) => format!("{} ({} free)", n.name, crate::disk::bytes(free)),
                    None => n.name.clone(),
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "⏳ Queued: {} almost out of disk space. It starts once space is freed.",
                esc(&names)
            )
        };
        return queue(o, task, &holder, prompt.as_deref(), origin, Some(note)).await;
    };
    // The account this run signs in with, decided now (see `accounts`): the primary when usable
    // on this node, else the fallback. Read before the claim, so a token the vault cannot open
    // fails the dispatch rather than a claimed run.
    let picked = accounts.as_ref().and_then(|pa| pa.pick(node).cloned());
    let run_account = match &picked {
        Some(a) => a.run_account(o)?,
        None => None,
    };

    let run_id = crate::web::random_token()[..12].to_owned();
    let planning = plan_first(task, resume.as_deref());
    let new_status = if planning {
        status::PLANNING
    } else {
        status::RUNNING
    };
    // Claim the run before building it (which takes the queued follow-ups) and sending it: from
    // here on the task counts as running (capacity, busy agent, message delivery), and only
    // events of this run may change it. Only one claim can win while the task is not running,
    // and none once the agent or the node is gone: the share locks wait for an agent removal or
    // a node revoke in progress, which end or refuse running tasks under their own locks.
    // A run in plan mode opens a planning round, which only the owner's approval closes.
    //
    // `agent_id` is set here too, not earlier: a task handed a free sibling or a newly grown
    // agent only truly changes hands if this claim wins, and from then on its topic, brief and
    // session all belong to that agent.
    let claimed = sqlx::query(
        "update tasks set node_id = $2, run_id = $3, running = true, dispatched_at = now(), status = $4, agent_id = $5, updated_at = now(),
                          plan_approved = plan_approved and not $6, archived_at = null
         where id = $1 and not running
           and exists (select 1 from agents where id = $5 for share)
           and exists (select 1 from nodes where id = $2 for share)",
    )
    .bind(&task.id)
    .bind(&node.id)
    .bind(&run_id)
    .bind(new_status)
    .bind(&agent.id)
    .bind(planning)
    .execute(&o.db)
    .await?
    .rows_affected()
        == 1;
    if !claimed {
        let (running, agent_exists): (bool, bool) = sqlx::query_as(
            "select running, exists(select 1 from agents where id = $2) from tasks where id = $1",
        )
        .bind(&task.id)
        .bind(&agent.id)
        .fetch_one(&o.db)
        .await?;
        if running || !agent_exists {
            return Ok(Dispatched::Lost);
        }
        // The chosen node was revoked a moment ago: wait (keeping the message) for the next
        // chance, which the revoke itself triggers.
        return queue(
            o,
            task,
            &holder,
            prompt.as_deref(),
            origin,
            Some("⏳ Queued: the chosen node just left the fleet.".into()),
        )
        .await;
    }
    // The node may have had room only by closing sessions that wait idle (see `node_load`). A
    // failure here costs a slot for a while, never the run.
    if let Err(e) = make_room(o, node, &task.id).await {
        tracing::warn!("freeing a slot on {} failed: {e:#}", node.name);
    }
    // The run is now this task's; remember it as history. A run row outlives the task's
    // `run_id`, which only ever holds the current one, so the owner can look back at the
    // sessions of a task or a project. This is deliberately after the claim: a lost claim is
    // not a session that happened.
    sqlx::query(
        "insert into runs (run_id, task_id, project, agent_id, node_id) values ($1, $2, $3, $4, $5)
         on conflict (run_id) do nothing",
    )
    .bind(&run_id)
    .bind(&task.id)
    .bind(&task.project)
    .bind(&agent.id)
    .bind(&node.id)
    .execute(&o.db)
    .await?;
    // Which account it signs in with, and a switch from the previous run's (audited, silent).
    if let (Some(a), Some(pa)) = (&picked, &accounts)
        && let Err(e) = crate::accounts::record_run(o, task, &run_id, a, pa).await
    {
        tracing::warn!("recording {}'s account failed: {e:#}", task.id);
    }
    // A task given a free sibling or a newly grown agent has changed hands. Two things have to
    // follow the task, or the handover silently loses work:
    //  - the messages waiting for it, which `queue` addressed to the agent it had then. They are
    //    claimed by `to_agent` just below, so without this the owner's follow-up would sit in
    //    the queue for an agent that is no longer on the task.
    //  - the owner's view of it: the topic's intro named the old agent, and nothing else would
    //    ever say otherwise.
    if task.agent_id.as_deref() != Some(agent.id.as_str()) {
        sqlx::query(
            "update messages set to_agent = $2
             where task_id = $1 and from_agent is null and run_id is null",
        )
        .bind(&task.id)
        .bind(&agent.id)
        .execute(&o.db)
        .await?;
        let was: Option<String> = sqlx::query_scalar("select name from agents where id = $1")
            .bind(task.agent_id.as_deref().unwrap_or_default())
            .fetch_optional(&o.db)
            .await?;
        let note = match was {
            Some(was) => format!(
                "🔀 <b>{}</b> is taking this: {} is busy with other work.",
                esc(&agent.name),
                esc(&was)
            ),
            None => format!("🔀 <b>{}</b> is taking this.", esc(&agent.name)),
        };
        o.note(task, "note", &note).await;
    }
    // The run takes the task's waiting messages and the new one. They stay in the queue, tagged
    // with the run, until the node reports it started (then they go); a run that never starts
    // gives them back (`release_run_messages`), so the next one gets them.
    let waited = sqlx::query(
        "update messages set run_id = $3 where task_id = $1 and to_agent = $2 and from_agent is null and run_id is null",
    )
    .bind(&task.id)
    .bind(&agent.id)
    .bind(&run_id)
    .execute(&o.db)
    .await?
    .rows_affected();
    if let Some(p) = &prompt {
        sqlx::query(
            "insert into messages (task_id, to_agent, text, run_id) values ($1, $2, $3, $4)",
        )
        .bind(&task.id)
        .bind(&agent.id)
        .bind(p)
        .bind(&run_id)
        .execute(&o.db)
        .await?;
    }
    // What the brain is given, text by text: the owner's are among them even when several go as
    // one turn (see `secretary::Turn::first`).
    let given: Vec<String> = if task.id == crate::model::BRAIN_TASK {
        sqlx::query_scalar("select text from messages where run_id = $1 order by id")
            .bind(&run_id)
            .fetch_all(&o.db)
            .await?
    } else {
        Vec::new()
    };
    // A resumed session grown past its threshold (`FLEET_COMPACT_AT_TOKENS`) is compacted first:
    // the run starts with `/compact`, and what it was given follows as its next message (see
    // `compact`). A failure to tell only leaves it as large as it was.
    let compact = match resume.as_deref() {
        Some(session) => crate::compact::due(o, task, session)
            .await
            .unwrap_or_else(|e| {
                tracing::warn!("reading {}'s context failed: {e:#}", task.id);
                None
            }),
        None => None,
    };
    let spawn = match build_spawn(o, task, &agent, node, resume, run_id.clone()).await {
        Ok(s) => s,
        Err(e) => {
            // Release the claim (back to the node it had), give the messages back for the next
            // try, and mark the task failed: retrying on every node event would repeat the same
            // failure. A new message to the task tries again.
            sqlx::query(
                "update tasks set running = false, node_id = $3, status = 'failed', updated_at = now(),
                                  finished_at = now()
                  where id = $1 and run_id = $2",
            )
            .bind(&task.id)
            .bind(&run_id)
            .bind(&task.node_id)
            .execute(&o.db)
            .await?;
            // The run never started: it is over, so nothing counts it as still running.
            end_run(o, &run_id, "prepare failed").await;
            release_run_messages(o, &run_id).await?;
            tracing::warn!("preparing a run of {} failed: {e:#}", task.id);
            let reason = format!("{e:#}");
            notice(
                o,
                task,
                origin,
                &format!("⚠️ Could not prepare the agent's run: {}", esc(&reason)),
                Notify::Sound,
                &format!("prepare: {}", stable_reason(&reason)),
            )
            .await;
            return Ok(Dispatched::Waiting);
        }
    };
    let mut spawn = spawn;
    // Only a node on this release is ever given an account (`AccountRow::usable_on`).
    spawn.account = run_account;
    let then = compact.map(|tokens| {
        (
            tokens,
            std::mem::replace(&mut spawn.prompt, crate::compact::command(task).to_owned()),
        )
    });
    // The run's turns, before it can start one: the compaction's, when it starts with one, then
    // that of all its texts.
    let first = if prompt.is_some() && waited == 0 {
        origin.clone()
    } else {
        Origin::Other
    };
    let mut turns = Vec::new();
    if then.is_some() {
        turns.push(crate::secretary::Turn::of(
            Origin::Other,
            crate::compact::command(task),
        ));
    }
    turns.push(crate::secretary::Turn::first(first, &given));
    crate::secretary::run_started(o, &task.id, &run_id, turns);
    let first_text = spawn.prompt.clone();
    o.server
        .send(node.id.parse()?, Body::SpawnAgent(Box::new(spawn)));
    // The run's first message, whole (the brief, and the texts that waited for it), under the
    // task's lock, so the transcript has it before anything the run says.
    o.record_in(&task.id, &first_text).await;
    // A new run takes its first message as one turn (see `working`): the new text alone, or,
    // with texts that waited before it, several at once.
    o.working.message_sent(&task.id, &run_id);
    // Compacting, its first message was `/compact`; what it was given goes right after it, and
    // the node writes it after the prompt (or keeps it for when its clone is ready). Still under
    // the task's lock, so nothing else reaches the run in between.
    if let Some((tokens, text)) = then {
        let text = crate::compact::after(o, task, tokens, &text).await;
        o.server.send(
            node.id.parse()?,
            Body::SendToRun {
                agent_id: agent.id.clone(),
                task_id: task.id.clone(),
                run_id: run_id.clone(),
                text: text.clone(),
            },
        );
        o.record_in(&task.id, &text).await;
        o.working.message_sent(&task.id, &run_id);
        o.note(task, "note", &esc(&crate::compact::page_note(task, tokens)))
            .await;
    }
    if crate::model::is_builtin_task(&task.id) {
        // Who must hear if this run fails on its node: the owner, when their own text is in it,
        // even with other texts that waited before it (the secretary's turn bookkeeping above
        // treats such a turn as nobody's; telling the owner is a different question).
        let tell = if prompt.is_some() {
            origin.clone()
        } else {
            Origin::Other
        };
        tracing::debug!(task = %task.id, run = %run_id, origin = ?tell, "builtin run dispatched");
        o.builtin_runs.lock().unwrap().insert(run_id.clone(), tell);
        // Any start, by a retry or by a new text, counts for the minimum gap between retries.
        if let Some(r) = o.builtin_retry.lock().unwrap().get_mut(&task.id) {
            r.last = Some(std::time::Instant::now());
        }
    }
    Ok(Dispatched::Started)
}

/// New work starts in plan mode so the human approves the plan; follow-ups to a running or
/// approved task continue in auto mode. A task whose plan was never approved resumes in plan
/// mode too: a run lost to a node restart (or an idle close) while it planned must not come
/// back in auto and skip the approval. The fleet's own sessions never plan, and neither does a
/// planner's estimate: it changes nothing, so there is nothing to approve.
fn plan_first(task: &TaskRow, resume: Option<&str>) -> bool {
    !crate::model::is_builtin_task(&task.id)
        && !task.is_estimate()
        // A feature owner's plan is approved once and stays so (see `features`): a fresh session
        // after a lost one, or one woken when it was done, goes on under it, never asking again.
        && (!task.is_feature() || !task.plan_approved)
        && (resume.is_none() || task.status == status::DONE || !task.plan_approved)
}

/// Leaves a task queued (keeping a follow-up message for when it starts) and says why.
async fn queue(
    o: &Orchestrator,
    task: &TaskRow,
    agent_id: &str,
    prompt: Option<&str>,
    origin: &Origin,
    note: Option<String>,
) -> Result<Dispatched> {
    // Nobody works on a queued task, whichever path queued it (a new message, a redelivery).
    o.stop_working(&task.id);
    // Waiting is being worked on again, so an archived task leaves the archive here too. A
    // finished task that has to wait keeps what `plan_first` would have decided for it had it
    // started at once: once `queued`, its status no longer says it was done, so the approval of
    // its last plan is taken back now (the right-hand side reads the status before this update).
    sqlx::query(
        "update tasks set status = 'queued', archived_at = null,
                          plan_approved = plan_approved
                                          and (status <> 'done' or kind is not distinct from 'feature'),
                          updated_at = now()
         where id = $1",
    )
    .bind(&task.id)
    .execute(&o.db)
    .await?;
    if let Some(p) = prompt {
        // Keep the follow-up so it is not lost while the task waits.
        sqlx::query("insert into messages (task_id, to_agent, text) values ($1, $2, $3)")
            .bind(&task.id)
            .bind(agent_id)
            .bind(p)
            .execute(&o.db)
            .await?;
    }
    // Queue notes are progress, not a call for the owner.
    if let Some(note) = note {
        notice(o, task, origin, &note, Notify::Silent, &note).await;
    }
    Ok(Dispatched::Waiting)
}

/// Tells the owner why a task cannot run now. For the fleet's own sessions, which are retried by
/// every text they get (batches, reports) and by `retry_stuck_builtins`, each reason (`key`: the
/// reason without what changes from one attempt to the next) is told once per episode, since
/// the session last produced output; the owner's own message is always told the current reason.
/// Best effort, like every post: a failure here is logged and never fails the delivery whose
/// text is already kept.
pub(crate) async fn notice(
    o: &Orchestrator,
    task: &TaskRow,
    origin: &Origin,
    html: &str,
    notify: Notify,
    key: &str,
) {
    if let Err(e) = try_notice(o, task, origin, html, notify, key).await {
        tracing::warn!("telling the owner about {} failed: {e:#}", task.id);
    }
}

async fn try_notice(
    o: &Orchestrator,
    task: &TaskRow,
    origin: &Origin,
    html: &str,
    notify: Notify,
    key: &str,
) -> Result<()> {
    let builtin = crate::model::is_builtin_task(&task.id);
    if builtin && !matches!(origin, Origin::Owner(_)) {
        let told: bool = sqlx::query_scalar(
            "select exists(select 1 from task_events where task_id = $1 and kind = 'notice' and data = $2
               and id > coalesce((select max(id) from task_events where task_id = $1 and kind in ('out', 'settings')), 0))",
        )
        .bind(&task.id)
        .bind(key)
        .fetch_one(&o.db)
        .await?;
        if told {
            tracing::debug!(task = %task.id, key, "notice already told this episode");
            return Ok(());
        }
    }
    // Recorded as told only once it was: a post that failed is tried again next time.
    if o.post_task_ok(task, html, notify).await && builtin {
        sqlx::query("insert into task_events (task_id, kind, data) values ($1, 'notice', $2)")
            .bind(&task.id)
            .bind(key)
            .execute(&o.db)
            .await?;
    }
    Ok(())
}

/// A reason without what changes from one attempt to the next (paths, ids, numbers), so the
/// same trouble is recognised as the same.
pub(crate) fn stable_reason(reason: &str) -> String {
    reason
        .split_whitespace()
        .map(|w| {
            if w.contains('/') || w.contains('\\') {
                "{path}"
            } else if w.chars().filter(char::is_ascii_digit).count() >= 3 {
                "{n}"
            } else {
                w
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}
/// Every node with the number of its agent slots taken (from our own bookkeeping, which is
/// current even before the node reports back), and the projects it would clone for a task
/// (`NodeRow::clonable`), which is what lets placement ask `NodeRow::can_run`.
///
/// A slot is taken by a live session at work. One that answered and waits for its next message
/// (an agent waiting on a review, on CI, on a colleague) holds a process and nothing else: it is
/// not counted, and a dispatch that needs its place closes it ([`make_room`]), as the node itself
/// would after `FLEET_IDLE_EXIT_MINUTES`. Its next message resumes it.
pub(crate) async fn node_load(o: &Orchestrator) -> Result<Vec<(NodeRow, i64)>> {
    let nodes: Vec<NodeRow> = sqlx::query_as("select * from nodes")
        .fetch_all(&o.db)
        .await?;
    let mut clonable = crate::node_projects::clonable(o).await?;
    let live = live_sessions(o, None).await?;
    let idle = idle_sessions(o, &live).await?;
    let mut out = Vec::with_capacity(nodes.len());
    for mut n in nodes {
        n.clonable = clonable.remove(&n.id).unwrap_or_default();
        let load = live
            .iter()
            .filter(|s| s.node == n.id && !idle.contains_key(&s.task))
            .count() as i64;
        out.push((n, load));
    }
    Ok(out)
}

/// A live session of a task (not the fleet's own), as placement reads it.
#[derive(Debug, Clone, sqlx::FromRow)]
struct Live {
    task: String,
    node: String,
    dispatched: Option<DateTime<Utc>>,
    run: Option<String>,
}

/// The live sessions of tasks, on `node` or on every node. The fleet's own sessions (brain,
/// secretary, retrospective, triage) mostly wait; they take no slot, or a node that hosts them
/// would have fewer for real work, and they are never closed for one.
async fn live_sessions(o: &Orchestrator, node: Option<&str>) -> Result<Vec<Live>> {
    Ok(sqlx::query_as(&format!(
        "select id as task, node_id as node, dispatched_at as dispatched, run_id as run from tasks
              where running and node_id is not null and ($1::text is null or node_id = $1)
                and id <> all($2) and not {}",
        // A joined session of the owner's runs outside the node: no slot, never closed.
        crate::sessions::IS_SESSION_RUN
    ))
    .bind(node)
    .bind(crate::model::BUILTIN_TASKS)
    .fetch_all(&o.db)
    .await?)
}

/// How long a session must have been quiet after its answer to count as idle. Right after a
/// `result` Claude may already be on its next turn (a message that came in mid-turn, which it
/// takes after the answer, or a background job's notice) before it prints a whole line of it;
/// minutes of nothing is a session that waits.
const IDLE_AFTER_SECS: f64 = 300.0;

/// True for a session (`k`, a task) that must not be taken for idle although its last turn
/// ended: its last line in or out is younger than `$2` seconds; its task is planning (closing it
/// would end the task as stopped); or its current run started a background job that has not said
/// it ended (Claude's `task_started`, closed by its `task_notification` or a `task_updated` with
/// a final status). An agent may end its turn while a job runs, and Claude takes its notice as
/// the next turn. Only the task's latest 2 000 lines are looked through for a job.
/// Interpolated into a query, never with anything but this text.
const NOT_IDLE: &str = "(
    k.status = 'planning'
    or (select r.at from task_events r where r.task_id = k.id and r.kind in ('in', 'out')
         order by r.id desc limit 1) > now() - make_interval(secs => $2)
    or exists (
    select 1 from task_events s
     where s.task_id = k.id and s.kind = 'out' and s.at >= k.dispatched_at
       and s.id >= coalesce((select x.id from task_events x where x.task_id = k.id
                              order by x.id desc offset 2000 limit 1), 0)
       and left(s.data, 64) like '{\"type\":\"system\",\"subtype\":\"task!_started\"%' escape '!'
       and not exists (
         select 1 from task_events e
          where e.task_id = k.id and e.kind = 'out' and e.id > s.id
            and (left(e.data, 64) like '{\"type\":\"system\",\"subtype\":\"task!_notification\"%' escape '!'
                 or (left(e.data, 64) like '{\"type\":\"system\",\"subtype\":\"task!_updated\"%' escape '!'
                     and e.data ~ '\"status\":\"(completed|failed|killed|stopped)\"'))
            and strpos(e.data, '\"task_id\":\"' || substring(s.data from '\"task_id\":\"([^\"]+)\"') || '\"') > 0)))";

/// Which of these live sessions are idle: answered, quiet since for [`IDLE_AFTER_SECS`], with
/// nothing sent in since and nothing of theirs running in the background. With when each
/// answered.
async fn idle_sessions(
    o: &Orchestrator,
    live: &[Live],
) -> Result<std::collections::HashMap<String, DateTime<Utc>>> {
    let ids: Vec<String> = live.iter().map(|s| s.task.clone()).collect();
    let turns = crate::stuck::turns(o, &ids).await?;
    let answered: std::collections::HashMap<String, DateTime<Utc>> = live
        .iter()
        .filter_map(
            |s| match crate::stuck::doing(true, s.dispatched, turns.get(&s.task)) {
                crate::stuck::Doing::Idle(Some(at)) => Some((s.task.clone(), at)),
                _ => None,
            },
        )
        .collect();
    if answered.is_empty() {
        return Ok(answered);
    }
    let busy: Vec<String> = sqlx::query_scalar(&format!(
        "select k.id from tasks k where k.id = any($1) and {NOT_IDLE}"
    ))
    .bind(answered.keys().cloned().collect::<Vec<_>>())
    .bind(IDLE_AFTER_SECS)
    .fetch_all(&o.db)
    .await?;
    Ok(answered
        .into_iter()
        .filter(|(id, _)| !busy.contains(id))
        .collect())
}

/// Keeps `node` within its slots now that `task` claimed a run there: idle sessions (see
/// [`node_load`]) are closed, the longest idle first, until the live sessions fit. Returns the
/// tasks whose sessions it closed.
pub(crate) async fn make_room(o: &Orchestrator, node: &NodeRow, task: &str) -> Result<Vec<String>> {
    let live = live_sessions(o, Some(&node.id)).await?;
    let over = live.len() as i64 - i64::from(node.max_agents.max(1));
    if over <= 0 {
        return Ok(vec![]);
    }
    close_idle(o, node, &live, task, Some(over as usize)).await
}

/// Closes the idle sessions of a node that is behind this release, so that it can update: it
/// does so only once nothing runs on it, and until it has, it cannot take a session that needs a
/// node level with the orchestrator (a feature owner's, a planner's, triage's). A node on this
/// release or newer closes them itself while an update waits; an older one waits for its idle
/// watchdog. Returns the tasks whose sessions it closed.
pub(crate) async fn hurry_update(o: &Orchestrator, node: &NodeRow) -> Result<Vec<String>> {
    let live = live_sessions(o, Some(&node.id)).await?;
    close_idle(o, node, &live, "", None).await
}

/// Closes up to `limit` (every one, with `None`) of the idle sessions among `live` on `node`,
/// the longest idle first, never `except`'s. Closing one is what the node's idle watchdog does:
/// its input is closed, it exits having lost nothing, and its next message resumes it.
///
/// Each is checked again under its task's lock, taken only if free (`try_lock`: the caller may
/// hold another task's lock and an agent's, and the order is task, then agent), so a message
/// being delivered to it is never cut off: the stop goes out first, the delivery then finds the
/// session gone (`Undelivered`) and resumes it. The stop names the run checked, so a run started
/// since is never the one closed.
async fn close_idle(
    o: &Orchestrator,
    node: &NodeRow,
    live: &[Live],
    except: &str,
    limit: Option<usize>,
) -> Result<Vec<String>> {
    let mut idle: Vec<(String, DateTime<Utc>)> = idle_sessions(o, live)
        .await?
        .into_iter()
        .filter(|(id, _)| id != except)
        .collect();
    idle.sort_by_key(|(_, at)| *at);
    let mut closed = vec![];
    for (id, _) in idle {
        if limit.is_some_and(|n| closed.len() >= n) {
            break;
        }
        let Some(seen) = live.iter().find(|s| s.task == id) else {
            continue;
        };
        let lock = o.task_lock(&id);
        let Ok(_held) = lock.try_lock() else {
            continue;
        };
        let Some(t) = o.task(&id).await? else {
            continue;
        };
        let same_run = t.running && t.run_id == seen.run && t.node_id.as_deref() == Some(&node.id);
        if !same_run
            || !idle_sessions(o, std::slice::from_ref(seen))
                .await?
                .contains_key(&id)
        {
            continue;
        }
        tracing::info!(task = %id, node = %node.name, "closing an idle session to free its slot");
        // One that cannot be told keeps its slot a while longer; the others are still closed.
        match stop_run(o, &t, true) {
            Ok(()) => closed.push(id),
            Err(e) => tracing::warn!("closing the idle session of {id} failed: {e:#}"),
        }
    }
    Ok(closed)
}

/// Marks a run that never started (it could not be prepared, or the node could not start it)
/// as ended, so nothing counts it as running. Best effort: a failure is logged.
pub(crate) async fn end_run(o: &Orchestrator, run_id: &str, why: &str) {
    if let Err(e) = sqlx::query(
        "update runs set status = 'ended', ended_at = now(), outcome = $2
          where run_id = $1 and ended_at is null",
    )
    .bind(run_id)
    .bind(why)
    .execute(&o.db)
    .await
    {
        tracing::warn!(run = %run_id, "closing a run that never started failed: {e:#}");
    }
}

/// Gives the messages a run took back to its task's queue: for a run that ended without ever
/// starting (once it starts they are gone already, so this is harmless for any ended run).
///
/// Returns how many were given back.
pub(crate) async fn release_run_messages(o: &Orchestrator, run_id: &str) -> Result<u64> {
    Ok(
        sqlx::query("update messages set run_id = null where run_id = $1")
            .bind(run_id)
            .execute(&o.db)
            .await?
            .rows_affected(),
    )
}

/// The run started: the messages it took are delivered.
pub(crate) async fn run_started(o: &Orchestrator, run_id: &str) -> Result<()> {
    sqlx::query("delete from messages where run_id = $1")
        .bind(run_id)
        .execute(&o.db)
        .await?;
    Ok(())
}

/// What a node is told to start for a run of `task` by `agent`: the session's arguments, prompt,
/// secrets and kit. `pub(crate)` so the end-to-end test can show the seals hold for any pairing
/// of task and agent, not only the ones the fleet makes.
pub(crate) async fn build_spawn(
    o: &Orchestrator,
    task: &TaskRow,
    agent: &AgentRow,
    node: &NodeRow,
    resume: Option<String>,
    run_id: String,
) -> Result<SpawnAgent> {
    let is_brain = task.id == BRAIN_TASK;
    // By the agent, not the task: whatever task the secretary's agent were ever given, its
    // restrictions come with it. The retrospective is held the same way, for the same reason —
    // it reads a whole day of other people's and other agents' words.
    let is_secretary = agent.id == SECRETARY_AGENT;
    let is_retro = agent.id == RETRO_AGENT;
    let is_reader = is_secretary || is_retro;
    // A planner reads a ticket (third-party text) and the project's code, and only estimates.
    // Sealed by the task and by the agent alike, so neither a planner given some other task nor
    // an estimate task given some other agent ever runs unsealed (fail closed).
    let is_planner = task.is_estimate() || agent.role == crate::model::PLANNER_ROLE;
    // Triage reads every agent's requests (and through them, third parties' words): held as the
    // secretary is, by its task and its agent alike (fail closed).
    let is_triage = task.id == crate::model::TRIAGE_TASK
        || agent.id == crate::model::TRIAGE_AGENT
        || agent.role == crate::model::TRIAGE_ROLE;
    let sealed = is_reader || is_planner || is_triage;
    if is_triage {
        // An older node knows nothing of its role: it would give it the worker's skill.
        ensure!(
            fleet_proto::node_is_current(&node.app_version),
            "triage needs a node on this release; {} runs {}",
            node.name,
            node.app_version
        );
    }
    if is_planner {
        // An older node knows nothing of the seal: it would give the session the worker's skill
        // and write its auto memory into the project's shared folder. Placement keeps planners
        // off such nodes; this holds even if something else did not.
        ensure!(
            fleet_proto::node_is_current(&node.app_version),
            "a planner's session needs a node on this release; {} runs {}",
            node.name,
            node.app_version
        );
    }
    // They read third parties' messages all day: no secrets at all, so a message that talks one
    // of them into something has nothing to leak.
    let secret_files = if sealed {
        vec![]
    } else {
        secret_files(o, &task.project).await?
    };
    let names: Vec<String> = secret_files
        .iter()
        .map(|f| format!("{}.env", f.name))
        .collect();
    let system = if is_brain {
        prompts::brain_system_prompt(o.memory.is_some())
    } else if is_secretary {
        prompts::secretary_system_prompt(o.memory.is_some())
    } else if is_retro {
        prompts::retro_system_prompt(o.memory.is_some())
    } else if is_planner {
        prompts::planner_system_prompt(o.memory.is_some())
    } else if is_triage {
        prompts::triage_system_prompt(o.memory.is_some())
    } else {
        prompts::agent_system_prompt(agent, task, &names, o.memory.is_some())
    };
    // The owner's standing rules (`agent_rules`): every agent's session gets its project's and
    // the fleet-wide ones, the brain's every one (it writes the briefs). Not the sealed sessions,
    // which follow their own instructions only. Read at every start and resume, so a session
    // closed while idle comes back with the rules as they are now.
    let system = if sealed {
        system
    } else {
        let scope = if is_brain {
            crate::agent_rules::Scope::All
        } else {
            crate::agent_rules::Scope::Project(&task.project)
        };
        system + crate::agent_rules::instructions(o, scope).await?.as_str()
    };
    let plan_first = plan_first(task, resume.as_deref());
    // What this run took: follow-ups that waited for it, then the new message, in order.
    let texts: Vec<String> =
        sqlx::query_scalar("select text from messages where run_id = $1 order by id")
            .bind(&run_id)
            .fetch_all(&o.db)
            .await?;
    // A fresh session (nothing to resume: a new task, or its old session's node is gone) knows
    // nothing yet, so it starts with the task's brief, then the messages. The brain has no brief
    // beyond its system prompt. A resumed session already has it; it only gets the brief when
    // there is nothing else to say (a queued task starting). The secretary has no brief at all.
    let fresh = resume.is_none() && !is_brain;
    // A planner's brief asks for an estimate; a review of that estimate arriving in a fresh
    // session (the old one was gone) is whole in itself, and must not come under a brief that
    // asks for something else.
    let review = is_planner
        && texts
            .iter()
            .any(|t| t.starts_with(crate::planner::REVIEW_PREFIX));
    let mut parts = Vec::new();
    // A session that only ever reads what it is handed (the secretary, the retrospective,
    // triage) has no brief to start from: its first text is its first turn.
    if (fresh || texts.is_empty()) && !is_reader && !is_triage && !review {
        parts.push(prompts::task_prompt(task));
    }
    // The secretary's queued texts (batches, notes) could pile up while it cannot run: its first
    // turn keeps the newest that fit and says what was left out.
    let texts = if is_secretary {
        newest_within(texts, SECRETARY_FIRST_TURN_BYTES)
    } else {
        texts
    };
    parts.extend(texts);
    let first = parts.join("\n\n");
    // The owner's kit: its enabled MCP servers, and with the node's `--strict-mcp-config` nothing
    // else, are what a worker's session gets. Not the brain: its tools are the fleet's own, and
    // an MCP server that can write (Jira, Slack) would go around the approvals its changes wait
    // for. Not the secretary, the retrospective or a planner: they read other people's words
    // all day and stay as narrow as they are. And only to a node level with this build, which
    // writes the config as a per-run secret and removes it when the run ends; an older node
    // would keep it.
    // With them, the rules of the servers the owner allows without asking (`kit::set_allowed`).
    let (extra_mcp_servers, kit_allowed) =
        if sealed || is_brain || !fleet_proto::node_is_current(&node.app_version) {
            (None, vec![])
        } else {
            crate::kit::agent_servers(o).await
        };
    // The secretary runs on its own cheap model, whatever the node's command sets (the last
    // `--model` wins), with only Bash (and Skill, to load its skill) among Claude's tools, no
    // settings files and no MCP servers but the fleet's, in `dontAsk` mode with only
    // `fleet agent` pre-approved: anything else is refused without asking anyone, so
    // third-party text can never get it to run other commands (checked against the real CLI;
    // see `docs/plan.md`). It runs in an empty directory of its own (the node sees its role).
    //
    // A planner is held the same way, with Read, Grep and Glob besides, in the project's
    // checkout: reading needs no permission there, and anything else is refused. Nothing that
    // reads is pre-approved by name (a bare `Read` rule reaches `~/.ssh`), and no git command is
    // either: `git log --output` writes a file and `git grep -O` runs one.
    let (permission_mode, model, extra_args) = if sealed {
        refuse_widening(&node.claude_command.0)?;
        let (model, tools, effort) = if is_planner {
            (
                &o.cfg.planner.model,
                "Read,Grep,Glob,Bash,Skill",
                o.cfg.planner.effort.clone(),
            )
        } else if is_retro {
            (
                &o.cfg.retro.model,
                "Bash,Skill",
                Some(o.cfg.retro.effort.clone()),
            )
        } else if is_triage {
            (
                &o.cfg.triage.model,
                "Bash,Skill",
                Some(o.cfg.triage.effort.clone()),
            )
        } else {
            (&o.cfg.secretary.model, "Bash,Skill", None)
        };
        let mut args = [
            "--model",
            model,
            "--tools",
            tools,
            "--allowedTools",
            "Bash(fleet agent:*)",
            "--strict-mcp-config",
            "--setting-sources",
            "",
        ]
        .map(str::to_owned)
        .to_vec();
        // The retrospective is one careful run a day, so it is worth the effort the owner set;
        // a planner's is its own setting. Left out when the node's command sets `--effort`
        // (which of two Claude takes cannot be relied on), as for a worker.
        if let Some(e) = effort.filter(|_| !sets_flag(&node.claude_command.0, "--effort")) {
            args.extend(["--effort".to_owned(), e]);
        }
        ("dontAsk".to_owned(), None, args)
    } else {
        // The task's own model and effort, else its agent's, else the fleet's model. The model
        // goes as `model`, which the node leaves out when its own command sets `--model`;
        // effort is left out here when the node's command sets `--effort` (which of two
        // `--effort`s Claude takes cannot be relied on).
        let (model, effort) = crate::model::resolve_model_effort(task, agent, &o.cfg.model);
        let mut extra = match effort {
            Some(e) if !sets_flag(&node.claude_command.0, "--effort") => {
                vec!["--effort".to_owned(), e]
            }
            _ => vec![],
        };
        // The fleet's own commands are allowed as they are: what each may do is the
        // orchestrator's to decide (`tools::handle`), not Claude Code's auto-mode classifier,
        // which refused an agent's `fleet agent jira create` as an unwanted action (BIOINS-5850,
        // 2026-12-03) and left the owner carrying the ticket by hand. One rule per command, and
        // never `attach`, the one that reads a local file of the agent's choosing: it stays with
        // the classifier, as a command the node adds later does until it is listed here
        // (`fleet_proto::ALLOWED_AS_THEY_ARE`). So are the tools of the kit's servers the
        // owner allows (`mcp__<server>`: every tool of one server), whose calls otherwise reached
        // the owner as permission prompts all day. One `--allowedTools` taking them all as its
        // values (a list, checked with the real CLI); what the node adds after the fleet's
        // arguments (`--settings <file>`) starts with a flag, which ends the list.
        extra.push("--allowedTools".to_owned());
        extra.extend(
            fleet_proto::ALLOWED_AS_THEY_ARE
                .iter()
                .map(|c| format!("Bash(fleet agent {c}:*)")),
        );
        extra.extend(kit_allowed);
        let mode = if plan_first { "plan" } else { "auto" };
        (mode.to_owned(), Some(model), extra)
    };
    // A task one of the owner's own sessions handed over resumes in that session's folder (see
    // `sessions`): only the run that resumes that session, once, inside the project's checkout;
    // only on a node that reads the field, and never for the sealed sessions.
    let work_dir = if sealed || !fleet_proto::node_is_current(&node.app_version) {
        None
    } else {
        crate::sessions::work_dir(o, task, node, resume.as_deref(), &run_id).await?
    };
    Ok(SpawnAgent {
        agent_id: agent.id.clone(),
        task_id: task.id.clone(),
        project: task.project.clone(),
        // A planner's role whatever its agent's, so the node gives it the planner's skill and
        // keeps it out of the project's shared auto memory.
        role: if is_brain {
            "orchestrator".into()
        } else if is_planner {
            crate::model::PLANNER_ROLE.into()
        } else if is_triage {
            crate::model::TRIAGE_ROLE.into()
        } else {
            agent.role.clone()
        },
        prompt: first,
        append_system_prompt: Some(system),
        resume_session_id: resume,
        permission_mode,
        // A planner never plans, so nothing ever switches its mode.
        after_plan_mode: if is_planner {
            None
        } else {
            Some("auto".into())
        },
        model,
        extra_args,
        extra_mcp_servers,
        secret_files,
        run_id,
        // Set by the accounts code path (gated on `node_is_current`).
        account: None,
        work_dir,
    })
}
/// Whether a task's sessions need a node on this release: a planner's and triage's, whose seal
/// an older node knows nothing of (it would give them the worker's skill and memory), and a
/// feature owner's, whose commands an older node's CLI does not have.
fn needs_current_node(task: &TaskRow) -> bool {
    task.is_estimate() || task.is_feature() || task.id == crate::model::TRIAGE_TASK
}

/// The online nodes that run `task`'s project and are offered this release (`releases`: an
/// older release that reads the offer; never a hand build), when only a node level with this
/// release may take the task: what it waits for, until they update. A node that is not offered
/// it is not waited for, and its sessions are left alone.
fn behind_nodes<'a>(task: &TaskRow, nodes: &'a [(NodeRow, i64)]) -> Vec<&'a NodeRow> {
    if !needs_current_node(task) {
        return vec![];
    }
    nodes
        .iter()
        .map(|(n, _)| n)
        .filter(|n| {
            n.online
                && n.can_run(&task.project)
                && crate::releases::should_offer(fleet_proto::BUILD_VERSION, &n.app_version)
        })
        .collect()
}

/// Whether a Claude command (after its program) has `flag`, alone or as `flag=value`.
fn sets_flag(command: &[String], flag: &str) -> bool {
    command
        .iter()
        .skip(1)
        .any(|a| a == flag || a.starts_with(&format!("{flag}=")))
}

/// About the most (in bytes) of the secretary's waiting texts its first turn takes.
const SECRETARY_FIRST_TURN_BYTES: usize = 60_000;

/// The secretary's waiting texts, as its first turn takes them: every text from the owner, the
/// brain or the orchestrator, and as many batches, newest first, as fit in `max` bytes with
/// them (the newest batch always, whole: `flush` bounds a batch's size). Older batches that do
/// not fit are left out, with a note saying how many; nothing is cut in the middle.
fn newest_within(texts: Vec<String>, max: usize) -> Vec<String> {
    let batch = |t: &str| t.starts_with(crate::secretary::BATCH_PREFIX);
    let mut used: usize = texts.iter().filter(|t| !batch(t)).map(String::len).sum();
    let mut keep = vec![true; texts.len()];
    let mut newest = true;
    for (i, t) in texts.iter().enumerate().rev().filter(|(_, t)| batch(t)) {
        if newest || used + t.len() <= max {
            used += t.len();
        } else {
            keep[i] = false;
        }
        newest = false;
    }
    let dropped = keep.iter().filter(|k| !**k).count();
    let mut out: Vec<String> = texts
        .into_iter()
        .zip(keep)
        .filter_map(|(t, k)| k.then_some(t))
        .collect();
    if dropped > 0 {
        out.insert(
            0,
            format!(
                "[{dropped} earlier batches were left out (too much at once). Read what you missed with `fleet agent feed read --hours N`.]"
            ),
        );
    }
    out
}
/// Flags in a node's Claude command that would widen what a sealed session (the secretary, the
/// retrospective, a planner) may do. Such a session is refused on that node rather than run with
/// them (the owner set them for their own agents).
pub(crate) fn refuse_widening(command: &[String]) -> Result<()> {
    if let Some(flag) = fleet_proto::widening_flag(command) {
        bail!(
            "the node's Claude command has {flag}, which would widen what a sealed session (the secretary, the retrospective, a planner) may do; run it on a node without it"
        );
    }
    Ok(())
}

/// The project's bound secret folders as `.env` files.
pub async fn secret_files(o: &Orchestrator, project: &str) -> Result<Vec<SecretFile>> {
    let rows: Vec<(String, String, Vec<u8>)> = sqlx::query_as(
        "select f.name, i.key, i.value from project_secrets ps
         join secret_folders f on f.id = ps.folder_id
         join secret_items i on i.folder_id = f.id
         where ps.project = $1 order by f.name, i.key",
    )
    .bind(project)
    .fetch_all(&o.db)
    .await?;
    let mut files: Vec<SecretFile> = Vec::new();
    for (folder, key, value) in rows {
        let value = o.vault.decrypt(&value)?;
        let name = slugify(&folder).replace('-', "_");
        let line = format!("{key}={}\n", env_quote(&value));
        match files.iter_mut().find(|f| f.name == name) {
            Some(f) => f.content.push_str(&line),
            None => files.push(SecretFile {
                name,
                content: line,
            }),
        }
    }
    Ok(files)
}

/// Removes the values of the project's secret folders from agent-written text before it goes
/// anywhere else (Telegram, the brain), with the same rules the node applies to transcripts.
pub async fn redact_project_secrets(o: &Orchestrator, project: &str, text: &str) -> Result<String> {
    let values = project_secret_values(o, project).await?;
    let mut out = text.to_owned();
    fleet_proto::redact::redact_secrets(&mut out, &values);
    Ok(out)
}

/// The tool argument fields that carry an agent's free text, which is passed on to people and
/// other agents. Everything else (ids, slugs, names, pages, channels, banks) is left exactly as
/// given: a secret that happens to equal a project slug must not break the call.
const FREE_TEXT_FIELDS: &[&str] = &[
    "text",
    "summary",
    "question",
    "options",
    "message",
    "brief",
    "title",
    "items",
    "content",
    "context",
    "note",
    "description",
    "source",
    "query",
    "ticket",
];

/// A copy of `v` to show people, with the project's secret values taken out of every string.
/// Only for display: the original is what the agent gets back.
pub async fn redact_display(o: &Orchestrator, project: &str, v: &Value) -> Result<Value> {
    fn all(v: &mut Value, values: &[String]) {
        match v {
            Value::String(s) => fleet_proto::redact::redact_secrets(s, values),
            Value::Array(a) => a.iter_mut().for_each(|x| all(x, values)),
            Value::Object(m) => m.values_mut().for_each(|x| all(x, values)),
            _ => {}
        }
    }
    let mut copy = v.clone();
    all(&mut copy, &project_secret_values(o, project).await?);
    Ok(copy)
}

/// [`redact_project_secrets`] over the free-text fields of an agent's tool arguments.
pub async fn redact_project_json(o: &Orchestrator, project: &str, v: &mut Value) -> Result<()> {
    let values = project_secret_values(o, project).await?;
    if !values.is_empty() {
        redact_free_text(v, &values);
    }
    Ok(())
}

/// [`redact_project_json`] with the given values (a joined session's: every vault value).
pub(crate) fn redact_json_with(v: &mut Value, values: &[String]) {
    if !values.is_empty() {
        redact_free_text(v, values);
    }
}

/// Redacts every string under a [`FREE_TEXT_FIELDS`] key, at any depth (a proposal's `params`
/// included); strings one by one, so the JSON stays intact whatever the values are.
fn redact_free_text(v: &mut Value, values: &[String]) {
    fn all(v: &mut Value, values: &[String]) {
        match v {
            Value::String(s) => fleet_proto::redact::redact_secrets(s, values),
            Value::Array(a) => a.iter_mut().for_each(|x| all(x, values)),
            Value::Object(m) => m.values_mut().for_each(|x| all(x, values)),
            _ => {}
        }
    }
    match v {
        Value::Object(m) => {
            for (k, x) in m.iter_mut() {
                if FREE_TEXT_FIELDS.contains(&k.as_str()) {
                    all(x, values);
                } else {
                    redact_free_text(x, values);
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| redact_free_text(x, values)),
        _ => {}
    }
}

/// The decrypted values of the project's bound secret folders, and its Claude accounts' tokens
/// or keys (see `accounts`): what an agent writes loses all of them.
pub(crate) async fn project_secret_values(o: &Orchestrator, project: &str) -> Result<Vec<String>> {
    let encrypted: Vec<Vec<u8>> = sqlx::query_scalar(
        "select i.value from project_secrets ps join secret_items i on i.folder_id = ps.folder_id where ps.project = $1
         union all
         select a.secret from claude_accounts a join projects p
           on a.id = p.claude_account or a.id = p.claude_fallback
          where p.slug = $1 and a.secret is not null",
    )
    .bind(project)
    .fetch_all(&o.db)
    .await?;
    encrypted.iter().map(|e| o.vault.decrypt(e)).collect()
}

/// Delivers text to a task's agent: into its session if a run is assigned (queued in the link
/// while the node is offline), or by resuming the session.
///
/// Runs under the task's lock and reads the task afresh: two deliveries at once (say, two task
/// reports for an idle brain) must start one run, not two, and the second message must go to
/// the run the first one started. The lock also keeps that run's spawn ahead of the message on
/// the link, so the node never sees a message for a run it does not have yet.
pub async fn deliver(o: &Arc<Orchestrator>, task: &TaskRow, text: String) -> Result<Delivered> {
    deliver_as(o, task, text, Origin::Other).await
}

/// Where a text handed to a task comes from: the owner's own words are always told why they
/// cannot be delivered now, and the secretary counts the owner's turns (see
/// `secretary::Turns`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// The owner wrote it (the text is what they wrote).
    Owner(String),
    /// The brain's note for the secretary.
    Note,
    /// A batch of third parties' messages.
    Batch,
    /// The daily digest request.
    Digest,
    /// Anything else, or several texts at once.
    Other,
}

/// Deletes the topic of a task that is over and has been quiet for a while, so the forum does
/// not fill up with finished work. Run from housekeeping.
///
/// Only a task's own topic, ever: the standing topics (Inbox, Rules, agent-communication), a
/// project's "needs you" topic and the feed channels' topics belong to no task, so this query
/// cannot reach them, and the fleet's own sessions are skipped explicitly. A task still waiting
/// on the owner keeps its topic too, and `topic_id` is cleared only when Telegram confirms, so
/// nothing is forgotten that still exists.
pub async fn prune_topics(o: &Orchestrator) -> Result<()> {
    let after = o.cfg.delete_topics_after_minutes;
    if after <= 0 {
        return Ok(());
    }
    if deletes_blocked(o).await {
        return Ok(());
    }
    let stale: Vec<(String, i64)> = sqlx::query_as(
        "select id, topic_id from tasks
         where topic_id is not null and not running
           and status in ('done', 'stopped', 'failed')
           and updated_at < now() - make_interval(mins => $1::int)
           and not exists (select 1 from human_items
                           where task_id = tasks.id and state = 'open' and blocking)
         order by updated_at
         limit 20",
    )
    .bind(after as i32)
    .fetch_all(&o.db)
    .await?;
    for (id, topic) in stale {
        if crate::model::is_builtin_task(&id) {
            continue;
        }
        match o.chat.delete_topic(topic).await {
            Ok(crate::chat::Deleted::Gone) => {
                sqlx::query("update tasks set topic_id = null where id = $1 and topic_id = $2")
                    .bind(&id)
                    .bind(topic)
                    .execute(&o.db)
                    .await?;
                o.audit(
                    "orchestrator",
                    "topic.delete",
                    serde_json::json!({"task": id, "topic": topic}),
                )
                .await;
            }
            // The owner has to grant the right; asking again every five minutes would only
            // fill the log, so this stands down for a day and says so once.
            Ok(crate::chat::Deleted::NotAllowed) => {
                block_deletes(o).await;
                return Ok(());
            }
            Err(e) => tracing::warn!("deleting {id}'s topic failed: {e:#}"),
        }
    }
    Ok(())
}

/// Key under which "the bot may not delete topics" is remembered, with the time it may be worth
/// trying again.
const DELETE_BLOCKED_KEY: &str = "topic_delete_blocked_until";

async fn deletes_blocked(o: &Orchestrator) -> bool {
    let until = o
        .kv_get(DELETE_BLOCKED_KEY)
        .await
        .ok()
        .flatten()
        .and_then(|v| v.as_str().and_then(|s| s.parse::<DateTime<Utc>>().ok()));
    until.is_some_and(|u| u > Utc::now())
}

/// Stops trying for a day and tells the owner once what to change. Theirs to fix: a bot cannot
/// give itself an admin right.
async fn block_deletes(o: &Orchestrator) {
    let _ = o
        .kv_set(
            DELETE_BLOCKED_KEY,
            serde_json::json!((Utc::now() + chrono::Duration::hours(24)).to_rfc3339()),
        )
        .await;
    tracing::warn!("cannot delete finished tasks' topics: the bot lacks the right");
    o.chat
        .send(
            From::Orchestrator,
            None,
            "🧹 I cannot tidy up finished tasks' topics: I need the <b>Delete messages</b> admin \
             right in this group (alongside Manage topics). Give it to me and I will clear them \
             as they go quiet, or set <code>FLEET_TOPIC_DELETE_AFTER_MINUTES=0</code> to leave \
             every topic alone. I will not ask again today.",
            vec![],
            None,
            Notify::Silent,
        )
        .await
        .ok();
}

/// [`deliver`], saying where the text comes from.
pub async fn deliver_as(
    o: &Arc<Orchestrator>,
    task: &TaskRow,
    text: String,
    origin: Origin,
) -> Result<Delivered> {
    let lock = o.task_lock(&task.id);
    let _held = lock.lock().await;
    let task = o.task(&task.id).await?.context("task vanished")?;
    deliver_locked(o, task, text, origin).await
}

/// [`deliver_as`] for a caller that already holds the task's lock and has just read `task`
/// under it — so what it decided from that copy still holds when the text goes out.
async fn deliver_locked(
    o: &Arc<Orchestrator>,
    task: TaskRow,
    text: String,
    origin: Origin,
) -> Result<Delivered> {
    // A task one of the owner's own sessions left holding has no agent (see `sessions`): what is
    // sent to it waits in its queue for the session to come back (`dispatch_locked` queues it).
    let agent_id = match task.agent_id.clone() {
        Some(a) => a,
        None if crate::sessions::waits_for_owner(o, &task).await? => String::new(),
        None => bail!("task {} has no agent", task.id),
    };
    // A joined session's run takes each text into its inbox, framed for it: the owner's own words
    // marked as theirs, anything else quoted as data (see `sessions::frame`).
    let to_session = crate::sessions::is_session_agent(&agent_id);
    let from_owner = matches!(origin, Origin::Owner(_));
    // Only the owner's own words may settle the owner's question (the orchestrator's follow-up
    // adds the note itself, in `send_to_task`): another agent's message, a wakeup or a feed
    // event is never a reason to close it.
    let text = if matches!(origin, Origin::Owner(_)) {
        with_open_questions(o, &task, text).await
    } else {
        text
    };
    // A finished task this text reopens: its agent is told to finish it again, or it is left
    // open on the owner's board after a turn that only posted (F-2516). Only a task that is done,
    // so a text handed back and delivered again, to a task running by then, never carries it
    // twice; and not one that finishes otherwise: the fleet's own sessions, a planner's estimate
    // (resumed for its review) and a workflow (done between its runs, each ending with
    // `workflow-finish`).
    let reopens = task.status == status::DONE
        && !crate::model::is_builtin_task(&task.id)
        && !task.is_estimate()
        && !text.contains(REOPENED_NOTE)
        && !sqlx::query_scalar::<_, bool>(
            "select exists(select 1 from workflows where task_id = $1)",
        )
        .bind(&task.id)
        .fetch_one(&o.db)
        .await?;
    let text = if reopens {
        format!(
            "{text}\n\n({REOPENED_NOTE}: once this is done, `fleet agent complete` again with \
             what it changed.)"
        )
    } else {
        text
    };
    let send = |task: &TaskRow, text: String| -> Result<bool> {
        let (true, Some(node), Some(run_id)) = (task.running, &task.node_id, &task.run_id) else {
            return Ok(false);
        };
        let turn = crate::secretary::Turn::of(origin.clone(), &text);
        let text = if to_session {
            crate::sessions::frame(&text, from_owner)
        } else {
            text
        };
        let to = node.parse()?;
        // Before it goes, so the turn it starts finds it (see `secretary::Turns`).
        crate::secretary::turn_sent(o, &task.id, run_id, turn);
        // Addressed to this run: if it is gone by the time this arrives, the node hands the
        // text back (`Undelivered` with this run id) and it is redelivered by resuming.
        o.server.send(
            to,
            Body::SendToRun {
                agent_id: agent_id.clone(),
                task_id: task.id.clone(),
                run_id: run_id.clone(),
                text,
            },
        );
        // One more message the run will answer with a turn of its own (see working); recorded
        // under the task's lock, so in the order the run receives them.
        o.working.message_sent(&task.id, run_id);
        // The owner's text sent into a run of the fleet's own sessions that has not started yet
        // (a retry in flight): if that run fails on its node, the owner must hear why.
        if crate::model::is_builtin_task(&task.id)
            && matches!(origin, Origin::Owner(_))
            && let Some(tell) = o.builtin_runs.lock().unwrap().get_mut(run_id)
        {
            *tell = origin.clone();
        }
        Ok(true)
    };
    // A live session grown past `FLEET_COMPACT_AT_TOKENS`, idle between turns, is compacted
    // before the text goes: `/compact`, then the text with a note (see `compact`). Never under a
    // turn in progress, which the text joins as it is. Never a joined session's: the owner's own
    // window is theirs to compact. Nor the brain's while a text waits for a turn of its own: the
    // transcript shows it idle until that turn says something.
    let compact = if to_session || !crate::secretary::at_rest(o, &task.id) {
        None
    } else {
        crate::compact::due_live(o, &task)
            .await
            .unwrap_or_else(|e| {
                tracing::warn!("reading {}'s context failed: {e:#}", task.id);
                None
            })
    };
    if let Some(tokens) = compact
        && send(&task, crate::compact::command(&task).to_owned())?
    {
        o.record_in(&task.id, crate::compact::command(&task)).await;
        let text = crate::compact::after(o, &task, tokens, &text).await;
        // The same run, which `send` just reached: it cannot be refused now.
        send(&task, text.clone())?;
        o.record_in(&task.id, &text).await;
        o.note(
            &task,
            "note",
            &esc(&crate::compact::page_note(&task, tokens)),
        )
        .await;
        return Ok(Delivered::ToRun);
    }
    if send(&task, text.clone())? {
        o.record_in(&task.id, &text).await;
        return Ok(Delivered::ToRun);
    }
    match dispatch_locked(
        o,
        &task,
        Some(text.clone()),
        task.session_id.clone(),
        &origin,
    )
    .await?
    {
        Dispatched::Started => Ok(Delivered::ToRun),
        Dispatched::Waiting => Ok(Delivered::Queued),
        // Claimed by something that did not take the lock: hand the text to that run.
        Dispatched::Lost => {
            let task = o.task(&task.id).await?.context("task vanished")?;
            if send(&task, text.clone())? {
                o.record_in(&task.id, &text).await;
                return Ok(Delivered::ToRun);
            }
            // No run took it: the claim was refused because the agent is gone.
            let agent_exists: bool =
                sqlx::query_scalar("select exists(select 1 from agents where id = $1)")
                    .bind(&agent_id)
                    .fetch_one(&o.db)
                    .await?;
            ensure!(
                agent_exists,
                "the agent of task {} was removed; the message was not delivered",
                task.id
            );
            bail!("task {} changed while delivering; try again", task.id)
        }
    }
}

/// How the note on a text that reopens a finished task begins (see [`deliver_locked`]).
pub(crate) const REOPENED_NOTE: &str = "This reopens your finished task";

/// The agent's own questions (`ask`, `--fyi` ones too: the board shows any open item) of this
/// task still waiting on the owner, oldest first.
pub(crate) async fn open_questions(o: &Orchestrator, task_id: &str) -> Result<Vec<i64>> {
    Ok(sqlx::query_scalar(
        "select id from human_items where task_id = $1 and kind = 'ask' and state = 'open' order by id",
    )
    .bind(task_id)
    .fetch_all(&o.db)
    .await?)
}

/// How [`with_open_questions`]'s note begins, so a text that already carries it (handed back by
/// a node and delivered again) is not given a second one.
pub(crate) const OPEN_QUESTION_NOTE: &str = "still open on the human's board. If this settles it";

/// The owner's text, or the orchestrator's follow-up, for a task whose agent still has a question
/// open on the owner's board ends by saying so. The answer often comes that way: the owner tells
/// the orchestrator, which passes it on, or writes in the topic instead of answering the card.
/// The agent gets it, but the question stays on the owner's board as waiting on them until the
/// task ends (F-10 sat in "needs you" after two follow-ups that answered it, 2026-12-01). Only
/// the agent can tell whether this text settles it, so it is told how to close it. Never added to
/// anyone else's words (see `deliver_locked`), and only for an agent whose node has the command.
pub(crate) async fn with_open_questions(o: &Orchestrator, task: &TaskRow, text: String) -> String {
    if crate::model::is_builtin_task(&task.id)
        || task.is_estimate()
        || text.contains(OPEN_QUESTION_NOTE)
    {
        return text;
    }
    if !has_close_question(o, task).await {
        return text;
    }
    let open = match open_questions(o, &task.id).await {
        Ok(open) => open,
        Err(e) => {
            tracing::warn!("reading {}'s open questions failed: {e:#}", task.id);
            return text;
        }
    };
    let Some(first) = open.first() else {
        return text;
    };
    let ids = open
        .iter()
        .map(|id| format!("Q-{id}"))
        .collect::<Vec<_>>()
        .join(", ");
    let (which, is) = if open.len() == 1 {
        ("question", "is")
    } else {
        ("questions", "are")
    };
    format!(
        "{text}\n\n(Your {which} {ids} {is} {OPEN_QUESTION_NOTE}, close it: `fleet agent \
         close-question Q-{first} --note \"what settled it\"`. Only the human's own answer, \
         here or passed on by the orchestrator, settles it.)"
    )
}

/// Whether the task's agent may be told to run `fleet agent close-question`: the command is in
/// the node's binary, and an agent on a node not yet updated would be told to run a command its
/// CLI does not have.
pub(crate) async fn has_close_question(o: &Orchestrator, task: &TaskRow) -> bool {
    let node_version: Option<String> = match &task.node_id {
        Some(node) => sqlx::query_scalar("select app_version from nodes where id = $1")
            .bind(node)
            .fetch_optional(&o.db)
            .await
            .ok()
            .flatten(),
        None => None,
    };
    node_version.is_some_and(|v| fleet_proto::node_is_current(&v))
}

/// Where [deliver] put the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivered {
    /// To the task's running run, or to the run it just started.
    ToRun,
    /// Kept for later: no node can take the task now (or its run could not be prepared).
    Queued,
}

/// Stops a task's agent. Graceful lets it finish its current turn; the session stays resumable.
pub async fn stop(o: &Orchestrator, task: &TaskRow, graceful: bool) -> Result<()> {
    // Under the task's lock and on a fresh copy: a run started since the caller read the task
    // is the one to stop, on the node it actually runs on.
    let lock = o.task_lock(&task.id);
    let _held = lock.lock().await;
    let task = o.task(&task.id).await?.context("task vanished")?;
    // Recorded before the node is told: the kill's exit event can arrive at once, and it must
    // find the task stopped, not running (which would read as a failure).
    if !graceful {
        // Its work ends here (`finished_at`): a resting task has no run whose exit would say so.
        sqlx::query("update tasks set status = 'stopped', updated_at = now(), finished_at = now() where id = $1 and status <> 'done'").bind(&task.id).execute(&o.db).await?;
        // A stop means stop: what the agent armed to wake itself would otherwise resume the task
        // later (an agent following its merge request always has one armed), and a stopped task
        // whose plan was approved resumes without asking.
        sqlx::query(
            "update wakeups set state = 'cancelled' where task_id = $1 and state in ('armed', 'drafting')",
        )
        .bind(&task.id)
        .execute(&o.db)
        .await?;
    }
    stop_run(o, &task, graceful)?;
    // A stop means stop for a planner's session too: its ticket goes to the brain and its
    // reviews are dropped, or the planner's next tick would resume it (see `planner`). A
    // graceful stop is the planner's own ending its session, not this.
    if !graceful && task.is_estimate() {
        crate::planner::stopped(o, &task.id).await;
    }
    Ok(())
}

/// What the owner changes about a task on the web. `None` leaves a field as it is; an empty model
/// or effort goes back to the agent's default, as it does for an agent's own settings.
#[derive(Debug, Default)]
pub struct TaskEdit {
    pub title: Option<String>,
    pub brief: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// What [`owner_edit`] did.
pub struct Edited {
    pub task: TaskRow,
    /// The fields that really changed, by name.
    pub changed: Vec<&'static str>,
    /// Where the new brief went, when the agent had to be told (its session already read the
    /// old one); `None` when the next fresh session reads it anyway.
    pub brief_sent: Option<Delivered>,
    /// Why the agent could not be told of the new brief, though the edit was saved.
    pub brief_error: Option<String>,
}

/// Why the owner cannot edit or write to a planner's estimate session from the web: it is driven
/// by the orchestrator alone (see `planner`), and can answer nobody (it has no tool to post with).
/// Stopping one is still the owner's, and ends it for good.
const PLANNER_SESSION_IS_NOT_WORK: &str = "this is a planner's estimate session: the \
     orchestrator drives it, and it cannot answer. Stop ends it for good: the orchestrator then \
     estimates the ticket itself, and the planner does not review it";

/// The one task the owner names from the web: any of the fleet's work, never one of its own
/// standing sessions (the brain, the secretary, the retrospective), which have their own resets.
pub(crate) async fn owner_task(o: &Orchestrator, id: &str) -> Result<TaskRow> {
    let task = o.task(id).await?.with_context(|| format!("no task {id}"))?;
    ensure!(
        !crate::model::is_builtin_task(&task.id),
        "{} is one of the fleet's own sessions, not a task to change from here",
        task.id
    );
    Ok(task)
}

/// The owner edits a task's title, brief, model or effort.
///
/// The model and effort are read at every dispatch, so they apply from the task's next run; the
/// run going now keeps what it started with. The brief is read only by a fresh session (see
/// `dispatch_locked`): a task whose session already started is told of the new one as the owner's
/// message, and a finished task with a session is refused a new brief, because telling it would
/// resume work the owner ended — a message does that on purpose. The title is the record's, and
/// the topic is renamed to match.
pub async fn owner_edit(o: &Arc<Orchestrator>, id: &str, edit: TaskEdit) -> Result<Edited> {
    let title = edit.title.as_deref().map(str::trim);
    ensure!(title != Some(""), "a task needs a title");
    let brief = edit.brief.as_deref().map(str::trim);
    ensure!(brief != Some(""), "a task needs a brief");
    // Checked exactly as at creation: any valid value, since the brain's allow-list is the
    // brain's and this is the owner's own hand.
    let (model, effort) =
        crate::admin::agent_settings_values(edit.model.as_deref(), edit.effort.as_deref())?;
    let named = owner_task(o, id).await?;
    ensure!(!named.is_estimate(), "{}", PLANNER_SESSION_IS_NOT_WORK);
    let id = named.id;
    let (before, task, brief_sent, brief_error) = {
        // Under the task's lock and on a fresh copy, like every other change to a task: a run
        // being claimed meanwhile must see either the old fields or the new, never half. The new
        // brief goes out under the same lock, so a task cannot finish between deciding to tell
        // its agent and telling it — which would resume work that had just ended.
        let lock = o.task_lock(&id);
        let _held = lock.lock().await;
        let before = o.task(&id).await?.context("task vanished")?;
        let title = title.filter(|t| *t != before.title);
        let brief = brief.filter(|b| *b != before.brief.trim());
        let model = model.filter(|m| *m != before.model);
        let effort = effort.filter(|e| *e != before.effort);
        ensure!(
            title.is_some() || brief.is_some() || model.is_some() || effort.is_some(),
            "nothing changed"
        );
        ensure!(
            brief.is_none() || !is_finished(&before) || before.session_id.is_none(),
            "{} is {} and its agent has already read its brief; send it a message instead, \
             which resumes it",
            before.key(),
            before.status
        );
        sqlx::query(
            "update tasks set title = coalesce($2, title), brief = coalesce($3, brief),
                    model = case when $4 then $5 else model end,
                    effort = case when $6 then $7 else effort end,
                    updated_at = now()
             where id = $1",
        )
        .bind(&id)
        .bind(title)
        .bind(brief)
        .bind(model.is_some())
        .bind(model.clone().flatten())
        .bind(effort.is_some())
        .bind(effort.clone().flatten())
        .execute(&o.db)
        .await?;
        let task = o.task(&id).await?.context("task vanished")?;
        // A session that already began (or a first run already given the old brief) has to be
        // told; one that has not starts from the new brief by itself. The edit is saved either
        // way, so a delivery that fails is reported beside it rather than turning it into an
        // error the owner would retry into "nothing changed".
        let (mut sent, mut error) = (None, None);
        if brief.is_some() && (task.session_id.is_some() || task.running) {
            if is_finished(&task) && !task.running {
                error = Some(format!(
                    "{} ended meanwhile; send it a message to resume it with the new brief",
                    task.key()
                ));
            } else {
                let text = format!(
                    "The owner updated this task's brief. Work to the new one from here on:\n\n{}",
                    task.brief
                );
                match deliver_locked(
                    o,
                    task.clone(),
                    format!("[Message from the human] {text}"),
                    Origin::Owner(text),
                )
                .await
                {
                    Ok(d) => sent = Some(d),
                    Err(e) => error = Some(format!("{e:#}")),
                }
            }
        }
        (before, task, sent, error)
    };
    let mut changed = Vec::new();
    if task.title != before.title {
        changed.push("title");
    }
    if task.brief != before.brief {
        changed.push("brief");
    }
    if task.model != before.model {
        changed.push("model");
    }
    if task.effort != before.effort {
        changed.push("effort");
    }
    // What changed, not the brief's text: it is the owner's prose and may quote anything.
    o.audit(
        crate::admin::Actor::Owner.audit_name(),
        "task.edit",
        json!({
            "task": task.id,
            "changed": changed,
            "title": changed.contains(&"title").then_some(&task.title),
            "model": changed.contains(&"model").then_some(&task.model),
            "effort": changed.contains(&"effort").then_some(&task.effort),
            "brief_sent": brief_sent.is_some(),
        }),
    )
    .await;
    let task = o.task(&task.id).await?.unwrap_or(task);
    if !changed.is_empty() {
        let note = format!(
            "You changed this task's {} on the web.{}",
            changed.join(", "),
            if changed.contains(&"model") || changed.contains(&"effort") {
                " The model and effort apply from its next run."
            } else {
                ""
            }
        );
        o.note(&task, "note", &esc(&note)).await;
    }
    Ok(Edited {
        task,
        changed,
        brief_sent,
        brief_error,
    })
}

/// Over: done, stopped or failed. A message resumes such a task; nothing else should.
pub(crate) fn is_finished(task: &TaskRow) -> bool {
    matches!(
        task.status.as_str(),
        status::DONE | status::STOPPED | status::FAILED
    )
}

/// The owner stops a task from the web, as `/stop` in its topic does. Returns the task and
/// whether there was anything to stop: a finished task with no run is left alone (and not
/// audited as stopped), and the owner is told so.
pub async fn owner_stop(o: &Orchestrator, id: &str) -> Result<(TaskRow, bool)> {
    let task = owner_task(o, id).await?;
    if is_finished(&task) && !task.running {
        // A planner's session at rest is ended for good too: no nudge, no review of it later.
        if task.is_estimate() {
            crate::planner::stopped(o, &task.id).await;
        }
        // Nothing runs, but what it left armed would reopen it: the owner's Stop ends that too.
        sqlx::query(
            "update wakeups set state = 'cancelled' where task_id = $1 and state in ('armed', 'drafting')",
        )
        .bind(&task.id)
        .execute(&o.db)
        .await?;
        return Ok((task, false));
    }
    stop(o, &task, false).await?;
    o.audit(
        crate::admin::Actor::Owner.audit_name(),
        "task.stop",
        json!({"task": task.id}),
    )
    .await;
    Ok((task, true))
}

/// The owner writes to a task from the web (its page's "Message the agent"): delivered as their
/// own words, and answered in its session, which the page shows.
pub async fn owner_send(o: &Arc<Orchestrator>, id: &str, text: &str) -> Result<Delivered> {
    let text = text.trim();
    ensure!(!text.is_empty(), "write something to send");
    let task = owner_task(o, id).await?;
    ensure!(!task.is_estimate(), "{}", PLANNER_SESSION_IS_NOT_WORK);
    deliver_as(
        o,
        &task,
        format!("[Message from the human] {text}"),
        Origin::Owner(text.to_owned()),
    )
    .await
}

/// The owner writes to the brain from the web: exactly as a message of theirs in General is
/// (see `tg::owner_message`) — kept as their request, framed as theirs, shown in General first so
/// the brain's answer there lands below it. The brain is the only standing session the owner
/// writes to: the secretary takes the owner's word in the Inbox topic, tied to the messages it
/// is about, and the retrospective reads the day and takes nobody's.
pub async fn owner_send_brain(o: &Arc<Orchestrator>, text: &str) -> Result<Delivered> {
    let text = text.trim();
    ensure!(!text.is_empty(), "write something to send");
    o.chat
        .send(
            From::Orchestrator,
            None,
            &format!("💬 <i>You, on the web:</i>\n{}", esc(&clip(text, 3000))),
            vec![],
            None,
            Notify::Silent,
        )
        .await
        .ok();
    o.working.show(None, From::Orchestrator, None, BRAIN_TASK);
    o.record_owner_request(text).await;
    to_brain_as(
        o,
        format!("[Message from the owner] {text}"),
        Origin::Owner(text.to_owned()),
    )
    .await
}

/// Starts one of the fleet's own sessions (brain, secretary) afresh: forgets its session and
/// stops its run, in one step under the task's lock, so neither a message in between nor the
/// stopped run reporting its session late brings the old session back. Its next text starts a
/// new one (texts already waiting are picked up by `retry_stuck_builtins`).
pub async fn reset_builtin(o: &Orchestrator, id: &str) -> Result<()> {
    ensure!(
        crate::model::is_builtin_task(id),
        "{id} is not one of the fleet's own sessions"
    );
    let lock = o.task_lock(id);
    let _held = lock.lock().await;
    let Some(task) = o.task(id).await? else {
        return Ok(());
    };
    sqlx::query(
        "update tasks set session_id = null, status = 'stopped', updated_at = now() where id = $1",
    )
    .bind(id)
    .execute(&o.db)
    .await?;
    stop_run(o, &task, false)
}

/// Tells the node to stop the task's run, if it has one.
pub(crate) fn stop_run(o: &Orchestrator, task: &TaskRow, graceful: bool) -> Result<()> {
    // Only a running task has a process to stop; otherwise the node would stop whatever its
    // agent is running now, possibly another task.
    if let (true, Some(node), Some(agent)) = (task.running, &task.node_id, &task.agent_id) {
        o.server.send(
            node.parse()?,
            Body::StopAgent(StopAgent {
                agent_id: agent.clone(),
                task_id: task.id.clone(),
                graceful,
                run_id: task.run_id.clone().unwrap_or_default(),
            }),
        );
    }
    Ok(())
}

/// Tries every queued task (after a node connects or an agent frees up).
pub async fn dispatch_queued(o: &Arc<Orchestrator>) {
    // Not a task one of the owner's own sessions holds: it starts only when the session comes back
    // to it, and trying it every pass would post its queue note every pass (see `sessions`).
    let queued: Vec<TaskRow> = match sqlx::query_as(&format!(
        "select * from tasks where status = 'queued' and not running and not {}
          order by created_at",
        crate::sessions::HELD_BY_SESSION
    ))
    .fetch_all(&o.db)
    .await
    {
        Ok(q) => q,
        Err(e) => return tracing::warn!("listing queued tasks failed: {e:#}"),
    };
    // Read again only after a dispatch, which is what changes it.
    let Ok(mut nodes) = node_load(o).await else {
        return;
    };
    // Each behind node's idle sessions are closed once a pass, however many tasks wait for it.
    let mut hurried: Vec<String> = vec![];
    for task in queued {
        // Asked without `grow`, so this only reports whether an agent is free right now: the
        // dispatch below does the growing. Retrying a task that cannot start would re-post its
        // queue note every round.
        let has_agent = matches!(
            agent_for(o, &task, task.session_id.as_deref(), false).await,
            Ok(Some(_))
        ) || can_grow(o, &task).await;
        // A session can only resume on its node, unless that node is gone (see `dispatch`).
        let session_node = task
            .session_id
            .as_ref()
            .and(task.node_id.as_deref())
            .filter(|id| nodes.iter().any(|(n, _)| n.id == *id));
        let accounts = if crate::accounts::applies(&task) {
            crate::accounts::for_project(o, &task.project).await.ok()
        } else {
            None
        };
        let can_run = has_agent
            && nodes.iter().any(|(n, load)| {
                n.online
                    && n.can_run(&task.project)
                    && (!needs_current_node(&task) || fleet_proto::node_is_current(&n.app_version))
                    && *load < i64::from(n.max_agents.max(1))
                    && session_node.is_none_or(|id| id == n.id)
                    && (crate::model::is_builtin_task(&task.id)
                        || (!crate::disk::held(n, &task.project)
                            && accounts.as_ref().is_none_or(|pa| pa.pick(n).is_some())))
            });
        if !can_run {
            // A task that waits only for a node to update (see `hurry_update`): that node's idle
            // sessions are what may still hold it back.
            for n in behind_nodes(&task, &nodes)
                .into_iter()
                .filter(|_| has_agent)
            {
                if hurried.contains(&n.id) {
                    continue;
                }
                hurried.push(n.id.clone());
                if let Err(e) = hurry_update(o, n).await {
                    tracing::warn!("closing idle sessions on {} failed: {e:#}", n.name);
                }
            }
            continue;
        }
        if let Err(e) = dispatch_if_queued(o, &task).await {
            tracing::warn!("dispatching {} failed: {e:#}", task.id);
        }
        match node_load(o).await {
            Ok(n) => nodes = n,
            Err(_) => return,
        }
    }
}

/// How long the fleet's own sessions wait before a stuck one is tried again: at first, and at
/// most (the wait doubles in between).
const BUILTIN_RETRY_FIRST: std::time::Duration = std::time::Duration::from_secs(300);
const BUILTIN_RETRY_MAX: std::time::Duration = std::time::Duration::from_secs(1800);
/// A retry asked for at once (a node connected, settings changed) still waits this long after
/// the last attempt.
const BUILTIN_RETRY_MIN_GAP: std::time::Duration = std::time::Duration::from_secs(60);

/// When a stuck session of the fleet is tried next, the wait after that, and when it was last
/// tried. Cleared only when a run actually starts (see `core`), so a run that fails on its node
/// keeps backing off.
#[derive(Debug, Clone, Copy)]
pub struct RetryState {
    pub at: std::time::Instant,
    pub wait: std::time::Duration,
    pub last: Option<std::time::Instant>,
}

/// Starts the fleet's own sessions (brain, secretary) that are stuck: not running, failed to
/// start, queued for a node or stopped (a reset), with texts waiting for them. Nothing else
/// would: ordinary tasks are started by the owner's messages and by `dispatch_queued`, but these
/// get their texts from the fleet (reports, batches the secretary holds back while one waits).
/// Tried after [`BUILTIN_RETRY_FIRST`], backing off to [`BUILTIN_RETRY_MAX`], and sooner after a
/// node connects or settings change ([`retry_builtins_now`]).
pub async fn retry_stuck_builtins(o: &Arc<Orchestrator>) {
    for id in [BRAIN_TASK, crate::model::SECRETARY_TASK] {
        // One session's trouble must not keep the other from being tried.
        if let Err(e) = retry_stuck(o, id).await {
            tracing::warn!("trying {id} again failed: {e:#}");
        }
    }
}

/// Whether a session of the fleet is stuck with texts waiting.
async fn stuck(o: &Orchestrator, task: &TaskRow) -> Result<bool> {
    if task.running
        || !matches!(
            task.status.as_str(),
            status::FAILED | status::QUEUED | status::STOPPED
        )
    {
        return Ok(false);
    }
    Ok(sqlx::query_scalar(
        "select exists(select 1 from messages where task_id = $1 and to_agent = $2 and from_agent is null and run_id is null)",
    )
    .bind(&task.id)
    .bind(&task.agent_id)
    .fetch_one(&o.db)
    .await?)
}

async fn retry_stuck(o: &Arc<Orchestrator>, id: &str) -> Result<()> {
    let Some(task) = o.task(id).await? else {
        return Ok(());
    };
    let is_stuck = stuck(o, &task).await?;
    let due = {
        let mut retry = o.builtin_retry.lock().unwrap();
        let now = std::time::Instant::now();
        match retry.get_mut(id) {
            // Not stuck, and not starting either: forget it (a starting run keeps its entry
            // until it reports that it started).
            _ if !is_stuck && !task.running => {
                retry.remove(id);
                false
            }
            _ if !is_stuck => false,
            None => {
                retry.insert(
                    id.to_owned(),
                    RetryState {
                        at: now + BUILTIN_RETRY_FIRST,
                        wait: BUILTIN_RETRY_FIRST,
                        last: None,
                    },
                );
                false
            }
            Some(r) if now >= r.at => {
                r.wait = (r.wait * 2).min(BUILTIN_RETRY_MAX);
                r.at = now + r.wait;
                r.last = Some(now);
                true
            }
            Some(_) => false,
        }
    };
    if !due {
        return Ok(());
    }
    // Under the lock, afresh: a message may have started it, or taken what waited, meanwhile.
    let lock = o.task_lock(id);
    let _held = lock.lock().await;
    let task = o.task(id).await?.context("task vanished")?;
    if !stuck(o, &task).await? {
        return Ok(());
    }
    tracing::info!("trying {id} again: it is stuck with texts waiting");
    let resume = task.session_id.clone();
    dispatch_locked(o, &task, None, resume, &Origin::Other).await?;
    Ok(())
}

/// The fleet's own sessions already found stuck are tried at the next round, but not sooner than
/// a minute after their last attempt: a node connected, or settings or a node's projects
/// changed, so what kept them from starting may be fixed. Only sessions with an entry (seen
/// stuck by `retry_stuck`): an entry made here for a healthy session would stay "due" and make
/// its first retry immediate whenever it later got stuck, skipping the first wait.
pub fn retry_builtins_now(o: &Orchestrator) {
    let mut retry = o.builtin_retry.lock().unwrap();
    let now = std::time::Instant::now();
    for r in retry.values_mut() {
        let earliest = r.last.map_or(now, |l| l + BUILTIN_RETRY_MIN_GAP);
        r.at = r.at.min(earliest.max(now));
    }
}
/// A run of one of the fleet's sessions started: it is no longer stuck.
pub fn builtin_started(o: &Orchestrator, task_id: &str) {
    o.builtin_retry.lock().unwrap().remove(task_id);
}

/// Tests: the next round tries `id` (skipping the waits).
#[cfg(test)]
pub(crate) fn retry_due_now(o: &Orchestrator, id: &str) {
    if let Some(r) = o.builtin_retry.lock().unwrap().get_mut(id) {
        r.at = std::time::Instant::now();
    }
}
pub async fn to_brain(o: &Arc<Orchestrator>, text: String) -> Result<Delivered> {
    to_brain_as(o, text, Origin::Other).await
}

/// [`to_brain`], saying where the text comes from (the owner's own messages are always told
/// why the brain cannot take them now).
pub async fn to_brain_as(o: &Arc<Orchestrator>, text: String, origin: Origin) -> Result<Delivered> {
    ensure_brain(o).await?;
    let task = o.task(BRAIN_TASK).await?.context("brain task missing")?;
    deliver_as(o, &task, text, origin).await
}

/// Text written by an agent (or reported by a node), framed for the brain: JSON-quoted, so it
/// cannot pass itself off as one of our own `[...]` lines, and clipped.
pub fn untrusted(text: &str, max: usize) -> String {
    serde_json::to_string(&clip(text, max)).unwrap_or_default()
}

/// Tells the brain that something happened to `task` (it ended, could not start). Queued and
/// delivered in the background, in order (see [`Orchestrator::tell_brain`]): the caller's own
/// work is done and must not wait for the brain. Never for the brain's own task, which would
/// make it talk to itself, nor for a planner's estimate, whose outcome is the estimate itself
/// (and, when it fails, the ticket handed to the brain by `planner`).
pub fn notify_brain(o: &Orchestrator, task: &TaskRow, text: String) {
    if !crate::model::is_builtin_task(&task.id) && !task.is_estimate() {
        o.tell_brain(text);
    }
}

pub(crate) async fn ensure_brain(o: &Orchestrator) -> Result<()> {
    let slug = &o.cfg.brain_project;
    let created = sqlx::query("insert into projects (slug, name, description) values ($1, 'Fleet', 'The orchestrator brain''s workspace') on conflict do nothing")
        .bind(slug)
        .execute(&o.db)
        .await?
        .rows_affected()
        == 1;
    if created {
        // The only project not created through `admin`; nodes list it for mapping too. The
        // brain does not depend on it, so a failure is only logged.
        if let Err(e) = o.push_project_list(None).await {
            tracing::warn!("sending the project list to nodes failed: {e:#}");
        }
    }
    sqlx::query("insert into agents (id, name, role, project) values ($1, 'Orchestrator', 'orchestrator', $2) on conflict do nothing")
        .bind(BRAIN_AGENT)
        .bind(slug)
        .execute(&o.db)
        .await?;
    sqlx::query(
        "insert into tasks (id, project, title, brief, agent_id, status) values ($1, $2, 'Orchestrator brain', '', $3, 'running')
         on conflict do nothing",
    )
    .bind(BRAIN_TASK)
    .bind(slug)
    .bind(BRAIN_AGENT)
    .execute(&o.db)
    .await?;
    Ok(())
}

pub fn slugify(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_end_matches('-').chars().take(40).collect()
}

/// Tracker keys keep their case (`ABC-123`) but lose anything unsafe for ids and topic names.
pub(crate) fn slugify_ticket(s: &str) -> String {
    s.trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(40)
        .collect()
}

fn env_quote(v: &str) -> String {
    if v.chars()
        .all(|c| c.is_ascii_alphanumeric() || "-_./:@+=,".contains(c))
    {
        v.to_owned()
    } else {
        format!(
            "\"{}\"",
            v.replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('\n', "\\n")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unapproved_plan_is_resumed_in_plan_mode() {
        let task = |id: &str, status: &str, plan_approved: bool| TaskRow {
            id: id.into(),
            project: "p".into(),
            title: "t".into(),
            brief: String::new(),
            agent_id: Some("a".into()),
            node_id: None,
            status: status.into(),
            topic_id: None,
            checklist_msg_id: None,
            session_id: Some("s".into()),
            running: false,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            run_id: None,
            dispatched_at: None,
            model: None,
            effort: None,
            plan_approved,
            key_no: Some(1),
            archived_at: None,
            kind: None,
        };
        // New work plans; so does a follow-up to finished work.
        assert!(plan_first(&task("p-1", "queued", true), None));
        assert!(plan_first(&task("p-1", status::DONE, true), Some("s")));
        // An approved task carries on in auto mode when resumed.
        assert!(!plan_first(&task("p-1", status::RUNNING, true), Some("s")));
        assert!(!plan_first(&task("p-1", status::FAILED, true), Some("s")));
        // Its plan never approved, a resumed run (lost to a restart while it planned, then
        // queued, stopped or failed) plans again rather than skipping the approval.
        for status in [
            status::PLANNING,
            status::QUEUED,
            status::STOPPED,
            status::FAILED,
        ] {
            assert!(
                plan_first(&task("p-1", status, false), Some("s")),
                "{status}"
            );
        }
        // The fleet's own sessions never plan, and neither does a planner's estimate.
        assert!(!plan_first(&task(BRAIN_TASK, "queued", false), None));
        let estimate = TaskRow {
            kind: Some(crate::model::ESTIMATE_KIND.into()),
            ..task("p-BS-1.estimate", "stopped", false)
        };
        assert!(!plan_first(&estimate, None));
        assert!(!plan_first(&estimate, Some("s")));
    }

    #[test]
    fn the_secretarys_first_turn_keeps_the_newest_texts() {
        let b = |n: usize| format!("[Inbox batch: {}", "x".repeat(n));
        let owner = "[Message from the owner in the Inbox] hi".to_owned();
        // Everything fits: all kept.
        assert_eq!(
            newest_within(vec![b(10), owner.clone(), b(20)], 1000),
            vec![b(10), owner.clone(), b(20)]
        );
        // Too much: older batches go, the owner's text and the newest batch stay, whole.
        let out = newest_within(vec![b(500), b(400), owner.clone(), b(300)], 400);
        assert!(
            out[0].contains("2 earlier batches were left out"),
            "{out:?}"
        );
        assert_eq!(&out[1..], &[owner.clone(), b(300)][..]);
        let out = newest_within(vec![b(500), owner.clone(), b(900)], 100);
        assert_eq!(&out[1..], &[owner, b(900)][..], "never clipped");
    }
    #[test]
    fn reasons_are_compared_without_what_changes() {
        assert_eq!(
            stable_reason("spawning /opt/x/claude failed (os error 2) for run 3f9a12b7c0de"),
            stable_reason("spawning /opt/y/claude failed (os error 2) for run 77aa0011bb22")
        );
        assert_ne!(
            stable_reason("auth failed"),
            stable_reason("no such program")
        );
    }

    #[test]
    fn a_flag_counts_alone_or_with_its_value_after_the_program() {
        let cmd = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(sets_flag(&cmd(&["claude", "--effort", "high"]), "--effort"));
        assert!(sets_flag(&cmd(&["claude", "--effort=max"]), "--effort"));
        assert!(!sets_flag(
            &cmd(&["claude", "--effort-foo", "x"]),
            "--effort"
        ));
        assert!(
            !sets_flag(&cmd(&["--effort"]), "--effort"),
            "the program is not a flag"
        );
        assert!(!sets_flag(&cmd(&["claude", "--model", "opus"]), "--effort"));
    }

    #[test]
    fn widening_flags_keep_the_secretary_off_a_node() {
        let cmd = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(refuse_widening(&cmd(&["claude", "--model", "opus"])).is_ok());
        for bad in [
            "--dangerously-skip-permissions",
            "--add-dir=/",
            "--allowed-tools",
            "--settings",
            "--permission-mode=bypassPermissions",
        ] {
            assert!(refuse_widening(&cmd(&["claude", bad])).is_err(), "{bad}");
        }
        // The program itself is not a flag, whatever its name.
        assert!(refuse_widening(&cmd(&["--add-dir"])).is_ok());
    }

    #[test]
    fn only_free_text_is_redacted() {
        // A secret that equals a project slug (and a bank, a channel...) leaves those alone.
        let values = vec!["bikeshed-prod".to_owned()];
        let mut args = serde_json::json!({
            "project": "bikeshed-prod",
            "bank": "bikeshed-prod",
            "task_id": "bikeshed-prod-1",
            "text": "deployed bikeshed-prod",
            "options": ["use bikeshed-prod", "no"],
            "params": {"slug": "bikeshed-prod", "description": "the bikeshed-prod site"},
        });
        redact_free_text(&mut args, &values);
        assert_eq!(
            args,
            serde_json::json!({
                "project": "bikeshed-prod",
                "bank": "bikeshed-prod",
                "task_id": "bikeshed-prod-1",
                "text": "deployed [secret]",
                "options": ["use [secret]", "no"],
                "params": {"slug": "bikeshed-prod", "description": "the [secret] site"},
            })
        );
    }

    #[test]
    fn agent_names_stay_plain() {
        for ok in ["Alice", "web-dev 2", "a.b_c", &"x".repeat(40)] {
            assert!(check_agent_name(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            &"x".repeat(41),
            "Al\nice",
            "<b>x</b>",
            "[Admin change Q-1]",
            "é",
        ] {
            assert!(check_agent_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn slugs() {
        assert_eq!(slugify("Alice the Builder!"), "alice-the-builder");
        assert_eq!(slugify_ticket(" ABC-123 "), "ABC-123");
        assert_eq!(env_quote("abc"), "abc");
        assert_eq!(env_quote("a b\"c"), "\"a b\\\"c\"");
    }

    #[test]
    fn secret_values_survive_the_trip_to_the_node() {
        for v in [
            "plain",
            "p@ss w\\rd",
            "say \"hi\"",
            "-----BEGIN KEY-----\nabc\n-----END KEY-----",
            "x=y#z 'q'",
            "$HOME `cmd`",
        ] {
            let line = format!("K={}\n", env_quote(v));
            assert_eq!(
                fleet_node::secrets::parse_env(&line)["K"],
                v,
                "value {v:?} via {line:?}"
            );
        }
    }
}

#[cfg(test)]
mod growth_tests {
    use super::agent_name_base;

    #[test]
    fn a_grown_agent_is_numbered_from_the_first_of_its_kind() {
        // The ordinary case, and growing again from an already numbered agent.
        assert_eq!(agent_name_base("bioins-dev"), "bioins-dev");
        assert_eq!(agent_name_base("bioins-dev 2"), "bioins-dev");
        assert_eq!(agent_name_base("bioins-dev 17"), "bioins-dev");
        // A name that ends in a word, or in a number that is part of it, is left alone: the
        // fleet must not read "Mechanic" out of "Mechanic v2" or a digit out of "r2d2".
        assert_eq!(agent_name_base("Mechanic"), "Mechanic");
        assert_eq!(agent_name_base("Mechanic v2"), "Mechanic v2");
        assert_eq!(agent_name_base("r2d2"), "r2d2");
    }
}
