//! Orchestrator settings, from the environment (see `deploy/.env.example`).

use anyhow::{Context, Result};

#[derive(Debug, Clone)]
pub struct Config {
    /// `https://fleet.example.com`, used for magic links. No trailing slash.
    pub public_url: String,
    /// Telegram user id of the only person allowed to command the fleet.
    pub owner_id: i64,
    /// Default model for agents.
    pub model: String,
    /// Hindsight's API as the orchestrator reaches it (`http://hindsight:8888` in Compose).
    /// Agents use memory through the orchestrator, so only the orchestrator needs this.
    pub hindsight_url: Option<String>,
    /// Hindsight's API key, sent as a bearer token.
    pub hindsight_api_key: Option<String>,
    /// The project the brain session runs in (mapped on the VPS node, e.g. `fleet`).
    pub brain_project: String,
    /// How long magic links stay valid.
    pub magic_link_minutes: i64,
    /// Retention for transcripts, feed history and the audit log.
    pub retention_days: i64,
    /// Remind about unanswered blocking items after this many minutes.
    pub remind_after_minutes: i64,
    /// How many agents **of one role** a project may have, so its tasks run side by side
    /// instead of queueing behind a single specialist. The orchestrator adds one when a task
    /// would otherwise wait and a node has room; `1` keeps a project's work strictly serial.
    ///
    /// Per role, not per project, because the roles do different jobs: a project is still free
    /// to have an implementor, a reviewer and a tester without any of them crowding out another.
    pub max_agents_per_project: i64,
    /// Delete a finished task's topic once it has been quiet this long, so the forum does not
    /// fill up with work that is over. `0` keeps every topic for ever.
    pub delete_topics_after_minutes: i64,
    /// When a node's free disk space warns the owner and when it holds new runs (see `disk`).
    pub disk: DiskLimits,
    /// The secretary's settings (see `secretary`).
    pub secretary: SecretaryConfig,
    /// The daily retrospective's settings (see `retro`).
    pub retro: RetroConfig,
    /// Models and effort levels the brain may choose for a task (the owner's own settings on
    /// the web may use any valid value).
    pub allowed_models: Vec<String>,
    pub allowed_efforts: Vec<String>,
    /// The nightly archive of finished tasks (see `archive`).
    pub archive: ArchiveConfig,
    /// The largest file a task may carry as an attachment (see `attachments`).
    pub attachment_max_bytes: i64,
    /// The most bytes all of one task's files may add up to, uploads in progress included.
    pub attachment_task_max_bytes: i64,
    /// A run that has written nothing for this many minutes in the middle of a turn is reported
    /// to the owner as possibly stuck (see `stuck`). `0` turns the warning off.
    pub run_silent_warn_minutes: i64,
    /// ...and stopped after this many. `0` never stops one.
    pub run_silent_stop_minutes: i64,
    /// A worker's or feature owner's session whose context has grown to this many tokens is
    /// compacted before its next turn (see `compact`). `0` never compacts one.
    pub compact_at_tokens: i64,
    /// The same for the brain's session, lower: it is one conversation for months, and it stops
    /// following its instructions well before a window's end.
    pub brain_compact_at_tokens: i64,
    /// The same for the secretary's session, lower still: it goes on for months too, on a small
    /// model, and all it needs of what came before is in the database.
    pub secretary_compact_at_tokens: i64,
    /// The model a node asks whether a watch's condition in words holds (see `wakeups`): a small
    /// one, as it reads a status line and answers yes or no.
    pub watch_model: String,
    /// The roadmap: Jira sprints worked through by the fleet (see `roadmap`).
    pub roadmap: RoadmapConfig,
    /// The local copy of every connected Jira (see `jira_sync`).
    pub jira: JiraConfig,
    /// The local copy of the owner's Google Calendar (see `calendar`).
    pub calendar: CalendarConfig,
    /// Planner sessions: a read-only session per roadmap ticket that estimates it, and later
    /// reviews its own estimate (see `planner`).
    pub planner: PlannerConfig,
    pub triage: TriageConfig,
    /// Whether the brain may read the fleet's database itself, as a stopgap for a read the fleet
    /// has no command for yet (see `db_read`). On unless `FLEET_BRAIN_DB_READ` turns it off.
    pub brain_db_read: bool,
}

