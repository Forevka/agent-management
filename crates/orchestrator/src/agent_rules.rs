//! The owner's standing rules for agents: how they want the work done, for one project or for
//! every project ("always resolve the MR threads you finished"). Every agent session is given its
//! project's rules and the fleet-wide ones in its instructions, at every start and resume; the
//! brain gets them all, since it writes the briefs. The sealed sessions (the secretary, the
//! retrospective, a planner) do not: they follow their own instructions only.
//!
//! Before this the brain had nowhere to keep such a rule, and made a daily job of it (Q-120). A
//! habit is for something the fleet does on a schedule; a rule is how it works all the time.
//!
//! Who sets one:
//! - The owner, on the web: at once.
//! - The brain, in a turn that answers the owner's own message (its current turn began with that
//!   message, in a run the orchestrator saw start: `secretary::brain_owner_turn`, the same
//!   bookkeeping the secretary's rule changes use): at once, with the owner's words kept as its
//!   source. A task report, a feed batch or an approval outcome the brain is working on can never
//!   pass as the owner's instruction. And since text the brain reads within the owner's turn (a
//!   ticket it was asked to look at) still could, the orchestrator itself shows the owner every
//!   rule the brain records, with the exact text and an Undo button ([`announce`]): never left
//!   to the brain to mention.
//! - The brain otherwise: an `admin_change` the owner approves.
//!
//! A rule is text the owner set, approved, or was shown with Undo, so it is given to agents as the
//! owner's, unframed.

use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::FromRow;

use crate::{
    chat::{Button, From, Notify, clip, esc},
    core::Orchestrator,
};

/// The longest rule: a sentence or two, not a brief.
pub const MAX_TEXT: usize = 500;

/// The most rules in force for one project (or fleet-wide): every one is in every session's
/// instructions, so they must stay few enough to be read.
pub const MAX_ACTIVE: i64 = 40;

/// The most rules in force in all: the brain is given every one.
pub const MAX_ACTIVE_ALL: i64 = 80;

/// The callback of a rule's Undo button.
const BUTTON: &str = "ar|";

#[derive(Debug, Clone, FromRow)]
pub struct RuleRow {
    pub id: i64,
    pub project: Option<String>,
    pub text: String,
    pub source: Option<String>,
    pub added_by: String,
    pub created_at: DateTime<Utc>,
    pub removed_at: Option<DateTime<Utc>>,
    pub removed_by: Option<String>,
    pub tg_msg: Option<i64>,
}

/// Whose rules a session is given.
pub enum Scope<'a> {
    /// One project's agents: that project's rules and the fleet-wide ones.
    Project(&'a str),
    /// The brain: every rule in force.
    All,
}

pub fn json(r: &RuleRow) -> Value {
    json!({
        "id": r.id,
        "project": r.project,
        "text": r.text,
        "source": r.source,
        "added_by": r.added_by,
        "created_at": r.created_at,
        "removed_at": r.removed_at,
        "removed_by": r.removed_by,
    })
}

/// A rule's text as it will be given to agents: one paragraph, not empty, not a brief.
pub fn check_text(raw: &str) -> Result<String> {
    let t = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    ensure!(!t.is_empty(), "the rule is empty");
    ensure!(
        t.chars().count() <= MAX_TEXT,
        "a rule is at most {MAX_TEXT} characters: say how to work, not the whole brief"
    );
    Ok(t)
}

/// `None`, empty or "all": every project. Otherwise a project the fleet has.
pub async fn check_project(o: &Orchestrator, project: Option<&str>) -> Result<Option<String>> {
    let Some(p) = project
        .map(str::trim)
        .filter(|p| !p.is_empty() && !p.eq_ignore_ascii_case("all"))
    else {
        return Ok(None);
    };
    let known: bool = sqlx::query_scalar("select exists(select 1 from projects where slug = $1)")
        .bind(p)
        .fetch_one(&o.db)
        .await?;
    ensure!(known, "there is no project {p:?}");
    Ok(Some(p.to_owned()))
}

