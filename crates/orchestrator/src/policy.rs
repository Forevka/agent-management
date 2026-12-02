//! The owner's standing orders for triage: what it may settle without them. One text for every
//! project (scope `''`) and one per project (its slug), kept in `triage_policy` with every change
//! in `triage_policy_log`. The owner writes them on the web; triage may propose a line
//! (`policy_proposal`), which the owner's tap adds. Until the owner writes any, triage follows a
//! narrow default (`triage::DEFAULT_ORDERS`).
//!
//! What the orders say is triage's guidance, not the fleet's limits: whatever they say, the code
//! keeps what is only the owner's for the owner (`human::owner_only`).

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use crate::{
    core::Orchestrator,
    human::{self, NewItem},
    model::HumanItemRow,
};

/// The longest a scope's orders may be: every batch carries all of them.
pub const MAX_TEXT: usize = 4000;

/// At most this many of triage's proposals wait at once, and this many a day.
const MAX_OPEN_PROPOSALS: i64 = 2;
const MAX_PROPOSALS_A_DAY: i64 = 3;

pub const PROPOSAL: &str = "policy_proposal";

/// Every scope's orders, fleet-wide first.
pub async fn all(
    o: &Orchestrator,
) -> Result<Vec<(String, String, chrono::DateTime<chrono::Utc>, String)>> {
    Ok(sqlx::query_as(
        "select scope, text, updated_at, updated_by from triage_policy order by scope",
    )
    .fetch_all(&o.db)
    .await?)
}

/// `''`, empty or `all`: every project. Otherwise a project the fleet has.
async fn scope_of(o: &Orchestrator, scope: &str) -> Result<String> {
    let s = scope.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("all") {
        return Ok(String::new());
    }
    let known: bool = sqlx::query_scalar("select exists(select 1 from projects where slug = $1)")
        .bind(s)
        .fetch_one(&o.db)
        .await?;
    ensure!(known, "there is no project {s:?}");
    Ok(s.to_owned())
}

/// Replaces a scope's orders, keeping the change on the record.
pub async fn set(
    o: &Orchestrator,
    scope: &str,
    text: &str,
    by: &str,
    item: Option<i64>,
) -> Result<()> {
    let text = text.to_owned();
    set_with(o, scope, by, item, |_| Ok(text)).await
}

/// [`set`], the new text worked out from the one there, in the same transaction: an owner's edit
/// saved meanwhile is not overwritten by a line added to what was there before it.
async fn set_with(
    o: &Orchestrator,
    scope: &str,
    by: &str,
    item: Option<i64>,
    new: impl FnOnce(&str) -> Result<String>,
) -> Result<()> {
    let scope = scope_of(o, scope).await?;
    let mut tx = o.db.begin().await?;
    // One writer per scope at a time, a first one included (there is no row to lock yet).
    sqlx::query("select pg_advisory_xact_lock(hashtext('triage_policy:' || $1))")
        .bind(&scope)
        .execute(&mut *tx)
        .await?;
    let before: Option<String> =
        sqlx::query_scalar("select text from triage_policy where scope = $1")
            .bind(&scope)
            .fetch_optional(&mut *tx)
            .await?;
    let text = new(before.as_deref().unwrap_or_default())?
        .trim()
        .to_owned();
    ensure!(
        text.chars().count() <= MAX_TEXT,
        "standing orders are at most {MAX_TEXT} characters a scope"
    );
    sqlx::query(
        "insert into triage_policy (scope, text, updated_at, updated_by) values ($1, $2, now(), $3)
         on conflict (scope) do update set text = $2, updated_at = now(), updated_by = $3",
    )
    .bind(&scope)
    .bind(&text)
    .bind(by)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "insert into triage_policy_log (scope, before, after, by, item_id) values ($1, $2, $3, $4, $5)",
    )
    .bind(&scope)
    .bind(before.unwrap_or_default())
    .bind(&text)
    .bind(by)
    .bind(item)
    .execute(&mut *tx)
    .await?;
    sqlx::query("insert into audit_log (actor, action, detail) values ($1, 'policy.set', $2)")
        .bind(by)
        .bind(json!({"scope": scope, "chars": text.chars().count(), "item": item}))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    // Every batch carries the orders as they are; this only says they changed, and by whom.
    if crate::triage::enabled(o).await {
        crate::triage::event(
            o,
            "policy",
            None,
            (!scope.is_empty()).then_some(scope.as_str()),
            &format!(
                "{by} changed the standing orders for {}: the batch below carries them as they are now.",
                if scope.is_empty() {
                    "every project"
                } else {
                    &scope
                }
            ),
        )
        .await;
    }
    Ok(())
}

