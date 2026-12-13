//! Claude accounts per project: which login a project's workers and planner run under.
//!
//! Every node runs Claude under its own login (Personal). A client may require that work on its
//! project uses its own subscription, so a project names a **primary** account and, optionally, a
//! **fallback**: a `claude setup-token` token (a Pro, Max, Team or Enterprise seat) or an Anthropic
//! API key, held sealed by the vault and handed to the node only in the spawn of a run that uses it
//! (`SpawnAgent.account`). Personal is an account too (one row, `kind = personal`), so either slot
//! can name it.
//!
//! - **Which account a run uses** is decided each time a run starts ([`ProjectAccounts::pick`]): the
//!   primary when it is usable, else the fallback, else the task waits. Because it is decided per
//!   run, the switch back is automatic: the first run after the primary's limit resets uses it.
//! - **Limits.** Personal's limits stay per node (`usage`). Another account's are its own,
//!   fleet-wide (`claude_accounts.limited_until`), since a seat's window is the account's and not
//!   a machine's: a `rejected` usage event, a turn ended by the usage limit, or an API key out of
//!   credit ([`hit`]). A turn cut off that way carries on at once under the fallback when one is
//!   usable, silently; the owner hears only when both are out and work waits.
//! - **Who uses accounts**: the owner's work (workers, feature owners, a project's planner); never
//!   the fleet's own sessions (the brain, the secretary, triage, the retrospective), which stay on
//!   the node's login.
//! - **The node's guard** (`ProjectAccounts`): a node on this release is told which projects may
//!   run only under named accounts, and refuses a run of one that comes without (an orchestrator
//!   rolled back past this feature would otherwise start a client's project on Personal).
//! - Accounts are the owner's alone: they refuse [`Actor::Brain`] and are never an `admin_change`,
//!   like the kit. Every change is audited.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Utc};
use fleet_net::EndpointId;
use fleet_proto::{Body, RunAccount};
use serde_json::{Value, json};
use sqlx::FromRow;

use crate::{
    admin::{Actor, PROJECT_COLORS, project_color},
    chat::{From, Notify, esc},
    core::Orchestrator,
    model::{NodeRow, TaskRow},
};

pub const PERSONAL: &str = "personal";
pub const TOKEN: &str = "token";
pub const API_KEY: &str = "api_key";

/// How long an API key that ran out of credit is left alone before a run tries it again: a top-up
/// is then picked up with nobody doing anything.
const CREDIT_RETRY_MINUTES: i64 = 60;
/// How soon a task cut off by its account's limit is woken to carry on under the fallback.
const SWITCH_AFTER_SECS: i64 = 30;

/// One row of `claude_accounts`.
#[derive(Debug, Clone, FromRow)]
pub struct AccountRow {
    pub id: i64,
    pub name: String,
    pub kind: String,
    pub secret: Option<Vec<u8>>,
    pub label: Option<String>,
    pub color: Option<String>,
    pub state: String,
    pub limited_until: Option<DateTime<Utc>>,
    pub limited_at: Option<DateTime<Utc>>,
    pub limited_why: Option<String>,
    pub usage: Option<sqlx::types::Json<Value>>,
    pub usage_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub sessions: Option<String>,
    pub window_minutes: Option<i32>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl AccountRow {
    pub fn is_personal(&self) -> bool {
        self.kind == PERSONAL
    }

    /// The chip's text.
    pub fn label_text(&self) -> String {
        self.label
            .as_deref()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .unwrap_or(&self.name)
            .to_owned()
    }

    /// The chip's colour: the owner's choice, else one picked from the name (as for projects).
    pub fn color_name(&self) -> &'static str {
        project_color(&self.name, self.color.as_deref())
    }

    /// Out of usage (or credit) right now. Personal's limits are the node's (`usage::held`).
    pub fn limited(&self) -> bool {
        !self.is_personal() && self.limited_until.is_some_and(|t| t > Utc::now())
    }

    /// Whether a run on `node` may sign in with it now.
    pub fn usable_on(&self, node: &NodeRow) -> bool {
        if self.is_personal() {
            return !crate::usage::held(node);
        }
        self.state == "ok"
            && self.secret.is_some()
            && !self.limited()
            // Only a node on this release reads `SpawnAgent.account` and honours the guard.
            && fleet_proto::node_is_current(&node.app_version)
    }

    /// Why it cannot be used, for the task's "waits for" note.
    fn why_not(&self, o_tz_until: Option<String>) -> String {
        if self.is_personal() {
            return format!("{} (out of usage on its nodes)", self.label_text());
        }
        match self.state.as_str() {
            "disabled" => format!("{} (disabled)", self.label_text()),
            "failing" => format!(
                "{} (refused: {})",
                self.label_text(),
                self.last_error
                    .as_deref()
                    .unwrap_or("check it on the Integrations page")
            ),
            _ => match (o_tz_until, self.limited_why.as_deref()) {
                (Some(t), Some("credit")) => format!(
                    "{} (out of API credit; tried again at {t})",
                    self.label_text()
                ),
                (Some(t), _) => format!("{} (out of usage until {t})", self.label_text()),
                _ => format!("{} (not on a node of this release)", self.label_text()),
            },
        }
    }

    /// The run's sign-in, decrypted: `None` for Personal (the node's own login).
    pub fn run_account(&self, o: &Orchestrator) -> Result<Option<RunAccount>> {
        if self.is_personal() {
            return Ok(None);
        }
        let secret = self
            .secret
            .as_deref()
            .with_context(|| format!("account {} has no token or key", self.name))?;
        let secret = o.vault.decrypt(secret)?;
        Ok(Some(match self.kind.as_str() {
            TOKEN => RunAccount::Token {
                name: self.name.clone(),
                token: secret,
            },
            API_KEY => RunAccount::ApiKey {
                name: self.name.clone(),
                key: secret,
            },
            other => bail!("account {} is of an unknown kind {other:?}", self.name),
        }))
    }
}

/// Whether a task's runs use the project's accounts: the owner's work, never the fleet's own
/// sessions.
pub fn applies(task: &TaskRow) -> bool {
    !crate::model::is_builtin_task(&task.id)
}

/// A project's two accounts.
#[derive(Debug, Clone)]
pub struct ProjectAccounts {
    pub primary: AccountRow,
    pub fallback: Option<AccountRow>,
}

impl ProjectAccounts {
    /// The account a run on `node` signs in with now: the primary when it is usable there, else
    /// the fallback, else none (the run waits).
    pub fn pick(&self, node: &NodeRow) -> Option<&AccountRow> {
        if self.primary.usable_on(node) {
            return Some(&self.primary);
        }
        self.fallback.as_ref().filter(|f| f.usable_on(node))
    }

