//! Ticket estimates: how hard a ticket is and how long it takes an agent, in story points.
//!
//! An estimate has two measures, kept apart because they are different things: **complexity**,
//! how hard the problem is to understand, design and untangle, and **effort**, how long an agent
//! works on it. Moving a computed value into a generated database column is little thought and a
//! lot of careful removal; a race in a lock is the other way round. Each is 1 to 5, and the two
//! make the **story points** (`points`, the Fibonacci number of their sum), so a ticket that is
//! both hard and long stands out and one that is neither stays small. With them come a forecast
//! of what the work will use (fresh tokens, agent working minutes) and the share of one
//! five-hour Claude window the roadmap's plan pours (`usage`, what `roadmap` plans with).
//!
//! Every estimate is kept (`ticket_estimates`), by the ticket rather than a sprint's roadmap
//! item, so the first one stays to be compared with what the work took, and a ticket keeps its
//! estimate from sprint to sprint. Who gives one: the brain, the owner on the roadmap page, and
//! the agent working on the ticket once its plan shows the size was wrong (`estimate_revise`, its
//! own ticket only); `Source::Planner` is for the read-only planner sessions still to come (see
//! `docs/plan.md`). Each is written with the roadmap's `usage` in one transaction, then audited.

use std::collections::HashMap;

use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::FromRow;

use crate::{chat::clip, core::Orchestrator};

/// Who gave an estimate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Planner,
    Brain,
    Owner,
    Worker,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Planner => "planner",
            Source::Brain => "brain",
            Source::Owner => "owner",
            Source::Worker => "worker",
        }
    }
}

/// Story points from complexity and effort (each 1 to 5): the Fibonacci number of their sum, so
/// 1+1 is 1, 3+2 is 3, 3+3 is 5, 4+4 is 13 and 5+5 is 21, which says "split it". The page has
/// the same table (`apps/web/src/components/fx/estimate.tsx`).
pub fn points(complexity: i16, effort: i16) -> i16 {
    const FIB: [i16; 9] = [1, 1, 2, 3, 5, 8, 13, 21, 21];
    let i = (complexity.clamp(1, 5) + effort.clamp(1, 5) - 2) as usize;
    FIB[i]
}

/// The share of one window an estimate pours when it names none: from its minutes (a window is
/// five hours of an agent working), else from its effort level. Calibrated against what tickets
/// took once there are reviews to learn from.
pub fn usage_for(effort: Option<i16>, minutes: Option<i32>) -> Option<i32> {
    if let Some(m) = minutes {
        return Some((m * 100 / 300).clamp(5, 1000));
    }
    effort.map(|e| match e {
        1 => 15,
        2 => 25,
        3 => 50,
        4 => 120,
        _ => 250,
    })
}

/// A new estimate, as whoever gives it says it.
#[derive(Clone, Debug, Default)]
pub struct NewEstimate {
    pub complexity: Option<i16>,
    pub effort: Option<i16>,
    pub tokens: Option<i64>,
    pub minutes: Option<i32>,
    pub usage: Option<i32>,
    pub confidence: Option<String>,
    pub rationale: Option<String>,
}

impl NewEstimate {
    /// From a tool call's or the page's JSON: `complexity`, `effort`, `tokens`, `minutes`,
    /// `usage`, `confidence`, and the rationale as `note` (or `rationale`).
    pub fn from_json(v: &Value) -> Result<Self> {
        let small = |k: &str| -> Result<Option<i16>> {
            v[k].as_i64()
                .map(|n| i16::try_from(n).with_context(|| format!("{k} is 1 to 5")))
                .transpose()
        };
        let int = |k: &str| -> Result<Option<i32>> {
            v[k].as_i64()
                .map(|n| i32::try_from(n).with_context(|| format!("{k} is too large")))
                .transpose()
        };
        Ok(Self {
            complexity: small("complexity")?,
            effort: small("effort")?,
            tokens: v["tokens"].as_i64(),
            minutes: int("minutes")?,
            usage: int("usage")?,
            confidence: v["confidence"].as_str().map(str::to_owned),
            rationale: v["note"]
                .as_str()
                .or(v["rationale"].as_str())
                .map(str::to_owned),
        })
    }