/// The triage session (see `triage`): what of the agents' requests needs the owner.
#[derive(Debug, Clone)]
pub struct TriageConfig {
    /// On by default (`FLEET_TRIAGE=off` turns it off); the owner's switch on the web, kept in
    /// `kv`, wins over this.
    pub enabled: bool,
    /// Its Claude model: Sonnet by default, a judge of requests, not a coder.
    pub model: String,
    /// Its effort.
    pub effort: String,
    /// How long a blocking item (a plan, a question, an agent's question) waits for triage to
    /// decide before the orchestrator shows it to the owner itself.
    pub deadline_minutes: i64,
    /// The same for an item nobody waits on (an `ask --fyi`, a reply draft).
    pub deadline_fyi_minutes: i64,
    /// At most this many batches an hour.
    pub turns_per_hour: i64,
    /// A batch waits this long after its newest event, so requests that come together go together.
    pub debounce_secs: i64,
}

impl TriageConfig {
    fn from_env() -> Result<Self> {
        let text = |name: &str| {
            std::env::var(name)
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        };
        let model = text("FLEET_TRIAGE_MODEL").unwrap_or_else(|| "sonnet".to_owned());
        crate::model::check_model_value("FLEET_TRIAGE_MODEL", &model)?;
        let effort = text("FLEET_TRIAGE_EFFORT").unwrap_or_else(|| "medium".to_owned());
        crate::model::check_effort(&effort).context("FLEET_TRIAGE_EFFORT")?;
        Ok(Self {
            enabled: !matches!(
                text("FLEET_TRIAGE").as_deref(),
                Some("0" | "off" | "false" | "no")
            ),
            model,
            effort,
            deadline_minutes: env_num("FLEET_TRIAGE_DEADLINE_MINUTES", 10).max(1),
            deadline_fyi_minutes: env_num("FLEET_TRIAGE_DEADLINE_FYI_MINUTES", 120).max(1),
            turns_per_hour: env_num("FLEET_TRIAGE_TURNS_PER_HOUR", 30).max(1),
            debounce_secs: env_num("FLEET_TRIAGE_DEBOUNCE_SECS", 20).max(0),
        })
    }

    pub fn test() -> Self {
        Self {
            // Off: every existing flow shows its items to the owner at once, as before; the
            // triage flow turns it on for itself (`kv`).
            enabled: false,
            model: "sonnet".into(),
            effort: "medium".into(),
            deadline_minutes: 10,
            deadline_fyi_minutes: 120,
            turns_per_hour: 30,
            // None: the end-to-end test sends what it made at once.
            debounce_secs: 0,
        }
    }
}

/// Planner sessions (see `planner`). Off by default: until they are turned on (once checked
/// against the real CLI), the brain estimates every ticket from its text, as before.
#[derive(Debug, Clone)]
pub struct PlannerConfig {
    pub enabled: bool,
    /// Its Claude model: the fleet's own unless set. Estimating reads code, and a wrong size
    /// costs more than the session does; `sonnet` is the cheaper choice.
    pub model: String,
    /// Its effort (`None`: Claude's own default).
    pub effort: Option<String>,
    /// At most this many tickets go to planner sessions in a day; the rest go to the brain.
    pub daily_cap: i64,
    /// How long a ticket waits for its planner (a free node, the session itself) before the
    /// brain estimates it instead, and how long the owner's sprint card waits for it.
    pub wait_minutes: i64,
    /// How long after the ticket's work is over its planner is asked to review its estimate.
    pub review_grace_minutes: i64,
    /// How long a review waits for the node that holds the planner's session before it starts
    /// a fresh session elsewhere.
    pub review_pin_hours: i64,
}

impl PlannerConfig {
    fn from_env(fleet_model: &str) -> Result<Self> {
        let text = |name: &str| {
            std::env::var(name)
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        };
        let model = text("FLEET_PLANNER_MODEL").unwrap_or_else(|| fleet_model.to_owned());
        crate::model::check_model_value("FLEET_PLANNER_MODEL", &model)?;
        // Unset is medium; set to empty (or `default`) leaves it to Claude.
        let effort = match std::env::var("FLEET_PLANNER_EFFORT") {
            Err(_) => Some("medium".to_owned()),
            Ok(v) if v.trim().is_empty() || v.trim() == "default" => None,
            Ok(v) => Some(v.trim().to_owned()),
        };
        if let Some(e) = &effort {
            crate::model::check_effort(e).context("FLEET_PLANNER_EFFORT")?;
        }
        Ok(Self {
            enabled: matches!(
                text("FLEET_PLANNER").as_deref(),
                Some("1" | "on" | "true" | "yes")
            ),
            model,
            effort,
            daily_cap: env_num("FLEET_PLANNER_DAILY_CAP", 20).max(0),
            wait_minutes: env_num("FLEET_PLANNER_WAIT_MINUTES", 90).max(1),
            review_grace_minutes: env_num("FLEET_PLANNER_REVIEW_GRACE_MINUTES", 60).max(0),
            review_pin_hours: env_num("FLEET_PLANNER_REVIEW_PIN_HOURS", 24).max(1),
        })
    }