    /// Whether the fallback is usable on some node, for a cut-off task: it carries on at once.
    pub fn fallback_usable_anywhere(&self, nodes: &[NodeRow], project: &str) -> bool {
        self.fallback.as_ref().is_some_and(|f| {
            nodes
                .iter()
                .any(|n| n.online && n.can_run(project) && f.usable_on(n))
        })
    }

    /// Only Personal: what every project was before accounts.
    pub fn is_personal_only(&self) -> bool {
        self.primary.is_personal() && self.fallback.is_none()
    }

    /// The account names a run of this project may come with, when none of them is Personal:
    /// what the node's guard enforces. `None`: Personal is allowed, so there is nothing to guard.
    pub fn guarded(&self) -> Option<Vec<String>> {
        let all: Vec<&AccountRow> = std::iter::once(&self.primary)
            .chain(self.fallback.as_ref())
            .collect();
        (!all.iter().any(|a| a.is_personal())).then(|| all.iter().map(|a| a.name.clone()).collect())
    }

    /// "Work (out of usage until 14:30) and Personal (…)": what a waiting task says.
    pub async fn waiting_text(&self, o: &Orchestrator) -> String {
        let mut parts = Vec::new();
        for a in std::iter::once(&self.primary).chain(self.fallback.as_ref()) {
            let until = match a.limited_until.filter(|_| a.limited()) {
                Some(t) => Some(crate::usage::local_time(o, t).await),
                None => None,
            };
            parts.push(a.why_not(until));
        }
        parts.join(" and ")
    }
}

const SELECT: &str = "select * from claude_accounts";

pub async fn get(o: &Orchestrator, id: i64) -> Result<Option<AccountRow>> {
    Ok(sqlx::query_as(&format!("{SELECT} where id = $1"))
        .bind(id)
        .fetch_optional(&o.db)
        .await?)
}

pub async fn personal(o: &Orchestrator) -> Result<AccountRow> {
    sqlx::query_as(&format!(
        "{SELECT} where kind = 'personal' order by id limit 1"
    ))
    .fetch_optional(&o.db)
    .await?
    .context("the Personal account row is missing (migration 0050)")
}

pub async fn all(o: &Orchestrator) -> Result<Vec<AccountRow>> {
    Ok(
        sqlx::query_as(&format!("{SELECT} order by (kind = 'personal') desc, name"))
            .fetch_all(&o.db)
            .await?,
    )
}

/// A project's accounts: its primary (Personal when unset) and its fallback.
pub async fn for_project(o: &Orchestrator, project: &str) -> Result<ProjectAccounts> {
    let (primary, fallback): (Option<i64>, Option<i64>) =
        sqlx::query_as("select claude_account, claude_fallback from projects where slug = $1")
            .bind(project)
            .fetch_optional(&o.db)
            .await?
            .unwrap_or((None, None));
    let primary = match primary {
        Some(id) => match get(o, id).await? {
            Some(a) => a,
            None => personal(o).await?,
        },
        None => personal(o).await?,
    };
    let fallback = match fallback {
        Some(id) => get(o, id).await?.filter(|f| f.id != primary.id),
        None => None,
    };
    Ok(ProjectAccounts { primary, fallback })
}

/// Whether a project runs under an account of its own (its primary is not Personal): its tickets
/// are then never read under the brain's login, which is the owner's personal one.
pub async fn client_owned(o: &Orchestrator, project: &str) -> Result<bool> {
    let primary: Option<Option<i64>> =
        sqlx::query_scalar("select claude_account from projects where slug = $1")
            .bind(project)
            .fetch_optional(&o.db)
            .await?;
    Ok(primary.flatten().is_some())
}

/// What a task's chip says: the account its newest run signed in with, and whether that is the
/// project's fallback, keyed by task id. `run` tells the cases apart that the account alone
/// cannot: `ran` (the newest run's account), `next` (no run yet: the account it would start
/// under now), `before` (its newest run came before accounts, so it ran on the node's own login,
/// Personal) and `removed` (that run's account has been removed since).
pub async fn task_chips(o: &Orchestrator, ids: &[String]) -> Result<HashMap<String, Value>> {
    type Row = (String, bool, Option<i64>, Option<i64>, Option<i64>);
    let rows: Vec<Row> = sqlx::query_as(
        "select t.id,
                exists(select 1 from runs r where r.task_id = t.id),
                (select r.claude_account from runs r where r.task_id = t.id
                  order by r.started_at desc limit 1),
                p.claude_account, p.claude_fallback
         from tasks t join projects p on p.slug = t.project
         where t.id = any($1)",
    )
    .bind(ids)
    .fetch_all(&o.db)
    .await?;
    // Nothing to say for a fleet where no project has an account: the chip would say "Personal"
    // on every card.
    if rows
        .iter()
        .all(|(_, _, _, p, f)| p.is_none() && f.is_none())
    {
        return Ok(HashMap::new());
    }
    let accounts = all(o).await?;
    let by_id: HashMap<i64, &AccountRow> = accounts.iter().map(|a| (a.id, a)).collect();
    let personal = accounts.iter().find(|a| a.is_personal());
    let chip = |a: &AccountRow, fallback: bool, run: &str| {
        json!({
            "name": a.name,
            "label": a.label_text(),
            "color": a.color_name(),
            "fallback": fallback,
            "run": run,
        })
    };
    let mut out = HashMap::new();
    for (task, has_run, ran, primary, fallback) in rows {
        if primary.is_none() && fallback.is_none() {
            continue;
        }
        let primary_row = primary.and_then(|id| by_id.get(&id).copied()).or(personal);
        let value = match (has_run, ran) {
            (false, _) => primary_row.map(|p| chip(p, false, "next")),
            (true, None) => personal.map(|p| chip(p, false, "before")),
            (true, Some(id)) => match by_id.get(&id) {
                Some(used) => Some(chip(
                    used,
                    primary_row.is_some_and(|p| p.id != used.id),
                    "ran",
                )),
                None => Some(json!({
                    "name": null, "label": "removed account", "color": "slate",
                    "fallback": false, "run": "removed",
                })),
            },
        };
        if let Some(v) = value {
            out.insert(task, v);
        }
    }
    Ok(out)
}