/// The recent changes, newest first.
pub async fn log(o: &Orchestrator, limit: i64) -> Result<Vec<Value>> {
    let rows: Vec<(
        String,
        String,
        String,
        String,
        Option<i64>,
        chrono::DateTime<chrono::Utc>,
    )> = sqlx::query_as(
        "select scope, before, after, by, item_id, at from triage_policy_log
              order by id desc limit $1",
    )
    .bind(limit)
    .fetch_all(&o.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(scope, before, after, by, item, at)| {
            json!({"scope": scope, "before": before, "after": after, "by": by, "item": item, "at": at})
        })
        .collect())
}

/// Triage proposes a line for a scope's orders: a card the owner accepts or dismisses, a few at a
/// time at most. Its words are its own, shown as such.
pub async fn propose(o: &Orchestrator, args: &Value) -> Result<String> {
    let scope = scope_of(o, args["scope"].as_str().unwrap_or_default()).await?;
    let line = args["line"]
        .as_str()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .context("line required: the order, in one sentence")?;
    ensure!(
        line.chars().count() <= 400,
        "an order is one sentence, at most 400 characters"
    );
    let why = args["why"]
        .as_str()
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .context("why required: what the owner decided that shows it")?;
    let (open, today): (i64, i64) = sqlx::query_as(
        "select count(*) filter (where state = 'open'),
                count(*) filter (where created_at > now() - interval '1 day')
           from human_items where kind = $1",
    )
    .bind(PROPOSAL)
    .fetch_one(&o.db)
    .await?;
    ensure!(
        open < MAX_OPEN_PROPOSALS,
        "{open} of your proposals already wait for the owner: wait for their answer"
    );
    ensure!(
        today < MAX_PROPOSALS_A_DAY,
        "you proposed {MAX_PROPOSALS_A_DAY} orders today already"
    );
    let project = if scope.is_empty() {
        o.cfg.brain_project.clone()
    } else {
        scope.clone()
    };
    let row = human::create(
        o,
        NewItem {
            task: None,
            project: Some(project),
            agent_id: Some(crate::model::TRIAGE_AGENT.into()),
            kind: PROPOSAL,
            blocking: false,
            payload: json!({"scope": scope, "line": line, "why": crate::chat::clip(why, 600)}),
            node_id: None,
            call_id: None,
        },
    )
    .await?;
    Ok(format!(
        "Proposed as Q-{}: the owner sees the line and why; it is added only if they accept.",
        row.id
    ))
}

/// The owner accepted a proposed line: added to its scope's orders.
pub async fn accept(o: &Orchestrator, row: &HumanItemRow) -> Result<String> {
    let p = &row.payload.0;
    let scope = p["scope"].as_str().unwrap_or_default();
    let line = p["line"].as_str().context("no line")?;
    set_with(o, scope, "owner", Some(row.id), |current| {
        // Until the owner writes the fleet-wide orders, the default stands for them: the line is
        // added to that.
        let base = if !current.trim().is_empty() {
            current.to_owned()
        } else if scope.is_empty() {
            crate::triage::DEFAULT_ORDERS
                .trim_start_matches("[every project] ")
                .to_owned()
        } else {
            String::new()
        };
        let text = if base.is_empty() {
            line.to_owned()
        } else {
            format!("{base}\n{line}")
        };
        if text.chars().count() > MAX_TEXT {
            bail!(
                "adding it would make the orders longer than {MAX_TEXT} characters: edit them on the web"
            );
        }
        Ok(text)
    })
    .await?;
    Ok(format!(
        "added to the standing orders for {}",
        if scope.is_empty() {
            "every project"
        } else {
            scope
        }
    ))
}

/// A proposal's card: the line, for which scope, and why, with Accept / Dismiss.
pub fn card(row: &HumanItemRow) -> (String, crate::chat::Keyboard) {
    use crate::chat::{Button, esc};
    let p = &row.payload.0;
    let scope = p["scope"].as_str().unwrap_or_default();
    (
        format!(
            "📜 <b>Q-{}</b> Triage proposes a standing order for {}:\n<b>{}</b>\n<i>Why (its own words):</i> {}",
            row.id,
            if scope.is_empty() {
                "every project".to_owned()
            } else {
                esc(scope)
            },
            esc(p["line"].as_str().unwrap_or_default()),
            esc(p["why"].as_str().unwrap_or_default())
        ),
        vec![vec![
            Button::callback("Add it", format!("x|{}|y", row.id)),
            Button::callback("Dismiss", format!("x|{}|n", row.id)),
        ]],
    )
}