    pub fn test() -> Self {
        Self {
            // Off, like a fresh install: the end-to-end test turns it on for itself.
            enabled: false,
            model: "sonnet".into(),
            effort: Some("medium".into()),
            daily_cap: 20,
            wait_minutes: 90,
            // None: the end-to-end test reviews work it has just finished.
            review_grace_minutes: 0,
            review_pin_hours: 24,
        }
    }
}

/// How the local copy of the owner's Google Calendar is kept (see `calendar`).
#[derive(Debug, Clone)]
pub struct CalendarConfig {
    /// How often each shown calendar reads what changed.
    pub sync_minutes: i64,
    /// How often everything in the window is read again, which is the only read that may drop an
    /// event the copy has and Google no longer lists.
    pub full_sync_hours: i64,
    /// The window kept: this many days back and ahead of today.
    pub past_days: i64,
    pub future_days: i64,
    /// The most events one calendar keeps from one read.
    pub max_events: usize,
}

impl CalendarConfig {
    fn from_env() -> Self {
        Self {
            sync_minutes: env_num("FLEET_GCAL_SYNC_MINUTES", 5).max(1),
            full_sync_hours: env_num("FLEET_GCAL_FULL_SYNC_HOURS", 24).max(1),
            past_days: env_num("FLEET_GCAL_PAST_DAYS", 90).clamp(7, 730),
            future_days: env_num("FLEET_GCAL_FUTURE_DAYS", 365).clamp(30, 1095),
            max_events: env_num("FLEET_GCAL_MAX_EVENTS", 5000).clamp(100, 50_000) as usize,
        }
    }

    pub fn test() -> Self {
        Self {
            sync_minutes: 5,
            full_sync_hours: 24,
            past_days: 90,
            future_days: 365,
            max_events: 5000,
        }
    }
}

/// How the local copy of Jira is kept (see `jira_sync`).
#[derive(Debug, Clone)]
pub struct JiraConfig {
    /// How often each account reads what changed.
    pub sync_minutes: i64,
    /// How often everything still open is read again, which is the only read that may mark a
    /// ticket gone.
    pub full_sync_hours: i64,
    /// The most tickets one project keeps.
    pub max_issues: usize,
    /// The most tickets per account whose commenters are read in one sync.
    pub comment_fetches: i64,
}

impl JiraConfig {
    fn from_env(roadmap_sync_minutes: i64) -> Self {
        Self {
            sync_minutes: env_num("FLEET_JIRA_SYNC_MINUTES", roadmap_sync_minutes).max(1),
            full_sync_hours: env_num("FLEET_JIRA_FULL_SYNC_HOURS", 6).max(1),
            max_issues: env_num("FLEET_JIRA_MAX_ISSUES", 1000).clamp(50, 20_000) as usize,
            comment_fetches: env_num("FLEET_JIRA_COMMENT_FETCHES", 10).clamp(0, 100),
        }
    }

    pub fn test() -> Self {
        Self {
            sync_minutes: 15,
            full_sync_hours: 6,
            max_issues: 1000,
            comment_fetches: 10,
        }
    }
}

/// The roadmap's calendar (see `roadmap`): days from today, each cut into Claude usage windows
/// that start at `sessions` (local time in `secretary.timezone`) and last `window_minutes`. What
/// one window can take is 100 (percent of its usage limit). How many days ahead a project plans is
/// its own setting (`projects.roadmap_days`); `days` is what that setting starts at.
#[derive(Debug, Clone)]
pub struct RoadmapConfig {
    /// Off: no Jira is read for it and nothing starts on its own. On by default; it does nothing
    /// for a project without a Jira key or with planning off, and nothing anywhere until the owner
    /// plans a ticket.
    pub enabled: bool,
    /// `FLEET_ROADMAP_DAYS`: what a project's Planning setting starts at when the owner switches
    /// it on (the project JSON's `roadmap_default_days`).
    pub days: i64,
    /// Window start times, as minutes after local midnight, ascending.
    pub sessions: Vec<u32>,
    pub window_minutes: u32,
    /// How often every project's tickets are read from the copy of Jira.
    pub sync_minutes: i64,
}