    fn check(&self) -> Result<()> {
        match (self.complexity, self.effort) {
            (Some(c), Some(e)) => ensure!(
                (1..=5).contains(&c) && (1..=5).contains(&e),
                "complexity and effort are 1 to 5"
            ),
            (None, None) => ensure!(
                self.usage.is_some(),
                "an estimate names complexity and effort (1 to 5), or at least the share of a window"
            ),
            _ => bail!("complexity and effort go together"),
        }
        if let Some(u) = self.usage {
            ensure!(
                (5..=1000).contains(&u),
                "the share of a window is 5 to 1000 percent"
            );
        }
        if let Some(t) = self.tokens {
            ensure!(
                (1_000..=50_000_000).contains(&t),
                "tokens is the forecast total, 1000 to 50 million"
            );
        }
        if let Some(m) = self.minutes {
            ensure!(
                (1..=10_000).contains(&m),
                "minutes is agent working time, 1 to 10000"
            );
        }
        if let Some(c) = &self.confidence {
            ensure!(
                ["low", "medium", "high"].contains(&c.as_str()),
                "confidence is low, medium or high"
            );
        }
        Ok(())
    }
}

/// Which ticket an estimate is for.
pub enum Target<'a> {
    /// A roadmap item, by id (the roadmap page).
    Item(i64),
    /// A ticket by key, in a project when known (an agent names the key).
    Key {
        project: Option<&'a str>,
        key: &'a str,
    },
}

#[derive(Debug, Clone, FromRow)]
pub struct EstimateRow {
    pub id: i64,
    pub project: String,
    pub jira_key: String,
    pub source: String,
    pub actor: String,
    pub task_id: Option<String>,
    pub complexity: Option<i16>,
    pub effort: Option<i16>,
    pub points: Option<i16>,
    pub tokens: Option<i64>,
    pub minutes: Option<i32>,
    pub usage: i32,
    pub confidence: Option<String>,
    pub rationale: Option<String>,
    pub created_at: DateTime<Utc>,
}

impl EstimateRow {
    pub fn json(&self) -> Value {
        json!({
            "id": self.id, "source": self.source, "actor": self.actor,
            "complexity": self.complexity, "effort": self.effort, "points": self.points,
            "tokens": self.tokens, "minutes": self.minutes, "usage": self.usage,
            "confidence": self.confidence, "rationale": self.rationale, "at": self.created_at,
        })
    }
}

/// The ticket a target names: its project and key. A key alone is looked up on the roadmap (the
/// current sprint and the ones after it), then in the fleet's copy of Jira.
async fn resolve(o: &Orchestrator, target: &Target<'_>) -> Result<(String, String)> {
    match target {
        Target::Item(id) => {
            sqlx::query_as("select project, jira_key from roadmap_items where id = $1")
                .bind(id)
                .fetch_optional(&o.db)
                .await?
                .with_context(|| format!("no roadmap item {id}"))
        }
        Target::Key { project, key } => {
            let key = key.trim().to_uppercase();
            let unknown = || {
                anyhow::anyhow!(
                    "{key} is not a ticket the fleet knows: not on the roadmap, not in its copy of Jira"
                )
            };
            if let Some(p) = project {
                let known: bool = sqlx::query_scalar(
                    "select exists(select 1 from jira_issues
                                    where project = $1 and jira_key = $2 and gone_at is null)
                         or exists(select 1 from roadmap_items where project = $1 and jira_key = $2)",
                )
                .bind(p)
                .bind(&key)
                .fetch_one(&o.db)
                .await?;
                if !known {
                    return Err(unknown());
                }
                return Ok((p.to_string(), key));
            }
            // By key alone: the roadmap's open sprints first (a key is on one project's roadmap
            // there, even where two projects share a Jira), then the copy of Jira.
            let s = crate::roadmap::current_sprint(o).await?;
            let on_roadmap: Vec<String> = sqlx::query_scalar(
                "select distinct project from roadmap_items
                  where jira_key = $1
                    and sprint_id in (select id from sprints
                                      where starts_on >= (select starts_on from sprints where id = $2))",
            )
            .bind(&key)
            .bind(s.id)
            .fetch_all(&o.db)
            .await?;
            let found = if on_roadmap.is_empty() {
                sqlx::query_scalar(
                    "select distinct project from jira_issues where jira_key = $1 and gone_at is null",
                )
                .bind(&key)
                .fetch_all(&o.db)
                .await?
            } else {
                on_roadmap
            };
            match found.as_slice() {
                [p] => Ok((p.clone(), key)),
                [] => Err(unknown()),
                _ => bail!("{key} is a ticket of more than one project; name it with --project"),
            }
        }
    }
}