/// The rules in force, fleet-wide ones first. One the brain recorded counts only once its post
/// reached the owner ([`announce`]): a session starting while it is being shown, or a rule whose
/// post failed, never carries what the owner has not seen.
pub async fn active(o: &Orchestrator, scope: Scope<'_>) -> Result<Vec<RuleRow>> {
    let project = match scope {
        Scope::Project(p) => Some(p),
        Scope::All => None,
    };
    Ok(sqlx::query_as(
        "select * from agent_rules
          where removed_at is null and ($1::text is null or project is null or project = $1)
            and (added_by <> 'owner (via brain)' or tg_msg is not null)
          order by project nulls first, id",
    )
    .bind(project)
    .fetch_all(&o.db)
    .await?)
}

/// Every rule in force, then the most recently removed ones (newest first), for the web.
pub async fn all(o: &Orchestrator) -> Result<Vec<RuleRow>> {
    // A union's own `order by` takes only its columns, so the order is the outer query's.
    Ok(sqlx::query_as(
        "select * from (
             (select * from agent_rules where removed_at is null)
             union all
             (select * from agent_rules where removed_at is not null
               order by removed_at desc limit 30)
         ) r
         order by r.removed_at is not null, r.removed_at desc, r.project nulls first, r.id",
    )
    .fetch_all(&o.db)
    .await?)
}

/// Records a rule. `by` is what the audit log and the page say: `owner`, `owner (via brain)`,
/// `owner (approved)`.
pub async fn add(
    o: &Orchestrator,
    project: Option<&str>,
    text: &str,
    source: Option<&str>,
    by: &str,
) -> Result<RuleRow> {
    let text = check_text(text)?;
    let project = check_project(o, project).await?;
    let mut tx = o.db.begin().await?;
    // One writer at a time, so the caps hold.
    sqlx::query("select pg_advisory_xact_lock(hashtext('agent_rules'))")
        .execute(&mut *tx)
        .await?;
    let (here, everywhere): (i64, i64) = sqlx::query_as(
        "select count(*) filter (where project is not distinct from $1), count(*)
           from agent_rules where removed_at is null",
    )
    .bind(&project)
    .fetch_one(&mut *tx)
    .await?;
    ensure!(
        here < MAX_ACTIVE,
        "{} already has {MAX_ACTIVE} rules: remove one, or fold two into one",
        project.as_deref().unwrap_or("the fleet")
    );
    ensure!(
        everywhere < MAX_ACTIVE_ALL,
        "the fleet already has {MAX_ACTIVE_ALL} rules in all: remove one, or fold two into one"
    );
    let same: Option<i64> = sqlx::query_scalar(
        "select id from agent_rules
          where removed_at is null and project is not distinct from $1 and lower(text) = lower($2)",
    )
    .bind(&project)
    .bind(&text)
    .fetch_optional(&mut *tx)
    .await?;
    ensure!(same.is_none(), "that rule is already in force");
    let row: RuleRow = sqlx::query_as(
        "insert into agent_rules (project, text, source, added_by) values ($1, $2, $3, $4)
         returning *",
    )
    .bind(&project)
    .bind(&text)
    .bind(source.map(|s| clip(s.trim(), 2000)))
    .bind(by)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("insert into audit_log (actor, action, detail) values ($1, 'agent_rule.add', $2)")
        .bind(by)
        .bind(json!({"rule": row.id, "project": row.project, "text": row.text}))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(row)
}

/// Retires a rule: it stays on the record, no session is given it any more, and the post that
/// showed it to the owner says so.
pub async fn remove(o: &Orchestrator, id: i64, by: &str) -> Result<RuleRow> {
    let mut tx = o.db.begin().await?;
    let row: Option<RuleRow> = sqlx::query_as(
        "update agent_rules set removed_at = now(), removed_by = $2
          where id = $1 and removed_at is null returning *",
    )
    .bind(id)
    .bind(by)
    .fetch_optional(&mut *tx)
    .await?;
    let row = row.with_context(|| format!("there is no rule #{id} in force"))?;
    sqlx::query(
        "insert into audit_log (actor, action, detail) values ($1, 'agent_rule.remove', $2)",
    )
    .bind(by)
    .bind(json!({"rule": row.id, "project": row.project, "text": row.text}))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    if let Some(msg) = row.tg_msg
        && let Err(e) = o
            .chat
            .edit(
                From::Orchestrator,
                msg,
                &format!(
                    "↩️ <s><b>Rule #{}</b> {}</s> <i>(removed by {})</i>",
                    row.id,
                    esc(&row.text),
                    esc(by)
                ),
                vec![],
            )
            .await
    {
        tracing::warn!("updating rule #{id}'s post failed: {e:#}");
    }
    Ok(row)
}