impl RoadmapConfig {
    fn from_env() -> Result<Self> {
        let sessions = std::env::var("FLEET_ROADMAP_SESSIONS")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "07:00,12:00,17:00".into());
        let sessions = parse_sessions(&sessions).context("FLEET_ROADMAP_SESSIONS")?;
        // The fleet's own sprints are gone: the roadmap plans days ahead, per project.
        for gone in ["FLEET_ROADMAP_SPRINT_DAYS", "FLEET_ROADMAP_START"] {
            if std::env::var(gone).is_ok_and(|v| !v.trim().is_empty()) {
                tracing::warn!(
                    "{gone} is no longer used: the roadmap plans days ahead per project \
                     (FLEET_ROADMAP_DAYS, and each project's Planning setting)"
                );
            }
        }
        Ok(Self {
            enabled: !matches!(
                std::env::var("FLEET_ROADMAP")
                    .ok()
                    .as_deref()
                    .map(str::trim),
                Some("0" | "off" | "false")
            ),
            days: env_num("FLEET_ROADMAP_DAYS", 7).clamp(1, crate::roadmap::MAX_DAYS),
            sessions,
            window_minutes: env_num("FLEET_ROADMAP_WINDOW_MINUTES", 300).clamp(30, 24 * 60) as u32,
            sync_minutes: env_num("FLEET_ROADMAP_SYNC_MINUTES", 15).max(1),
        })
    }

    pub fn test() -> Self {
        Self {
            enabled: true,
            days: 7,
            // One window a day, open all day: the end-to-end test is never between windows.
            sessions: vec![0],
            window_minutes: 24 * 60,
            sync_minutes: 15,
        }
    }
}

/// `07:00,12:00,17:00` as minutes after midnight, ascending and distinct.
pub fn parse_sessions(s: &str) -> Result<Vec<u32>> {
    let mut out = Vec::new();
    for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (h, m) = part
            .split_once(':')
            .with_context(|| format!("{part:?} is not a time like 07:00"))?;
        let (h, m): (u32, u32) = (h.trim().parse()?, m.trim().parse()?);
        anyhow::ensure!(h < 24 && m < 60, "{part:?} is not a time of day");
        out.push(h * 60 + m);
    }
    out.sort_unstable();
    out.dedup();
    anyhow::ensure!(
        !out.is_empty(),
        "name at least one window start, like 07:00"
    );
    Ok(out)
}

/// When finished tasks are moved out of sight (see `archive`).
#[derive(Debug, Clone)]
pub struct ArchiveConfig {
    /// The local time of day, as minutes after midnight in `timezone`. `None` turns the archive
    /// off.
    pub at_minute: Option<u32>,
    /// An IANA zone Postgres knows. Its own setting rather than `FLEET_TIMEZONE`, because the
    /// owner asked for 21:00 Kyiv time specifically and that must not move when the digest's
    /// zone does.
    pub timezone: String,
}

impl ArchiveConfig {
    fn from_env() -> Result<Self> {
        let at = std::env::var("FLEET_ARCHIVE_AT").unwrap_or_else(|_| "21:00".into());
        let timezone = std::env::var("FLEET_ARCHIVE_TIMEZONE")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Europe/Kyiv".into());
        Ok(Self {
            at_minute: parse_time_of_day(&at).context("FLEET_ARCHIVE_AT")?,
            timezone: timezone.trim().to_owned(),
        })
    }

    pub fn test() -> Self {
        // Off: the e2e drives the archive with its own clock, so the wall clock of whoever runs
        // the tests can never archive something a later step expects to find done.
        Self {
            at_minute: None,
            timezone: "Europe/Kyiv".into(),
        }
    }
}

/// `HH:MM` as minutes after midnight; `off` (or empty) is `None`.
pub fn parse_time_of_day(s: &str) -> Result<Option<u32>> {
    let s = s.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("off") {
        return Ok(None);
    }
    let (h, m) = s
        .split_once(':')
        .with_context(|| format!("{s:?} is not a time of day: HH:MM, or off"))?;
    let (h, m): (u32, u32) = (
        h.parse().with_context(|| format!("{s:?}: bad hour"))?,
        m.parse().with_context(|| format!("{s:?}: bad minute"))?,
    );
    anyhow::ensure!(
        h < 24 && m < 60,
        "{s:?} is not a time of day: HH:MM, or off"
    );
    Ok(Some(h * 60 + m))
}