/// Records an estimate and makes it the one the roadmap plans with, in one transaction: the
/// estimate row and the `usage` of the ticket's roadmap items in the current sprint and the
/// ones after it; then the audit. With `per_task`, the task may have given at most that many of
/// this source's estimates before, counted under a lock on the task so two calls at once cannot
/// both pass.
pub async fn record(
    o: &Orchestrator,
    target: Target<'_>,
    e: NewEstimate,
    source: Source,
    actor: &str,
    task_id: Option<&str>,
    per_task: Option<i64>,
) -> Result<EstimateRow> {
    e.check()?;
    let (project, key) = resolve(o, &target).await?;
    let points = match (e.complexity, e.effort) {
        (Some(c), Some(f)) => Some(points(c, f)),
        _ => None,
    };
    let usage = e
        .usage
        .or_else(|| usage_for(e.effort, e.minutes))
        .context("an estimate needs the share of a window, or its effort")?;
    let rationale = e
        .rationale
        .as_deref()
        .map(|r| clip(r.trim(), 2000))
        .filter(|r| !r.is_empty());
    let s = crate::roadmap::current_sprint(o).await?;
    let mut tx = o.db.begin().await?;
    if let (Some(cap), Some(task)) = (per_task, task_id) {
        sqlx::query("select pg_advisory_xact_lock(hashtext('estimate:' || $1))")
            .bind(task)
            .execute(&mut *tx)
            .await?;
        let given: i64 = sqlx::query_scalar(
            "select count(*) from ticket_estimates where task_id = $1 and source = $2",
        )
        .bind(task)
        .bind(source.as_str())
        .fetch_one(&mut *tx)
        .await?;
        ensure!(
            given < cap,
            "this task gave {given} estimates already, the most it may; tell the owner instead"
        );
    }
    let row: EstimateRow = sqlx::query_as(
        "insert into ticket_estimates (project, jira_key, source, actor, task_id, complexity,
                                       effort, points, tokens, minutes, usage, confidence, rationale)
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
         returning *",
    )
    .bind(&project)
    .bind(&key)
    .bind(source.as_str())
    .bind(actor)
    .bind(task_id)
    .bind(e.complexity)
    .bind(e.effort)
    .bind(points)
    .bind(e.tokens)
    .bind(e.minutes)
    .bind(usage)
    .bind(&e.confidence)
    .bind(&rationale)
    .fetch_one(&mut *tx)
    .await?;
    // What the owner reads beside the plan's number: the first line of the why.
    let note = rationale
        .as_deref()
        .and_then(|r| r.lines().next())
        .map(|l| clip(l, 200));
    sqlx::query(
        "update roadmap_items set usage = $3, usage_note = $4, estimated_by = $5
          where project = $1 and jira_key = $2
            and sprint_id in (select id from sprints
                              where starts_on >= (select starts_on from sprints where id = $6))",
    )
    .bind(&project)
    .bind(&key)
    .bind(usage)
    .bind(&note)
    .bind(actor)
    .bind(s.id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    o.audit(
        actor,
        "roadmap.estimate",
        json!({
            "issue": key, "project": project, "source": source.as_str(), "task": task_id,
            "usage": usage, "complexity": e.complexity, "effort": e.effort, "points": points,
        }),
    )
    .await;
    Ok(row)
}

/// A ticket's estimate now: the newest.
pub async fn current(o: &Orchestrator, project: &str, key: &str) -> Result<Option<EstimateRow>> {
    Ok(sqlx::query_as(
        "select * from ticket_estimates where project = $1 and jira_key = $2
          order by id desc limit 1",
    )
    .bind(project)
    .bind(key)
    .fetch_optional(&o.db)
    .await?)
}