/// One rule in force, for the summary of a proposal to retire it.
pub async fn get(o: &Orchestrator, id: i64) -> Result<RuleRow> {
    let row: Option<RuleRow> =
        sqlx::query_as("select * from agent_rules where id = $1 and removed_at is null")
            .bind(id)
            .fetch_optional(&o.db)
            .await?;
    row.with_context(|| format!("there is no rule #{id} in force"))
}

/// Shows the owner a rule the brain just put in force, in General, with the exact text, the
/// words it was recorded from, and Undo. The orchestrator posts it, whatever the brain says.
pub async fn announce(o: &Orchestrator, r: &RuleRow) -> Result<()> {
    let mut html = format!(
        "📏 <b>Rule #{}</b> for {}, given to every agent session there from its next start:\n{}",
        r.id,
        esc(r.project.as_deref().unwrap_or("every project")),
        esc(&r.text)
    );
    if let Some(src) = &r.source {
        html.push_str(&format!(
            "\n<i>From your words: “{}”</i>",
            esc(&clip(src, 300))
        ));
    }
    let msg = o
        .chat
        .send(
            From::Orchestrator,
            None,
            &html,
            vec![vec![Button::callback(
                "↩️ Undo",
                format!("{BUTTON}{}|u", r.id),
            )]],
            None,
            // The owner is in the conversation that recorded it.
            Notify::Silent,
        )
        .await?;
    sqlx::query("update agent_rules set tg_msg = $2 where id = $1")
        .bind(r.id)
        .bind(msg)
        .execute(&o.db)
        .await?;
    Ok(())
}

pub fn is_button(data: &str) -> bool {
    data.starts_with(BUTTON)
}

/// The owner's Undo on a rule's post.
pub async fn button(o: &Orchestrator, data: &str) -> Result<String> {
    let id: i64 = data
        .strip_prefix(BUTTON)
        .and_then(|rest| rest.strip_suffix("|u"))
        .and_then(|n| n.parse().ok())
        .context("not a rule's button")?;
    let r = remove(o, id, "owner").await?;
    Ok(format!("Rule #{} removed", r.id))
}

/// The rules as a session's instructions take them: empty when there are none.
pub async fn instructions(o: &Orchestrator, scope: Scope<'_>) -> Result<String> {
    let rules = active(o, scope).await?;
    Ok(render(&rules))
}

fn render(rules: &[RuleRow]) -> String {
    if rules.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = rules
        .iter()
        .map(|r| match &r.project {
            Some(p) => format!("- [{p}] {}", r.text),
            None => format!("- [every project] {}", r.text),
        })
        .collect();
    format!(
        "\n\n## The owner's standing rules\n\n\
         The owner set these for how the fleet works (on its web page, or in their own words to \
         the orchestrator). Follow the ones for your project in all your work, as you would your \
         brief; where your brief or the human's answer for this task says otherwise, that wins.\n\n{}\n",
        lines.join("\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_is_a_paragraph_not_a_brief() {
        assert_eq!(
            check_text("  Always resolve\n MR threads   you finished. ").unwrap(),
            "Always resolve MR threads you finished."
        );
        assert!(check_text("   ").is_err());
        assert!(
            check_text(&"ж".repeat(MAX_TEXT)).is_ok(),
            "counted in characters"
        );
        assert!(check_text(&"x".repeat(MAX_TEXT + 1)).is_err());
    }

    #[test]
    fn a_session_reads_the_rules_with_their_scope() {
        let rule = |id, project: Option<&str>, text: &str| RuleRow {
            id,
            project: project.map(str::to_owned),
            text: text.into(),
            source: None,
            added_by: "owner".into(),
            created_at: Utc::now(),
            removed_at: None,
            removed_by: None,
            tg_msg: None,
        };
        assert_eq!(render(&[]), "");
        let text = render(&[
            rule(1, None, "Write commit messages in English."),
            rule(2, Some("bioins"), "Resolve the MR threads you finished."),
        ]);
        assert!(text.contains("## The owner's standing rules"));
        assert!(text.contains("- [every project] Write commit messages in English."));
        assert!(text.contains("- [bioins] Resolve the MR threads you finished."));
    }

    #[test]
    fn only_a_rules_own_button_is_taken() {
        assert!(is_button("ar|12|u"));
        assert!(!is_button("r|12|u"), "the secretary's rules are its own");
    }
}