/// 50 MiB unless `FLEET_ATTACHMENT_MAX_MB` says otherwise.
const DEFAULT_ATTACHMENT_MAX_MB: i64 = 50;
/// 200 MiB per task unless `FLEET_ATTACHMENT_TASK_MAX_MB` says otherwise: a few large files, and
/// a bound on what one task (or an agent gone wrong on it) can put in the database.
const DEFAULT_ATTACHMENT_TASK_MAX_MB: i64 = 200;

impl Config {
    /// Whether the brain may give a task this model and effort.
    pub fn check_allowed(&self, model: Option<&str>, effort: Option<&str>) -> Result<()> {
        if let Some(m) = model {
            anyhow::ensure!(
                self.allowed_models.iter().any(|a| a == m),
                "model {m:?} is not allowed; allowed: {} (FLEET_ALLOWED_MODELS)",
                self.allowed_models.join(", ")
            );
        }
        if let Some(e) = effort {
            anyhow::ensure!(
                self.allowed_efforts.iter().any(|a| a == e),
                "effort {e:?} is not allowed; allowed: {} (FLEET_ALLOWED_EFFORTS)",
                self.allowed_efforts.join(", ")
            );
        }
        Ok(())
    }
}

/// The models the brain may choose when the owner set none: the fleet's own and the cheaper
/// aliases (a pricier model per task is the owner's choice: they opt in).
fn default_allowed_models(fleet_model: &str) -> Vec<String> {
    let mut v = vec![fleet_model.to_owned()];
    for m in ["sonnet", "haiku"] {
        if !v.iter().any(|x| x == m) {
            v.push(m.to_owned());
        }
    }
    v
}

/// The effort levels the brain may choose when the owner set none: not the expensive ones.
const DEFAULT_ALLOWED_EFFORTS: [&str; 3] = ["low", "medium", "high"];

/// A comma-separated list from the environment; `default` only when the variable is unset (set
/// but empty is an empty list: nothing allowed).
fn env_list(name: &str, default: Vec<String>) -> Vec<String> {
    match std::env::var(name) {
        Ok(v) => v
            .split(',')
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect(),
        Err(_) => default,
    }
}

#[derive(Debug, Clone)]
pub struct SecretaryConfig {
    /// Claude model of the secretary session: a cheap one, as it reads every message.
    pub model: String,
    /// Messages to the owner personally (direct, group, a mention) wait until their conversation
    /// has been quiet this long before the secretary sees them (the owner may be answering)...
    /// This and the next three are defaults: the owner may set their own on the web (see
    /// `inbox_context::Batching`).
    pub debounce_secs: i64,
    /// ...but no longer than this.
    pub max_wait_secs: i64,
    /// Other traffic waits at most this long...
    pub batch_secs: i64,
    /// ...or until this many messages are waiting.
    pub batch_size: i64,
    /// At most this many messages are shown in one batch; the rest are counted per conversation.
    pub max_batch: i64,
    /// Batches per hour at most; more messages wait for the next hour.
    pub turns_per_hour: i64,
    /// Escalations to the brain per hour at most; more are refused (the secretary adds a todo).
    pub escalations_per_hour: i64,
    /// The daily digest's hour (0-23) in `timezone`; a negative one turns the digest off.
    pub digest_hour: i64,
    /// The owner's IANA time zone (`Europe/Kyiv`), for the digest and the times shown.
    pub timezone: String,
    /// How long messages of conversations not mapped to a project are kept.
    pub feed_retention_days: i64,
}

impl SecretaryConfig {
    fn from_env() -> Self {
        let text = |name: &str, default: &str| {
            std::env::var(name)
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| default.into())
        };
        Self {
            model: text("FLEET_SECRETARY_MODEL", "haiku"),
            debounce_secs: env_num("FLEET_SECRETARY_DEBOUNCE_SECS", 300).max(0),
            max_wait_secs: env_num("FLEET_SECRETARY_MAX_WAIT_SECS", 600).max(0),
            batch_secs: env_num("FLEET_SECRETARY_BATCH_SECS", 1800),
            batch_size: env_num("FLEET_SECRETARY_BATCH_SIZE", 50),
            max_batch: env_num("FLEET_SECRETARY_MAX_BATCH", 80),
            turns_per_hour: env_num("FLEET_SECRETARY_TURNS_PER_HOUR", 30),
            escalations_per_hour: env_num("FLEET_SECRETARY_ESCALATIONS_PER_HOUR", 10),
            digest_hour: env_num("FLEET_SECRETARY_DIGEST_HOUR", 9),
            timezone: text("FLEET_TIMEZONE", "UTC"),
            feed_retention_days: env_num("FLEET_FEED_RETENTION_DAYS", 90),
        }
    }

    pub fn test() -> Self {
        Self {
            model: "haiku".into(),
            debounce_secs: 300,
            max_wait_secs: 600,
            batch_secs: 1800,
            batch_size: 50,
            max_batch: 80,
            turns_per_hour: 30,
            escalations_per_hour: 10,
            digest_hour: 9,
            timezone: "UTC".into(),
            feed_retention_days: 90,
        }
    }
}