/// The accounts as the web shows them: never the secret, only whether there is one.
pub async fn list_json(o: &Orchestrator) -> Result<Value> {
    let accounts = all(o).await?;
    let uses: Vec<(String, Option<i64>, Option<i64>)> =
        sqlx::query_as("select slug, claude_account, claude_fallback from projects order by slug")
            .fetch_all(&o.db)
            .await?;
    let personal_id = accounts.iter().find(|a| a.is_personal()).map(|a| a.id);
    let mut list = Vec::new();
    for a in &accounts {
        let primary_of: Vec<&str> = uses
            .iter()
            .filter(|(_, p, _)| p.or(personal_id) == Some(a.id) && (p.is_some() || a.is_personal()))
            .map(|(s, _, _)| s.as_str())
            .collect();
        let fallback_of: Vec<&str> = uses
            .iter()
            .filter(|(_, _, f)| *f == Some(a.id))
            .map(|(s, _, _)| s.as_str())
            .collect();
        let used = |w: &str| {
            a.usage
                .as_ref()
                .and_then(|u| u.0["unifiedWindows"][w]["utilization"].as_f64())
        };
        list.push(json!({
            "id": a.id,
            "name": a.name,
            "kind": a.kind,
            "label": a.label_text(),
            "color": a.color_name(),
            "has_secret": a.secret.is_some(),
            "state": a.state,
            "limited_until": a.limited_until.filter(|_| a.limited()),
            "limited_why": a.limited_why.as_deref().filter(|_| a.limited()),
            "last_error": a.last_error,
            "five_hour": used("five_hour"),
            "seven_day": used("seven_day"),
            "usage_at": a.usage_at,
            "sessions": a.sessions,
            "window_minutes": a.window_minutes,
            "primary_of": primary_of,
            "fallback_of": fallback_of,
        }));
    }
    Ok(json!({"accounts": list, "colors": PROJECT_COLORS}))
}

fn owner_only(actor: Actor) -> Result<()> {
    ensure!(
        actor == Actor::Owner,
        "Claude accounts are the owner's alone: set them on the web UI"
    );
    Ok(())
}

/// What the owner may set on an account; `None` leaves a field as it is.
#[derive(Debug, Default, Clone)]
pub struct AccountEdit {
    pub name: Option<String>,
    pub kind: Option<String>,
    /// A new token or key (write-only).
    pub secret: Option<String>,
    pub label: Option<String>,
    pub color: Option<String>,
    /// `true` disables it, `false` puts it back to `ok` (also clearing a `failing`).
    pub disabled: Option<bool>,
    pub sessions: Option<String>,
    pub window_minutes: Option<i32>,
}

fn check_name(name: &str) -> Result<String> {
    let name = name.trim();
    ensure!(
        !name.is_empty() && name.chars().count() <= 40,
        "an account's name is 1-40 characters"
    );
    Ok(name.to_owned())
}

fn check_secret(kind: &str, secret: &str) -> Result<String> {
    let s = secret.trim();
    ensure!(
        !s.is_empty() && !s.contains(char::is_whitespace),
        "the token or key is one word with no spaces"
    );
    ensure!(s.len() <= 512, "that token or key is too long");
    if kind == API_KEY {
        ensure!(
            s.starts_with("sk-ant-"),
            "an Anthropic API key starts with sk-ant-"
        );
    }
    Ok(s.to_owned())
}

fn check_color(c: &str) -> Result<Option<String>> {
    let c = c.trim();
    if c.is_empty() {
        return Ok(None);
    }
    ensure!(
        PROJECT_COLORS.contains(&c),
        "{c:?} is not a colour; pick one of {}",
        PROJECT_COLORS.join(", ")
    );
    Ok(Some(c.to_owned()))
}

/// "07:00,12:00" as the roadmap reads it (empty: the fleet's own windows).
fn check_sessions(s: &str) -> Result<Option<String>> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(None);
    }
    crate::config::parse_sessions(s).context("windows are start times like 07:00,12:00,17:00")?;
    Ok(Some(s.to_owned()))
}

/// Adds an account (`token` or `api_key`; there is one Personal, made by the migration).
pub async fn create(o: &Arc<Orchestrator>, actor: Actor, e: AccountEdit) -> Result<AccountRow> {
    owner_only(actor)?;
    let name = check_name(e.name.as_deref().unwrap_or_default())?;
    let kind = e.kind.as_deref().unwrap_or(TOKEN).trim().to_owned();
    ensure!(
        kind == TOKEN || kind == API_KEY,
        "an account is a token (claude setup-token) or an api_key"
    );
    let secret = check_secret(&kind, e.secret.as_deref().unwrap_or_default())?;
    let color = match &e.color {
        Some(c) => check_color(c)?,
        None => None,
    };
    let sessions = match &e.sessions {
        Some(s) => check_sessions(s)?,
        None => None,
    };
    let row: AccountRow = sqlx::query_as(
        "insert into claude_accounts (name, kind, secret, label, color, sessions, window_minutes)
         values ($1, $2, $3, $4, $5, $6, $7) returning *",
    )
    .bind(&name)
    .bind(&kind)
    .bind(o.vault.encrypt(&secret))
    .bind(e.label.as_deref().map(str::trim).filter(|l| !l.is_empty()))
    .bind(color)
    .bind(sessions)
    .bind(e.window_minutes.filter(|m| *m > 0))
    .fetch_one(&o.db)
    .await
    .map_err(|err| match err {
        sqlx::Error::Database(d) if d.is_unique_violation() => {
            anyhow::anyhow!("there is already an account named {name}")
        }
        other => other.into(),
    })?;
    o.audit(
        actor.audit_name(),
        "account.create",
        json!({"account": row.name, "kind": row.kind}),
    )
    .await;
    Ok(row)
}

/// Changes an account. A new secret clears `failing` (the owner replaced what was refused).
pub async fn update(
    o: &Arc<Orchestrator>,
    actor: Actor,
    id: i64,
    e: AccountEdit,
) -> Result<String> {
    owner_only(actor)?;
    let a = get(o, id)
        .await?
        .with_context(|| format!("no account {id}"))?;
    let name = match &e.name {
        Some(n) if !a.is_personal() => check_name(n)?,
        Some(n) if n.trim() != a.name => bail!("Personal keeps its name"),
        _ => a.name.clone(),
    };
    let secret = match &e.secret {
        Some(s) if !s.trim().is_empty() => {
            ensure!(
                !a.is_personal(),
                "Personal is the node's own login: it has no token"
            );
            Some(o.vault.encrypt(&check_secret(&a.kind, s)?))
        }
        _ => None,
    };
    let color = match &e.color {
        Some(c) => check_color(c)?,
        None => a.color.clone(),
    };
    let label = match &e.label {
        Some(l) => Some(l.trim().to_owned()).filter(|l| !l.is_empty()),
        None => a.label.clone(),
    };
    let sessions = match &e.sessions {
        Some(s) => check_sessions(s)?,
        None => a.sessions.clone(),
    };
    let window = match e.window_minutes {
        Some(m) if m > 0 => Some(m),
        Some(_) => None,
        None => a.window_minutes,
    };
    let state = match e.disabled {
        Some(true) => {
            ensure!(
                !a.is_personal(),
                "Personal cannot be disabled: it is the node's own login"
            );
            "disabled".to_owned()
        }
        Some(false) => "ok".to_owned(),
        None if secret.is_some() && a.state == "failing" => "ok".to_owned(),
        None => a.state.clone(),
    };
    sqlx::query(
        "update claude_accounts set name = $2, secret = coalesce($3, secret), label = $4, color = $5,
                sessions = $6, window_minutes = $7, state = $8,
                last_error = case when $3 is not null or $8 = 'ok' then null else last_error end,
                updated_at = now()
         where id = $1",
    )
    .bind(id)
    .bind(&name)
    .bind(secret.as_ref())
    .bind(&label)
    .bind(&color)
    .bind(&sessions)
    .bind(window)
    .bind(&state)
    .execute(&o.db)
    .await
    .map_err(|err| match err {
        sqlx::Error::Database(d) if d.is_unique_violation() => {
            anyhow::anyhow!("there is already an account named {name}")
        }
        other => other.into(),
    })?;
    o.audit(
        actor.audit_name(),
        "account.update",
        json!({"account": name, "secret_replaced": secret.is_some(), "state": state}),
    )
    .await;
    push_guard(o).await;
    // A working login again (a new token, or put back from failing or disabled): what a refusal
    // cut off carries on now rather than whenever something next wakes it.
    if state == "ok" && (secret.is_some() || a.state != "ok") {
        resume_fixed(o, &a).await?;
    } else {
        crate::tasks::dispatch_queued(o).await;
    }
    Ok(format!("{name} saved"))
}