/// Every estimate a ticket was given, oldest first.
pub async fn history(o: &Orchestrator, project: &str, key: &str) -> Result<Vec<EstimateRow>> {
    Ok(sqlx::query_as(
        "select * from ticket_estimates where project = $1 and jira_key = $2 order by id",
    )
    .bind(project)
    .bind(key)
    .fetch_all(&o.db)
    .await?)
}

/// The current estimate of each of these tickets, by (project, key): one query for a page.
pub async fn current_of(
    o: &Orchestrator,
    tickets: &[(String, String)],
) -> Result<HashMap<(String, String), EstimateRow>> {
    if tickets.is_empty() {
        return Ok(HashMap::new());
    }
    let projects: Vec<&str> = tickets.iter().map(|t| t.0.as_str()).collect();
    let keys: Vec<&str> = tickets.iter().map(|t| t.1.as_str()).collect();
    let rows: Vec<EstimateRow> = sqlx::query_as(
        "select distinct on (e.project, e.jira_key) e.*
           from ticket_estimates e
           join unnest($1::text[], $2::text[]) t(project, jira_key)
             on t.project = e.project and t.jira_key = e.jira_key
          order by e.project, e.jira_key, e.id desc",
    )
    .bind(&projects)
    .bind(&keys)
    .fetch_all(&o.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| ((r.project.clone(), r.jira_key.clone()), r))
        .collect())
}

/// The ticket a task works on, as the roadmap started or adopted it (`roadmap_items.task_id`,
/// which only the orchestrator writes; a link an agent added is a claim, not this).
pub async fn ticket_of_task(o: &Orchestrator, task_id: &str) -> Result<Option<(String, String)>> {
    Ok(sqlx::query_as(
        "select project, jira_key from roadmap_items where task_id = $1 order by id desc limit 1",
    )
    .bind(task_id)
    .fetch_optional(&o.db)
    .await?)
}

/// A line an agent reads back: what the estimate is now.
pub fn said(row: &EstimateRow) -> String {
    match (row.points, row.complexity, row.effort) {
        (Some(p), Some(c), Some(e)) => format!(
            "{} is now {p} point{} (complexity {c}, effort {e}), {}% of one window.",
            row.jira_key,
            if p == 1 { "" } else { "s" },
            row.usage
        ),
        _ => format!(
            "{} is now estimated at {}% of one window.",
            row.jira_key, row.usage
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn points_are_the_fibonacci_number_of_the_sum() {
        assert_eq!(points(1, 1), 1);
        assert_eq!(points(1, 2), 1);
        assert_eq!(points(2, 2), 2);
        assert_eq!(points(3, 2), 3);
        assert_eq!(points(3, 3), 5);
        assert_eq!(points(4, 3), 8);
        assert_eq!(points(4, 4), 13);
        assert_eq!(points(5, 4), 21);
        assert_eq!(points(5, 5), 21);
        // Out of range is held to the scale, never a panic.
        assert_eq!(points(0, 9), points(1, 5));
    }

    #[test]
    fn an_estimate_is_checked() {
        let ok = NewEstimate::from_json(&json!({"complexity": 3, "effort": 2})).unwrap();
        assert!(ok.check().is_ok());
        assert!(
            NewEstimate::from_json(&json!({"usage": 40}))
                .unwrap()
                .check()
                .is_ok()
        );
        for bad in [
            json!({"complexity": 3}),
            json!({"complexity": 6, "effort": 2}),
            json!({}),
            json!({"usage": 2}),
            json!({"complexity": 3, "effort": 2, "confidence": "sure"}),
            json!({"complexity": 3, "effort": 2, "tokens": 10}),
        ] {
            let e = NewEstimate::from_json(&bad).unwrap();
            assert!(e.check().is_err(), "{bad}");
        }
        assert!(NewEstimate::from_json(&json!({"complexity": 70000, "effort": 1})).is_err());
    }

    #[test]
    fn the_window_share_follows_minutes_then_effort() {
        assert_eq!(usage_for(Some(3), Some(150)), Some(50));
        assert_eq!(usage_for(Some(1), None), Some(15));
        assert_eq!(usage_for(None, Some(1)), Some(5));
        assert_eq!(usage_for(None, None), None);
    }
}