/// The daily retrospective (see `retro`): one careful run a day, so this is where a strong model
/// and a high effort are worth their price.
#[derive(Debug, Clone)]
pub struct RetroConfig {
    /// The hour (0-23) in `secretary.timezone` at which the day is reviewed. A negative hour
    /// turns the retrospective off, which is the default: it does nothing until the owner asks
    /// for it and has somewhere for its tasks to run.
    pub hour: i64,
    /// Its Claude model and effort.
    pub model: String,
    pub effort: String,
    /// At most this many proposals per run: a day's improvements the owner will actually read.
    pub max_proposals: i64,
    /// At most this many people records written per run (see `people`): enough for a day's
    /// colleagues, too few for a crafted message to rewrite the whole directory.
    pub max_people: i64,
    /// The project a proposal becomes a task in — the fleet's own source, never a product
    /// project. "Make task" refuses when it does not exist.
    pub project: String,
}

impl RetroConfig {
    fn from_env(fleet_model: &str) -> Self {
        let text = |name: &str, default: &str| {
            std::env::var(name)
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| default.into())
        };
        Self {
            hour: env_num("FLEET_RETRO_HOUR", -1),
            model: text("FLEET_RETRO_MODEL", fleet_model),
            effort: text("FLEET_RETRO_EFFORT", "high"),
            max_proposals: env_num("FLEET_RETRO_MAX_PROPOSALS", 3),
            max_people: env_num("FLEET_RETRO_MAX_PEOPLE", 30).max(0),
            project: text("FLEET_RETRO_PROJECT", "fleet-src"),
        }
    }

    pub fn test() -> Self {
        Self {
            // Off: the e2e forces a run itself, so no clock makes the test flaky.
            hour: -1,
            model: "opus".into(),
            effort: "high".into(),
            max_proposals: 2,
            // Small, so the end-to-end test can show the (cap + 1)th write refused.
            max_people: 3,
            project: "fleet-src".into(),
        }
    }
}