/// Removes an account no project uses. Personal stays.
pub async fn delete(o: &Arc<Orchestrator>, actor: Actor, id: i64) -> Result<String> {
    owner_only(actor)?;
    let a = get(o, id)
        .await?
        .with_context(|| format!("no account {id}"))?;
    ensure!(
        !a.is_personal(),
        "Personal is the node's own login: it cannot be removed"
    );
    let users: Vec<String> = sqlx::query_scalar(
        "select slug from projects where claude_account = $1 or claude_fallback = $1 order by slug",
    )
    .bind(id)
    .fetch_all(&o.db)
    .await?;
    ensure!(
        users.is_empty(),
        "{} is used by {}: choose another account there first",
        a.name,
        users.join(", ")
    );
    sqlx::query("delete from claude_accounts where id = $1")
        .bind(id)
        .execute(&o.db)
        .await?;
    o.audit(
        actor.audit_name(),
        "account.delete",
        json!({"account": a.name}),
    )
    .await;
    Ok(format!("{} removed", a.name))
}

/// The owner sets a project's primary (`None`: Personal) and fallback (`None`: none).
pub async fn set_project(
    o: &Arc<Orchestrator>,
    actor: Actor,
    slug: &str,
    primary: Option<i64>,
    fallback: Option<i64>,
) -> Result<String> {
    owner_only(actor)?;
    let p = crate::tasks::project(o, slug).await?;
    let personal = personal(o).await?;
    // Personal as the primary is stored as null, as every project was before accounts.
    let primary = primary.filter(|id| *id != personal.id);
    for id in primary.iter().chain(fallback.iter()) {
        ensure!(get(o, *id).await?.is_some(), "there is no account {id}");
    }
    ensure!(
        fallback != Some(primary.unwrap_or(personal.id)),
        "the fallback must be another account than the primary"
    );
    sqlx::query("update projects set claude_account = $2, claude_fallback = $3 where slug = $1")
        .bind(&p.slug)
        .bind(primary)
        .bind(fallback)
        .execute(&o.db)
        .await?;
    let accounts = for_project(o, &p.slug).await?;
    o.audit(
        actor.audit_name(),
        "project.accounts",
        json!({"project": p.slug, "primary": accounts.primary.name,
               "fallback": accounts.fallback.as_ref().map(|f| f.name.clone())}),
    )
    .await;
    push_guard(o).await;
    close_disallowed(o, &p.slug, &accounts, personal.id).await?;
    // Work a refused login cut off waits for a fix; another account is one too.
    sqlx::query(
        "update wakeups set fires_at = now()
          where state = 'armed' and created_by = $2 and note = $3
            and task_id in (select id from tasks where project = $1)",
    )
    .bind(&p.slug)
    .bind(crate::wakeups::BY_ORCHESTRATOR)
    .bind(FIXED_NOTE)
    .execute(&o.db)
    .await?;
    crate::tasks::dispatch_queued(o).await;
    Ok(match &accounts.fallback {
        Some(f) => format!(
            "{} runs under {}, falling back to {}",
            p.slug,
            accounts.primary.label_text(),
            f.label_text()
        ),
        None => format!("{} runs under {}", p.slug, accounts.primary.label_text()),
    })
}