impl Config {
    pub fn from_env() -> Result<Self> {
        // A full model id, not the `opus` alias: an alias is resolved by whichever Claude CLI a
        // node happens to have, so the same task could run on different models on two machines,
        // and the fleet would have no way to say which. Pinned here, overridable per agent and
        // per task as before.
        let model = std::env::var("FLEET_MODEL").unwrap_or_else(|_| "claude-opus-5-5".into());
        crate::model::check_model_value("FLEET_MODEL", model.trim()).context(
            "FLEET_MODEL must be a Claude model name (an alias, an id, a Vertex or Bedrock id)",
        )?;
        let model = model.trim().to_owned();
        let allowed_models = env_list("FLEET_ALLOWED_MODELS", default_allowed_models(&model));
        let allowed_efforts = env_list(
            "FLEET_ALLOWED_EFFORTS",
            DEFAULT_ALLOWED_EFFORTS.map(str::to_owned).to_vec(),
        );
        for m in &allowed_models {
            crate::model::check_model_value("FLEET_ALLOWED_MODELS: model", m)?;
        }
        for e in &allowed_efforts {
            crate::model::check_effort(e).context("FLEET_ALLOWED_EFFORTS")?;
        }
        // The retrospective's and the planner's default model is the fleet's own.
        let model_for_retro = model.clone();
        let planner = PlannerConfig::from_env(&model)?;
        let roadmap = RoadmapConfig::from_env()?;
        Ok(Self {
            public_url: std::env::var("FLEET_PUBLIC_URL")
                .context("FLEET_PUBLIC_URL is required")?
                .trim_end_matches('/')
                .to_owned(),
            owner_id: std::env::var("TELEGRAM_OWNER_ID")
                .context("TELEGRAM_OWNER_ID is required")?
                .parse()
                .context("TELEGRAM_OWNER_ID must be a number")?,
            model,
            hindsight_url: std::env::var("HINDSIGHT_URL")
                .ok()
                .filter(|s| !s.is_empty())
                .map(|s| s.trim_end_matches('/').to_owned()),
            hindsight_api_key: std::env::var("HINDSIGHT_API_KEY")
                .ok()
                .filter(|s| !s.is_empty()),
            brain_project: std::env::var("FLEET_BRAIN_PROJECT").unwrap_or_else(|_| "fleet".into()),
            magic_link_minutes: env_num("FLEET_MAGIC_LINK_MINUTES", 60 * 24),
            retention_days: env_num("FLEET_RETENTION_DAYS", 90),
            remind_after_minutes: env_num("FLEET_REMIND_AFTER_MINUTES", 120),
            max_agents_per_project: env_num("FLEET_MAX_AGENTS_PER_PROJECT", 3).max(1),
            delete_topics_after_minutes: env_num("FLEET_TOPIC_DELETE_AFTER_MINUTES", 60),
            disk: DiskLimits::from_env(),
            secretary: SecretaryConfig::from_env(),
            retro: RetroConfig::from_env(&model_for_retro),
            allowed_models,
            allowed_efforts,
            archive: ArchiveConfig::from_env()?,
            // 1 MiB to 4 GiB: past that a file is not something to keep in the database.
            attachment_max_bytes: env_num("FLEET_ATTACHMENT_MAX_MB", DEFAULT_ATTACHMENT_MAX_MB)
                .clamp(1, 4096)
                * 1024
                * 1024,
            attachment_task_max_bytes: env_num(
                "FLEET_ATTACHMENT_TASK_MAX_MB",
                DEFAULT_ATTACHMENT_TASK_MAX_MB,
            )
            .clamp(1, 16384)
                * 1024
                * 1024,
            run_silent_warn_minutes: env_num("FLEET_RUN_SILENT_WARN_MINUTES", 30).max(0),
            run_silent_stop_minutes: env_num("FLEET_RUN_SILENT_STOP_MINUTES", 120).max(0),
            // 0 turns it off; anything else is at least `compact::MIN_TOKENS`.
            compact_at_tokens: match env_num("FLEET_COMPACT_AT_TOKENS", 700_000) {
                n if n <= 0 => 0,
                n => n.max(crate::compact::MIN_TOKENS),
            },
            brain_compact_at_tokens: match env_num("FLEET_BRAIN_COMPACT_AT_TOKENS", 300_000) {
                n if n <= 0 => 0,
                n => n.max(crate::compact::MIN_TOKENS),
            },
            secretary_compact_at_tokens: match env_num("FLEET_SECRETARY_COMPACT_AT_TOKENS", 150_000)
            {
                n if n <= 0 => 0,
                n => n.max(crate::compact::MIN_TOKENS),
            },
            watch_model: watch_model()?,
            roadmap: roadmap.clone(),
            jira: JiraConfig::from_env(roadmap.sync_minutes),
            calendar: CalendarConfig::from_env(),
            planner,
            triage: TriageConfig::from_env()?,
            brain_db_read: !matches!(
                std::env::var("FLEET_BRAIN_DB_READ")
                    .ok()
                    .map(|v| v.trim().to_ascii_lowercase())
                    .as_deref(),
                Some("0" | "off" | "false" | "no")
            ),
        })
    }

    /// Settings for tests.
    pub fn test() -> Self {
        Self {
            public_url: "https://fleet.test".into(),
            owner_id: 42,
            model: "opus".into(),
            hindsight_url: None,
            hindsight_api_key: Some("hk".into()),
            brain_project: "fleet".into(),
            magic_link_minutes: 60,
            retention_days: 90,
            remind_after_minutes: 120,
            max_agents_per_project: 3,
            // Off by default in tests: the one test that wants it sets its own value.
            delete_topics_after_minutes: 0,
            // Tiny, so the real nodes of the end-to-end test never hold anything on whatever disk
            // the test runs on; the disk flow reports sizes around these on purpose.
            disk: DiskLimits {
                low_bytes: 2 << 20,
                floor_bytes: 1 << 20,
            },
            secretary: SecretaryConfig::test(),
            retro: RetroConfig::test(),
            allowed_models: default_allowed_models("opus"),
            allowed_efforts: DEFAULT_ALLOWED_EFFORTS.map(str::to_owned).to_vec(),
            archive: ArchiveConfig::test(),
            // Small, so the e2e can show a file over the limit being refused without making one
            // of 50 MiB.
            attachment_max_bytes: 4 * 1024 * 1024,
            // Room for what the e2e attaches, and small enough to show the cap refusing.
            attachment_task_max_bytes: 9 * 1024 * 1024,
            run_silent_warn_minutes: 30,
            run_silent_stop_minutes: 120,
            // The default: the end-to-end test's scripted session reports a context above it.
            compact_at_tokens: 700_000,
            brain_compact_at_tokens: 300_000,
            secretary_compact_at_tokens: 150_000,
            watch_model: "claude-haiku-5-5".into(),
            roadmap: RoadmapConfig::test(),
            jira: JiraConfig::test(),
            calendar: CalendarConfig::test(),
            planner: PlannerConfig::test(),
            triage: TriageConfig::test(),
            brain_db_read: true,
        }
    }
}

/// Free disk space on a node below which the owner is warned (`low`) and below which no new task
/// run starts there (`floor`). Absolute sizes, not percentages: a percentage that suits a small
/// laptop disk would warn about a 2 TB disk with 100 GB free.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskLimits {
    pub low_bytes: u64,
    pub floor_bytes: u64,
}

impl Default for DiskLimits {
    fn default() -> Self {
        Self {
            low_bytes: 5 << 30,
            floor_bytes: 1 << 30,
        }
    }
}

impl DiskLimits {
    fn from_env() -> Self {
        // `0` turns a limit off. Clamped so the shift cannot overflow (a petabyte is plenty).
        let gb = |name: &str, default: i64| (env_num(name, default).clamp(0, 1 << 20) as u64) << 30;
        let floor_bytes = gb("FLEET_DISK_FLOOR_GB", 1);
        Self {
            // A warning that comes after the hold would warn about nothing new.
            low_bytes: gb("FLEET_DISK_LOW_GB", 5).max(floor_bytes),
            floor_bytes,
        }
    }
}

fn env_num(name: &str, default: i64) -> i64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// `FLEET_WATCH_MODEL`, Haiku by default: a full id, for the reason `FLEET_MODEL` is one.
fn watch_model() -> Result<String> {
    let model = std::env::var("FLEET_WATCH_MODEL")
        .ok()
        .map(|m| m.trim().to_owned())
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| "claude-haiku-5-5".into());
    crate::model::check_model_value("FLEET_WATCH_MODEL", &model)
        .context("FLEET_WATCH_MODEL must be a Claude model name")?;
    Ok(model)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_brain_chooses_within_the_allow_list() {
        let cfg = Config::test();
        assert!(cfg.check_allowed(None, None).is_ok());
        assert!(cfg.check_allowed(Some("opus"), Some("high")).is_ok());
        // The expensive efforts are the owner's to opt into.
        assert!(cfg.check_allowed(None, Some("max")).is_err());
        assert!(cfg.check_allowed(None, Some("xhigh")).is_err());
        assert!(cfg.check_allowed(Some("haiku"), Some("low")).is_ok());
        let e = cfg.check_allowed(Some("gpt-9"), None).unwrap_err();
        assert!(e.to_string().contains("not allowed") && e.to_string().contains("sonnet"));
        let narrow = Config {
            allowed_models: vec!["haiku".into()],
            allowed_efforts: vec!["low".into(), "medium".into()],
            ..Config::test()
        };
        assert!(narrow.check_allowed(Some("opus"), None).is_err());
        assert!(narrow.check_allowed(None, Some("high")).is_err());
        assert!(narrow.check_allowed(Some("haiku"), Some("medium")).is_ok());
        assert_eq!(
            default_allowed_models("claude-opus-4-1"),
            ["claude-opus-4-1", "sonnet", "haiku"]
        );
        assert_eq!(default_allowed_models("sonnet"), ["sonnet", "haiku"]);
    }

    #[test]
    fn a_time_of_day_is_hh_mm_or_off() {
        assert_eq!(parse_time_of_day("21:00").unwrap(), Some(21 * 60));
        assert_eq!(parse_time_of_day(" 07:05 ").unwrap(), Some(7 * 60 + 5));
        assert_eq!(parse_time_of_day("off").unwrap(), None);
        assert_eq!(parse_time_of_day("").unwrap(), None);
        for bad in ["24:00", "21:60", "21", "nine", "-1:00"] {
            assert!(parse_time_of_day(bad).is_err(), "{bad:?}");
        }
    }
}