/// After the owner changed a project's accounts: its live sessions signed in with an account it
/// no longer allows are closed gracefully (a process's login cannot change), and each carries on
/// shortly under one it allows. Personal is allowed only when it is the new primary or fallback; a
/// run with no account recorded ran on the node's login, which is Personal.
async fn close_disallowed(
    o: &Arc<Orchestrator>,
    slug: &str,
    accounts: &ProjectAccounts,
    personal_id: i64,
) -> Result<()> {
    let allowed: Vec<i64> = std::iter::once(&accounts.primary)
        .chain(accounts.fallback.as_ref())
        .map(|a| a.id)
        .collect();
    let live: Vec<(String, Option<i64>)> = sqlx::query_as(
        "select t.id, r.claude_account from tasks t join runs r on r.run_id = t.run_id
          where t.project = $1 and t.running",
    )
    .bind(slug)
    .fetch_all(&o.db)
    .await?;
    for (id, ran) in live {
        if allowed.contains(&ran.unwrap_or(personal_id)) {
            continue;
        }
        let lock = o.task_lock(&id);
        let _held = lock.lock().await;
        let Some(t) = o.task(&id).await? else {
            continue;
        };
        if !applies(&t) || !t.running {
            continue;
        }
        tracing::info!(task = %t.id, "closing a session whose Claude account its project no longer allows");
        close_session(o, &t)?;
        // A planner's session is its planner's to carry on (nudged, or handed to the brain),
        // never woken into a queue an older release would run.
        if !t.is_estimate() {
            crate::usage::resume_at(
                o,
                &t,
                Utc::now() + chrono::Duration::seconds(SWITCH_AFTER_SECS),
                CHANGED_NOTE,
            )
            .await?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- the node's guard

/// The projects a node must run only under named accounts.
pub async fn guard_list(o: &Orchestrator) -> Result<Vec<fleet_proto::ProjectAccount>> {
    let slugs: Vec<String> = sqlx::query_scalar(
        "select slug from projects where claude_account is not null or claude_fallback is not null order by slug",
    )
    .fetch_all(&o.db)
    .await?;
    let mut out = Vec::new();
    for slug in slugs {
        if let Some(allowed) = for_project(o, &slug).await?.guarded() {
            out.push(fleet_proto::ProjectAccount {
                project: slug,
                allowed,
            });
        }
    }
    Ok(out)
}

/// Sends the guard to one node, if it reads it.
pub async fn send_guard(o: &Orchestrator, peer: EndpointId, app_version: &str) {
    if !fleet_proto::node_is_current(app_version) || !o.server.is_connected(peer) {
        return;
    }
    match guard_list(o).await {
        Ok(list) => o.server.send(peer, Body::ProjectAccounts(list)),
        Err(e) => tracing::warn!("reading the accounts guard failed: {e:#}"),
    }
}

/// Sends the guard to every connected node on this release, after any change.
pub async fn push_guard(o: &Orchestrator) {
    let nodes: Vec<(String, String)> =
        match sqlx::query_as("select id, app_version from nodes where online")
            .fetch_all(&o.db)
            .await
        {
            Ok(n) => n,
            Err(e) => {
                tracing::warn!("listing nodes for the accounts guard failed: {e:#}");
                return;
            }
        };
    for (id, version) in nodes {
        if let Ok(peer) = id.parse::<EndpointId>() {
            send_guard(o, peer, &version).await;
        }
    }
}

// ---------------------------------------------------------------- limits

/// The account a run signed in with, when it is not Personal.
pub async fn of_run(o: &Orchestrator, run_id: &str) -> Result<Option<AccountRow>> {
    let id: Option<i64> = sqlx::query_scalar("select claude_account from runs where run_id = $1")
        .bind(run_id)
        .fetch_optional(&o.db)
        .await?
        .flatten();
    Ok(match id {
        Some(id) => get(o, id).await?.filter(|a| !a.is_personal()),
        None => None,
    })
}

/// Whether a failed turn's text says an API key ran out of credit (Anthropic's "Your credit
/// balance is too low to access the Anthropic API"; not verified against a real empty key yet).
pub fn is_credit_message(text: &str) -> bool {
    text.to_lowercase().contains("credit balance")
}

/// Whether a failed turn's text says the account's login was refused: a bad or expired token or
/// key, which the owner has to replace (not verified against every wording).
pub fn is_auth_message(text: &str) -> bool {
    let t = text.to_lowercase();
    t.contains("invalid api key")
        || t.contains("invalid x-api-key")
        || t.contains("authentication_error")
        || t.contains("oauth token has expired")
        || (t.contains("401") && (t.contains("auth") || t.contains("token")))
}

/// A `rate_limit_event` of a run that signed in with account `a`.
pub async fn event(
    o: &Arc<Orchestrator>,
    a: &AccountRow,
    run_id: &str,
    info: &Value,
) -> Result<()> {
    sqlx::query("update claude_accounts set usage = $2, usage_at = now() where id = $1")
        .bind(a.id)
        .bind(sqlx::types::Json(info))
        .execute(&o.db)
        .await?;
    let overage = info["isUsingOverage"] == json!(true);
    match info["status"].as_str() {
        Some("rejected") if !overage => {
            let until = crate::usage::reset_of(info).unwrap_or_else(crate::usage::unknown_reset);
            // The account is out whichever run says so, but only the task's current run may
            // close its session or wake it: a replaced run's late event is history (as `core`
            // treats a turn's end).
            let task = run_task(o, run_id)
                .await?
                .filter(|t| t.run_id.as_deref() == Some(run_id));
            hit(o, a, until, "usage", task.as_ref()).await
        }
        Some("allowed" | "allowed_warning") if !crate::usage::any_rejected(info) => {
            lift(o, a).await
        }
        _ => Ok(()),
    }
}

async fn run_task(o: &Orchestrator, run_id: &str) -> Result<Option<TaskRow>> {
    let task: Option<String> = sqlx::query_scalar("select task_id from runs where run_id = $1")
        .bind(run_id)
        .fetch_optional(&o.db)
        .await?;
    Ok(match task {
        Some(t) => o.task(&t).await?,
        None => None,
    })
}

/// The `result` line that ends a turn of a run under account `a`.
pub async fn turn_ended(
    o: &Arc<Orchestrator>,
    a: &AccountRow,
    task: Option<&TaskRow>,
    line: &Value,
) -> Result<()> {
    if line["is_error"] != json!(true) {
        return Ok(());
    }
    let text = line["result"].as_str().unwrap_or("");
    if is_credit_message(text) {
        let until = Utc::now() + chrono::Duration::minutes(CREDIT_RETRY_MINUTES);
        return hit(o, a, until, "credit", task).await;
    }
    if crate::usage::is_limit_message(text) || a.limited() {
        let until = crate::usage::reset_in_message(text)
            .or(a.limited_until.filter(|_| a.limited()))
            .or_else(|| a.usage.as_ref().and_then(|u| crate::usage::reset_of(&u.0)))
            .unwrap_or_else(crate::usage::unknown_reset);
        return hit(o, a, until, "usage", task).await;
    }
    if is_auth_message(text) {
        return failing(o, a, text, task).await;
    }
    Ok(())
}

/// Account `a` refused a run's login: it is `failing` until the owner replaces the token, and the
/// owner hears once (this one they have to act on).
async fn failing(
    o: &Arc<Orchestrator>,
    a: &AccountRow,
    text: &str,
    task: Option<&TaskRow>,
) -> Result<()> {
    let fresh = sqlx::query(
        "update claude_accounts set state = 'failing', last_error = $2, updated_at = now()
         where id = $1 and state = 'ok'",
    )
    .bind(a.id)
    .bind(crate::chat::clip(text, 300))
    .execute(&o.db)
    .await?
    .rows_affected()
        == 1;
    if fresh {
        o.audit(
            "orchestrator",
            "account.failing",
            json!({"account": a.name, "error": crate::chat::clip(text, 300)}),
        )
        .await;
        tell_owner(
            o,
            format!(
                "⚠️ The Claude account <b>{}</b> was refused: {}. Replace its token on the Integrations page; its projects use their fallback meanwhile, or wait.",
                esc(&a.label_text()),
                esc(&crate::chat::clip(text, 200))
            ),
            Notify::Sound,
        );
        push_guard(o).await;
    }
    if let Some(task) = task {
        carry_on(o, task, None).await?;
    }
    Ok(())
}

/// Account `a` is out (of usage, or of credit) until `until`. The task whose turn was cut off
/// carries on at once under its project's fallback when that is usable, silently; otherwise it
/// carries on after the reset, and the owner hears once per limit.
pub async fn hit(
    o: &Arc<Orchestrator>,
    a: &AccountRow,
    until: DateTime<Utc>,
    why: &str,
    task: Option<&TaskRow>,
) -> Result<()> {
    let fresh = sqlx::query(
        "update claude_accounts set limited_until = $2, limited_at = now(), limited_why = $3
         where id = $1 and (limited_until is null or limited_until <= now())",
    )
    .bind(a.id)
    .bind(until)
    .bind(why)
    .execute(&o.db)
    .await?
    .rows_affected()
        == 1;
    if fresh {
        o.audit(
            "orchestrator",
            "claude.limit",
            json!({"account": a.name, "until": until, "why": why}),
        )
        .await;
    } else {
        sqlx::query(
            "update claude_accounts set limited_until = greatest(limited_until, $2) where id = $1",
        )
        .bind(a.id)
        .bind(until)
        .execute(&o.db)
        .await?;
    }
    let switched = match task {
        Some(task) => carry_on(o, task, Some(until)).await?,
        None => false,
    };
    // Heard only when work waits, once per limit: the task it cut off when that one could not
    // switch, or any project that needs this account and has no other usable now (whether or not
    // the reporting task switched). An account whose projects all have a usable fallback is
    // switched silently, as the owner asked.
    let task_waits = task.is_some_and(|t| waits_after_cut_off(t, switched));
    if fresh && (task_waits || waits_on(o, a).await?) {
        let what = if why == "credit" {
            "ran out of API credit"
        } else {
            "reached its Claude usage limit"
        };
        tell_owner(
            o,
            format!(
                "⏸ The Claude account <b>{}</b> {what}. Its projects with no other account wait until {}; work it cut off carries on then.",
                esc(&a.label_text()),
                esc(&crate::usage::local_time(o, until).await)
            ),
            Notify::Sound,
        );
    }
    crate::tasks::dispatch_queued(o).await;
    Ok(())
}

/// Whether some project that uses `a` (as its primary, or as its fallback while its primary is
/// out) and that a node online could run has no usable account there now, so its work waits.
async fn waits_on(o: &Orchestrator, a: &AccountRow) -> Result<bool> {
    let slugs: Vec<String> = sqlx::query_scalar(
        "select slug from projects where claude_account = $1 or claude_fallback = $1",
    )
    .bind(a.id)
    .fetch_all(&o.db)
    .await?;
    let nodes: Vec<NodeRow> = sqlx::query_as("select * from nodes where online")
        .fetch_all(&o.db)
        .await?;
    for slug in slugs {
        if project_waits(o, &slug, &nodes).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether project `slug` waits for an account: some node online could run it, but on none of
/// them can any of its accounts be used now. A project no node can run waits for a node, which
/// is not this notice's business.
async fn project_waits(o: &Orchestrator, slug: &str, nodes: &[NodeRow]) -> Result<bool> {
    let runnable: Vec<&NodeRow> = nodes.iter().filter(|n| n.can_run(slug)).collect();
    if runnable.is_empty() {
        return Ok(false);
    }
    let pa = for_project(o, slug).await?;
    Ok(!runnable.iter().any(|n| pa.pick(n).is_some()))
}

/// Whether work that needs node `node_id`'s own login (Personal) waits now that the node is out
/// of usage: a project that node could run, whose accounts include Personal, and that no node
/// online can run under any of its accounts now. Projects with a usable fallback (another
/// account, or Personal on another node) do not count: their work carries on, silently.
pub(crate) async fn node_waits(o: &Orchestrator, node_id: &str) -> Result<bool> {
    let nodes: Vec<NodeRow> = sqlx::query_as("select * from nodes where online")
        .fetch_all(&o.db)
        .await?;
    let Some(node) = nodes.iter().find(|n| n.id == node_id) else {
        return Ok(false);
    };
    let slugs: Vec<String> = sqlx::query_scalar("select slug from projects order by slug")
        .fetch_all(&o.db)
        .await?;
    for slug in slugs.iter().filter(|s| node.can_run(s)) {
        let pa = for_project(o, slug).await?;
        let uses_personal =
            pa.primary.is_personal() || pa.fallback.as_ref().is_some_and(|f| f.is_personal());
        if uses_personal && project_waits(o, slug, &nodes).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether a task whose turn a limit cut off waits for it (the owner hears of that): the owner's
/// work that did not switch to another account and is not over.
pub(crate) fn waits_after_cut_off(task: &TaskRow, switched: bool) -> bool {
    !switched && applies(task) && !task.is_estimate() && !crate::tasks::is_finished(task)
}

/// Whether a task can carry on at once under another of its project's accounts: it is past
/// planning (a planning session that ends ends its plan with it) and one of the accounts can be
/// used now on a node that can take its next run (only the node that holds its session, when it
/// has one: a resumed session runs nowhere else).
pub(crate) async fn can_switch(o: &Orchestrator, task: &TaskRow) -> Result<bool> {
    if !applies(task) || task.is_estimate() || !past_planning(task) {
        return Ok(false);
    }
    usable_now(o, task).await
}

fn past_planning(task: &TaskRow) -> bool {
    matches!(
        task.status.as_str(),
        crate::model::status::RUNNING | crate::model::status::WAITING
    )
}

async fn usable_now(o: &Orchestrator, task: &TaskRow) -> Result<bool> {
    let pa = for_project(o, &task.project).await?;
    let nodes: Vec<NodeRow> = sqlx::query_as("select * from nodes where online")
        .fetch_all(&o.db)
        .await?;
    let pinned = task.session_id.as_ref().and(task.node_id.as_deref());
    Ok(nodes.iter().any(|n| {
        pinned.is_none_or(|id| n.id == id) && n.can_run(&task.project) && pa.pick(n).is_some()
    }))
}

/// Closes a task's live session on purpose, as the node's idle watchdog would: its exit is a
/// rest whatever its exit code (a cut-off CLI may exit with an error), never a failure that
/// would end the task and drop the wakeup armed to carry it on (see `core`'s `Exited`).
pub(crate) fn close_session(o: &Orchestrator, task: &TaskRow) -> Result<()> {
    if let (true, Some(run)) = (task.running, &task.run_id) {
        o.closing_on_purpose(run);
        crate::tasks::stop_run(o, task, true)?;
    }
    Ok(())
}

/// The task a limit (or a refused login) cut off: woken at once to carry on under its project's
/// fallback when that is usable now, else after `until`, or, for a refused login (no `until`),
/// once the owner fixes the account ([`resume_fixed`]). Returns whether it switched.
///
/// Claude keeps a cut-off session open, still signed in with the login that ran out: a text
/// delivered to it would be cut off again. So a switch closes it first (on purpose, see
/// [`close_session`]; it loses nothing), and the wake starts a new run under the other account.
/// Not while it plans: a planning session that ends ends its plan with it, so that one waits for
/// the reset. A session whose login was refused is closed in any state, since only a new process
/// can sign in with the token the owner puts in its place.
pub(crate) async fn carry_on(
    o: &Arc<Orchestrator>,
    task: &TaskRow,
    until: Option<DateTime<Utc>>,
) -> Result<bool> {
    if !applies(task) || task.is_estimate() {
        return Ok(false);
    }
    let fresh = o.task(&task.id).await?.unwrap_or_else(|| task.clone());
    if can_switch(o, &fresh).await? {
        close_session(o, &fresh)?;
        crate::usage::resume_at(
            o,
            task,
            Utc::now() + chrono::Duration::seconds(SWITCH_AFTER_SECS),
            SWITCH_NOTE,
        )
        .await?;
        return Ok(true);
    }
    match until {
        Some(until) => {
            crate::usage::resume_at(
                o,
                task,
                until + chrono::Duration::seconds(crate::usage::RESUME_AFTER_RESET_SECS),
                crate::usage::RESUME_NOTE,
            )
            .await?
        }
        None => {
            // Even while it plans: a process whose login was refused can never work again,
            // and a text delivered to it once the owner fixed the account would only be
            // refused again.
            close_session(o, &fresh)?;
            crate::usage::resume_at(
                o,
                task,
                Utc::now() + chrono::Duration::days(FIXED_WAIT_DAYS),
                FIXED_NOTE,
            )
            .await?
        }
    }
    Ok(false)
}

/// What a task cut off by its account's limit is told when it carries on under the other one.
pub const SWITCH_NOTE: &str = "Your last turn was cut off by the Claude usage limit of the login \
     it ran under; it carries on now under another of the project's Claude accounts. Carry on from \
     where you stopped: check what you had already done first, since nothing after the cut-off \
     happened.";

/// How long a task cut off by a refused login waits for the owner to fix the account. Its wakeup
/// is how the fleet remembers it ([`resume_fixed`] brings it forward); after that it expires.
const FIXED_WAIT_DAYS: i64 = 30;

/// What a task cut off by a refused login is told once the owner fixed the account.
pub const FIXED_NOTE: &str = "Your last turn was cut off because the Claude account it ran under \
     was refused; the owner has fixed it now. Carry on from where you stopped: check what you had \
     already done first, since nothing after the cut-off happened.";

/// What a task whose session was closed because its project's accounts changed is told.
pub const CHANGED_NOTE: &str = "Your session was closed because the owner changed the Claude \
     account this project runs under; it carries on now under the new one. Carry on from where \
     you stopped: check what you had already done first.";

/// Account `a` works again (the owner replaced its token, or a Test passed): the tasks a refusal
/// cut off carry on now, and queued work is looked at again.
async fn resume_fixed(o: &Arc<Orchestrator>, a: &AccountRow) -> Result<()> {
    let woken = sqlx::query(
        "update wakeups set fires_at = now()
          where state = 'armed' and created_by = $2 and note = $3
            and task_id in (select t.id from tasks t join projects p on p.slug = t.project
                             where p.claude_account = $1 or p.claude_fallback = $1)",
    )
    .bind(a.id)
    .bind(crate::wakeups::BY_ORCHESTRATOR)
    .bind(FIXED_NOTE)
    .execute(&o.db)
    .await?
    .rows_affected();
    if woken > 0 {
        let o = o.clone();
        tokio::spawn(async move {
            if let Err(e) = crate::wakeups::run_due(&o).await {
                tracing::warn!("waking the tasks a refused account cut off failed: {e:#}");
            }
        });
    }
    crate::tasks::dispatch_queued(o).await;
    Ok(())
}

/// Lifts an account's limit before its time, when Claude says it may work again.
pub async fn lift(o: &Arc<Orchestrator>, a: &AccountRow) -> Result<()> {
    let lifted = sqlx::query(
        "update claude_accounts set limited_until = null
         where id = $1 and limited_until > now() and limited_why = 'usage'
           and coalesce(limited_at, '-infinity') < now() - interval '5 minutes'",
    )
    .bind(a.id)
    .execute(&o.db)
    .await?
    .rows_affected();
    if lifted > 0 {
        o.audit(
            "orchestrator",
            "claude.limit_reset",
            json!({"accounts": [a.name]}),
        )
        .await;
        crate::tasks::dispatch_queued(o).await;
    }
    Ok(())
}

/// From housekeeping: accounts whose limit has reset are usable again (silently: their projects
/// switch back on their next run), and queued work is looked at again.
pub async fn release_lapsed(o: &Arc<Orchestrator>) -> Result<()> {
    let names: Vec<String> = sqlx::query_scalar(
        "update claude_accounts set limited_until = null
         where limited_until <= now() returning name",
    )
    .fetch_all(&o.db)
    .await?;
    if names.is_empty() {
        return Ok(());
    }
    o.audit(
        "orchestrator",
        "claude.limit_reset",
        json!({"accounts": names}),
    )
    .await;
    crate::tasks::dispatch_queued(o).await;
    Ok(())
}

/// Records a run's account and, when it is not the one the task's previous run used, the switch.
pub async fn record_run(
    o: &Orchestrator,
    task: &TaskRow,
    run_id: &str,
    a: &AccountRow,
    pa: &ProjectAccounts,
) -> Result<()> {
    let before: Option<Option<i64>> = sqlx::query_scalar(
        "select claude_account from runs where task_id = $1 and run_id <> $2
         order by started_at desc limit 1",
    )
    .bind(&task.id)
    .bind(run_id)
    .fetch_optional(&o.db)
    .await?;
    sqlx::query("update runs set claude_account = $2 where run_id = $1")
        .bind(run_id)
        .bind(a.id)
        .execute(&o.db)
        .await?;
    // A run before accounts counts as Personal's.
    let personal_id = if a.is_personal() {
        Some(a.id)
    } else {
        personal(o).await.ok().map(|p| p.id)
    };
    if let Some(prev) = before {
        let prev = prev.or(personal_id);
        if prev != Some(a.id) {
            let from = match prev {
                Some(id) => get(o, id).await?.map(|r| r.name),
                None => None,
            };
            let why = if a.id == pa.primary.id {
                "the primary is usable again"
            } else {
                "the primary is out"
            };
            o.audit(
                "orchestrator",
                "claude.account_switch",
                json!({"task": task.id, "from": from, "to": a.name, "why": why}),
            )
            .await;
        }
    }
    Ok(())
}

fn tell_owner(o: &Arc<Orchestrator>, html: String, notify: Notify) {
    let o = o.clone();
    tokio::spawn(async move {
        if let Err(e) = o
            .chat
            .send(From::Orchestrator, None, &html, vec![], None, notify)
            .await
        {
            tracing::warn!("telling the owner about a Claude account failed: {e:#}");
        }
    });
}

// ---------------------------------------------------------------- Test

type Pending = Mutex<HashMap<String, tokio::sync::oneshot::Sender<fleet_proto::AccountTested>>>;

fn pending() -> &'static Pending {
    static P: OnceLock<Pending> = OnceLock::new();
    P.get_or_init(Default::default)
}

/// The owner's Test: a one-turn `claude -p` under the account on a current node (the given one,
/// else any online on this release), and what came back.
pub async fn test(
    o: &Arc<Orchestrator>,
    actor: Actor,
    id: i64,
    node: Option<&str>,
) -> Result<Value> {
    owner_only(actor)?;
    let a = get(o, id)
        .await?
        .with_context(|| format!("no account {id}"))?;
    let account = a
        .run_account(o)?
        .context("Personal is each node's own login: its usage shows on the Nodes page")?;
    let nodes: Vec<NodeRow> = sqlx::query_as("select * from nodes where online order by name")
        .fetch_all(&o.db)
        .await?;
    let target = nodes
        .iter()
        .filter(|n| node.is_none_or(|id| n.id == id || n.name == id))
        .find(|n| {
            fleet_proto::node_is_current(&n.app_version)
                && n.id
                    .parse::<EndpointId>()
                    .is_ok_and(|p| o.server.is_connected(p))
        })
        .context("no connected node on this release to test it on")?;
    let request = crate::web::random_token()[..12].to_owned();
    let (tx, rx) = tokio::sync::oneshot::channel();
    pending().lock().unwrap().insert(request.clone(), tx);
    o.server.send(
        target.id.parse()?,
        Body::AccountTest(Box::new(fleet_proto::AccountTest {
            id: request.clone(),
            account,
            model: o.cfg.watch_model.clone(),
        })),
    );
    let answer = tokio::time::timeout(Duration::from_secs(150), rx).await;
    pending().lock().unwrap().remove(&request);
    let answer = answer
        .context("the node did not answer in time")?
        .context("the test was dropped")?;
    let state = if answer.ok {
        // A working login clears a refusal the owner may have fixed elsewhere, and what that
        // refusal cut off carries on.
        let cleared = sqlx::query(
            "update claude_accounts set state = 'ok', last_error = null where id = $1 and state = 'failing'",
        )
        .bind(a.id)
        .execute(&o.db)
        .await?
        .rows_affected();
        if cleared > 0 {
            resume_fixed(o, &a).await?;
        }
        "ok"
    } else {
        "failed"
    };
    o.audit(
        actor.audit_name(),
        "account.test",
        json!({"account": a.name, "node": target.name, "ok": answer.ok}),
    )
    .await;
    Ok(
        json!({"node": target.name, "result": state, "detail": answer.detail,
              "source": answer.source}),
    )
}

/// A node's answer to a Test.
pub fn tested(t: fleet_proto::AccountTested) {
    if let Some(tx) = pending().lock().unwrap().remove(&t.id) {
        let _ = tx.send(t);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: i64, kind: &str) -> AccountRow {
        AccountRow {
            id,
            name: format!("a{id}"),
            kind: kind.into(),
            secret: (kind != PERSONAL).then(|| vec![1]),
            label: None,
            color: None,
            state: "ok".into(),
            limited_until: None,
            limited_at: None,
            limited_why: None,
            usage: None,
            usage_at: None,
            last_error: None,
            sessions: None,
            window_minutes: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    fn node(version: &str, limited: bool) -> NodeRow {
        NodeRow {
            id: "n".into(),
            name: "n".into(),
            os: "windows".into(),
            app_version: version.into(),
            online: true,
            last_seen: None,
            claude_command: sqlx::types::Json(vec!["claude".into()]),
            auth_mode: "default".into(),
            auth_secret: None,
            max_agents: 4,
            projects: sqlx::types::Json(vec![]),
            running: sqlx::types::Json(vec![]),
            incarnation: None,
            disk: None,
            disk_at: None,
            disk_state: "ok".into(),
            disk_levels: sqlx::types::Json(Default::default()),
            projects_root: None,
            claude_usage: None,
            claude_usage_at: None,
            claude_limited_until: limited.then(|| Utc::now() + chrono::Duration::hours(1)),
            clonable: vec![],
        }
    }

    #[test]
    fn the_primary_first_then_the_fallback_then_nothing() {
        let current = fleet_proto::BUILD_VERSION;
        let mut pa = ProjectAccounts {
            primary: row(2, TOKEN),
            fallback: Some(row(1, PERSONAL)),
        };
        let n = node(current, false);
        assert_eq!(pa.pick(&n).map(|a| a.id), Some(2));
        pa.primary.limited_until = Some(Utc::now() + chrono::Duration::hours(1));
        assert_eq!(pa.pick(&n).map(|a| a.id), Some(1), "out: the fallback");
        assert_eq!(
            pa.pick(&node(current, true)).map(|a| a.id),
            None,
            "both out"
        );
        // Back after the reset, with nothing done: the next run uses the primary again.
        pa.primary.limited_until = Some(Utc::now() - chrono::Duration::minutes(1));
        assert_eq!(pa.pick(&n).map(|a| a.id), Some(2));
        // An older node cannot sign in with an account (it ignores the field): Personal only.
        assert_eq!(pa.pick(&node("v0.0.1", false)).map(|a| a.id), Some(1));
        pa.primary.state = "disabled".into();
        assert_eq!(pa.pick(&n).map(|a| a.id), Some(1));
    }

    #[test]
    fn only_a_project_without_personal_is_guarded() {
        let pa = ProjectAccounts {
            primary: row(2, TOKEN),
            fallback: None,
        };
        assert_eq!(pa.guarded(), Some(vec!["a2".to_owned()]));
        let pa = ProjectAccounts {
            primary: row(2, TOKEN),
            fallback: Some(row(3, API_KEY)),
        };
        assert_eq!(pa.guarded(), Some(vec!["a2".to_owned(), "a3".to_owned()]));
        let pa = ProjectAccounts {
            primary: row(2, TOKEN),
            fallback: Some(row(1, PERSONAL)),
        };
        assert_eq!(pa.guarded(), None, "Personal is allowed: nothing to guard");
    }

    #[test]
    fn credit_and_refusals_are_told_apart_from_limits() {
        assert!(is_credit_message(
            "Your credit balance is too low to access the Anthropic API."
        ));
        assert!(!is_credit_message(
            "Claude AI usage limit reached|1795483800"
        ));
        assert!(is_auth_message("Invalid API key · Please run /login"));
        assert!(is_auth_message(
            "API Error: 401 {\"type\":\"error\",\"error\":{\"type\":\"authentication_error\"}}"
        ));
        assert!(!is_auth_message("Execution error"));
    }
}
