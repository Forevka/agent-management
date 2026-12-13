//! Claude's usage limits, per node: what Claude says about them, holding new runs on a node that
//! is out of usage, and carrying on the work a limit cut off once it resets.
//!
//! Every node runs Claude under its own login, so its limits are its own. Claude reports them in
//! a `rate_limit_event` line (`rate_limit_info`: a `status` of `allowed`, `allowed_warning` or
//! `rejected`, when the window resets, and how much of the 5-hour and weekly windows is used),
//! which the node forwards like any other line of a run. The orchestrator keeps the last one per
//! node (shown on the Nodes page), and on `rejected`:
//!
//! - holds new task runs on that node until the reset (`held`), the way a full disk does: they
//!   would only fail there. The fleet's own sessions are never held, so the owner can still reach
//!   the fleet, and the brain says what it can;
//! - tells the owner once per limit, not once per run it cuts off;
//! - wakes each task whose turn it cut off a little after the reset (an ordinary wakeup, by the
//!   orchestrator), so the work carries on instead of waiting for someone to notice.
//!
//! A turn can also end in a usage-limit error with no `rejected` event before it (an older CLI,
//! or a limit hit between events): its `result` line says so in words, and is treated the same.

use std::sync::Arc;

use anyhow::Result;
use chrono::{DateTime, Utc};
use fleet_net::EndpointId;
use serde_json::{Value, json};

use crate::{
    chat::{From, Notify, esc},
    core::Orchestrator,
    model::{NodeRow, TaskRow},
};

/// How long a limit is assumed to last when Claude says it was hit but not until when.
const UNKNOWN_RESET_MINUTES: i64 = 60;
/// How long after the reset a task the limit cut off is woken: the window has reopened by then,
/// and the clocks of the node and the orchestrator need not agree to the second.
pub(crate) const RESUME_AFTER_RESET_SECS: i64 = 120;

/// Whether `node` is out of Claude usage right now, so no new task run should start there.
pub fn held(node: &NodeRow) -> bool {
    node.claude_limited_until.is_some_and(|t| t > Utc::now())
}

/// What the web UI shows of a node's usage: how much of each window is used (0..1), and until
/// when it is out, if it is.
pub fn json(n: &NodeRow) -> Value {
    let info = n.claude_usage.as_ref().map(|j| &j.0);
    let used =
        |window: &str| info.and_then(|i| i["unifiedWindows"][window]["utilization"].as_f64());
    json!({
        "at": n.claude_usage_at,
        "status": info.and_then(|i| i["status"].as_str()),
        "five_hour": used("five_hour"),
        "seven_day": used("seven_day"),
        "limited_until": n.claude_limited_until.filter(|t| *t > Utc::now()),
    })
}

/// A `rate_limit_event` line of a run on `peer`: kept as the node's latest word on its usage.
/// `rejected` holds the node (unless Claude is drawing on extra usage, so work still runs); an
/// all-clear lifts a hold early (extra usage bought, the node's login changed). Resuming a task is
/// left to the turn's own end ([`turn_ended`]): only a turn that actually failed was cut off.
pub async fn event(
    o: &Arc<Orchestrator>,
    peer: EndpointId,
    run_id: &str,
    line: &Value,
) -> Result<()> {
    let info = &line["rate_limit_info"];
    if !info.is_object() {
        return Ok(());
    }
    let node_id = peer.to_string();
    // A run under one of the project's own accounts reports that account's limits, not the
    // node's (see `accounts`).
    let account = crate::accounts::of_run(o, run_id).await?;
    if account.is_none() {
        sqlx::query("update nodes set claude_usage = $2, claude_usage_at = now() where id = $1")
            .bind(&node_id)
            .bind(sqlx::types::Json(info))
            .execute(&o.db)
            .await?;
    }
    // The run's view of the five-hour window: the first reading it saw, and the latest. When the
    // window resets while it runs (another reset time), what it used of the old one (first to
    // last reading) is kept in `window_prior` and the readings start over in the new one.
    let five = &info["unifiedWindows"]["five_hour"];
    if let Some(used) = five["utilization"].as_f64() {
        let resets = five["resetsAt"]
            .as_i64()
            .and_then(|s| DateTime::from_timestamp(s, 0));
        sqlx::query(
            "update runs set
                window_prior = case when window_first is not null
                                     and window_resets_at is distinct from $3
                                    then coalesce(window_prior, 0)
                                         + greatest(window_last - window_first, 0)
                                    else window_prior end,
                window_first = case when window_first is null
                                      or window_resets_at is distinct from $3
                                    then $2 else window_first end,
                window_last = $2, window_resets_at = $3
             where run_id = $1",
        )
        .bind(run_id)
        .bind(used)
        .bind(resets)
        .execute(&o.db)
        .await?;
    }
    if let Some(a) = account {
        return crate::accounts::event(o, &a, run_id, info).await;
    }
    let overage = info["isUsingOverage"] == json!(true);
    match info["status"].as_str() {
        Some("rejected") if !overage => {
            let until = reset_of(info).unwrap_or_else(unknown_reset);
            // The task is carried on by its turn's end, not here; it only says whether the work
            // of the run that reported it waits (see `hit`).
            let reporting = run_task(o, run_id).await?;
            hit(
                o,
                &node_id,
                until,
                info["rateLimitType"].as_str(),
                Cut::Reported(reporting.as_ref()),
            )
            .await?;
        }
        Some("allowed" | "allowed_warning") if !any_rejected(info) => {
            lift(o, &node_id).await?;
        }
        _ => {}
    }
    Ok(())
}

/// The `result` line that ends a turn. A turn that failed because the usage limit was reached
/// (its text says so, or it failed while the node is known to be out of usage) holds the node,
/// and the task carries on after the reset.
pub async fn turn_ended(
    o: &Arc<Orchestrator>,
    peer: EndpointId,
    run_id: &str,
    task: Option<&TaskRow>,
    line: &Value,
) -> Result<()> {
    if line["is_error"] != json!(true) {
        return Ok(());
    }
    if let Some(a) = crate::accounts::of_run(o, run_id).await? {
        return crate::accounts::turn_ended(o, &a, task, line).await;
    }
    let text = line["result"].as_str().unwrap_or("");
    let node_id = peer.to_string();
    let known: Option<(Option<sqlx::types::Json<Value>>, Option<DateTime<Utc>>)> =
        sqlx::query_as("select claude_usage, claude_limited_until from nodes where id = $1")
            .bind(&node_id)
            .fetch_optional(&o.db)
            .await?;
    let Some((usage, limited)) = known else {
        return Ok(());
    };
    let limited = limited.filter(|t| *t > Utc::now());
    if !is_limit_message(text) && limited.is_none() {
        return Ok(());
    }
    // The reset the message names, else the hold already in place, else the one Claude gave
    // last, else a guess.
    let until = reset_in_message(text)
        .or(limited)
        .or_else(|| usage.and_then(|u| reset_of(&u.0)))
        .unwrap_or_else(unknown_reset);
    hit(o, &node_id, until, None, Cut::Off(task)).await
}

/// What a limit's report says about the task behind it.
enum Cut<'a> {
    /// A `rate_limit_event`: the run's task (current or not) only says whether its work waits;
    /// carrying it on is left to its turn's end.
    Reported(Option<&'a TaskRow>),
    /// A turn the limit ended, of the task's current run (`None` for a replaced run's): that task
    /// carries on, under another account at once or after the reset.
    Off(Option<&'a TaskRow>),
}

/// The task a run belongs to.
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

/// Whether a failed turn's text says the subscription's usage limit ended it. Claude words it as
/// "Claude AI usage limit reached|<reset>" or "You've hit your limit · resets 3pm". Neither an API
/// rate limit (a 429, which Claude retries on its own) nor an API key's workspace spend limit is
/// this, and neither may hold a node.
pub(crate) fn is_limit_message(text: &str) -> bool {
    let t = text.to_lowercase();
    if t.contains("workspace") || t.contains("api usage limit") {
        return false;
    }
    t.contains("usage limit reached") || (t.contains("hit your") && t.contains("limit"))
}

/// The reset some versions of Claude put in the message itself: `...usage limit reached|<unix>`.
pub(crate) fn reset_in_message(text: &str) -> Option<DateTime<Utc>> {
    let (_, tail) = text.rsplit_once('|')?;
    let secs: i64 = tail.trim().parse().ok()?;
    DateTime::from_timestamp(secs, 0).filter(|t| *t > Utc::now())
}

/// When the limit in `info` resets, if Claude said and it is still ahead: the latest of the
/// event's own `resetsAt` and every window it rejected, since the node is out until all of them
/// have reset.
pub(crate) fn reset_of(info: &Value) -> Option<DateTime<Utc>> {
    let at = |v: &Value| v.as_i64().and_then(|s| DateTime::from_timestamp(s, 0));
    let windows = info["unifiedWindows"]
        .as_object()
        .into_iter()
        .flat_map(|w| {
            w.values()
                .filter(|v| v["status"].as_str() == Some("rejected"))
                .filter_map(|v| at(&v["resetsAt"]))
        });
    at(&info["resetsAt"])
        .into_iter()
        .chain(windows)
        .max()
        .filter(|t| *t > Utc::now())
}

/// Whether any window in `info` is still rejected, which an overall `allowed` does not undo.
pub(crate) fn any_rejected(info: &Value) -> bool {
    info["unifiedWindows"]
        .as_object()
        .is_some_and(|w| w.values().any(|v| v["status"].as_str() == Some("rejected")))
}

pub(crate) fn unknown_reset() -> DateTime<Utc> {
    Utc::now() + chrono::Duration::minutes(UNKNOWN_RESET_MINUTES)
}

/// Posts to the owner without holding up the caller: [`event`] and [`turn_ended`] run inside the
/// loop that handles every node's events, which must not wait on Telegram.
fn tell_owner(o: &Arc<Orchestrator>, html: String, notify: Notify) {
    let o = o.clone();
    tokio::spawn(async move {
        if let Err(e) = o
            .chat
            .send(From::Orchestrator, None, &html, vec![], None, notify)
            .await
        {
            tracing::warn!("telling the owner about Claude usage failed: {e:#}");
        }
    });
}

/// `node_id` is out of usage until `until`: hold it, have the task whose turn was cut off carry
/// on (under another of its project's accounts at once when one is usable, else after the
/// reset), and tell the owner if this is news and work waits.
async fn hit(
    o: &Arc<Orchestrator>,
    node_id: &str,
    until: DateTime<Utc>,
    kind: Option<&str>,
    cut: Cut<'_>,
) -> Result<()> {
    // News only when the node was not already held: one limit cuts off every run on the node,
    // and each says so. Decided by the update itself, so two at once still make one notice.
    let fresh: Option<String> = sqlx::query_scalar(
        "update nodes set claude_limited_until = $2, claude_limited_at = now()
         where id = $1 and (claude_limited_until is null or claude_limited_until <= now())
         returning name",
    )
    .bind(node_id)
    .bind(until)
    .fetch_optional(&o.db)
    .await?;
    // Not a planner's estimate, nor the fleet's own sessions: a planner's session cut off
    // without an estimate is nudged or handed to the brain by the planner's own tick, never
    // woken into a queue an older release would run (`carry_on` leaves both alone). The
    // cut-off session is closed first when the task switches: Claude keeps it open, signed in
    // with the login that ran out.
    let (task, switched) = match cut {
        Cut::Off(Some(t)) => (Some(t), crate::accounts::carry_on(o, t, Some(until)).await?),
        Cut::Off(None) => (None, false),
        Cut::Reported(t) => {
            let switches = match t {
                Some(t) => crate::accounts::can_switch(o, t).await?,
                None => false,
            };
            (t, switches)
        }
    };
    // Heard only when work waits, as the owner asked: the task behind this report when it cannot
    // carry on under another account, or any project that needs this node's own login and has
    // no other usable now, whatever the reporting task did.
    let waits = || async {
        Ok::<_, anyhow::Error>(
            task.is_some_and(|t| crate::accounts::waits_after_cut_off(t, switched))
                || crate::accounts::node_waits(o, node_id).await?,
        )
    };
    if let Some(name) = fresh {
        tracing::info!(node = %name, %until, "Claude usage limit reached");
        o.audit(
            "orchestrator",
            "claude.limit",
            json!({"node": name, "until": until, "window": kind}),
        )
        .await;
        let window = match kind {
            Some("five_hour") => " (the 5-hour window)",
            Some("seven_day") => " (the weekly window)",
            Some("seven_day_opus") => " (the weekly Opus window)",
            Some("seven_day_sonnet") => " (the weekly Sonnet window)",
            _ => "",
        };
        let html = format!(
            "⏸ <b>{}</b> reached its Claude usage limit{window}. New task runs there wait until {}; work it cut off carries on then.",
            esc(&name),
            esc(&local_time(o, until).await)
        );
        if waits().await? {
            tell_owner(o, html, Notify::Sound);
        }
    } else {
        // Already held: a later reset (another window ran out too) moves the hold, never an
        // earlier one; the owner hears quietly when it moves by more than a few minutes, since
        // the time they were given is then wrong.
        let old: Option<DateTime<Utc>> =
            sqlx::query_scalar("select claude_limited_until from nodes where id = $1")
                .bind(node_id)
                .fetch_optional(&o.db)
                .await?
                .flatten();
        let name: Option<String> = sqlx::query_scalar(
            "update nodes set claude_limited_until = greatest(claude_limited_until, $2)
             where id = $1 returning name",
        )
        .bind(node_id)
        .bind(until)
        .fetch_optional(&o.db)
        .await?;
        if let (Some(name), Some(old)) = (name, old)
            && until > old + chrono::Duration::minutes(10)
            && waits().await?
        {
            let html = format!(
                "⏸ <b>{}</b>: Claude usage is out for longer, until {}.",
                esc(&name),
                esc(&local_time(o, until).await)
            );
            tell_owner(o, html, Notify::Silent);
        }
    }
    Ok(())
}

/// How long a hold stands before an all-clear may lift it: a run whose request began before the
/// limit can still report `allowed` just after another reported `rejected`.
const LIFT_AFTER_MINUTES: i32 = 5;

/// Lifts a hold before its time, when Claude says the node may work again.
async fn lift(o: &Arc<Orchestrator>, node_id: &str) -> Result<()> {
    let name: Option<String> = sqlx::query_scalar(
        "update nodes set claude_limited_until = null
         where id = $1 and claude_limited_until > now()
           and coalesce(claude_limited_at, '-infinity') < now() - make_interval(mins => $2)
         returning name",
    )
    .bind(node_id)
    .bind(LIFT_AFTER_MINUTES)
    .fetch_optional(&o.db)
    .await?;
    if let Some(name) = name {
        o.audit(
            "orchestrator",
            "claude.limit_reset",
            json!({"nodes": [name]}),
        )
        .await;
        tell_owner(
            o,
            format!("▶️ <b>{}</b>: Claude usage is back.", esc(&name)),
            Notify::Silent,
        );
        crate::tasks::dispatch_queued(o).await;
    }
    Ok(())
}

/// What a task cut off by the limit is told when it is woken.
pub(crate) const RESUME_NOTE: &str = "Your last turn was cut off by the Claude usage limit on your machine, \
     which has reset now. Carry on from where you stopped: check what you had already done first, \
     since nothing after the cut-off happened.";

/// Wakes `task` at `at` with `note`, through an ordinary wakeup armed by the orchestrator. One
/// per task: a limit that cuts off several turns of one task in a row is still one cut-off. After
/// a reset ([`RESUME_NOTE`]) the latest time wins, since the task can only carry on once every
/// limit that cut it off has reset; carrying on under another account (the switch, see
/// `accounts`) the given time wins, as it is sooner. Not for a task that is over or stopped by now
/// (read afresh: the row the caller holds may predate a stop).
pub(crate) async fn resume_at(
    o: &Orchestrator,
    task: &TaskRow,
    at: DateTime<Utc>,
    note: &str,
) -> Result<()> {
    let Some(task) = o.task(&task.id).await? else {
        return Ok(());
    };
    if crate::tasks::is_finished(&task) {
        return Ok(());
    }
    let after_reset = note == RESUME_NOTE;
    let moved = sqlx::query(
        "update wakeups set fires_at = case when $4 then greatest(fires_at, $2) else $2 end,
                            note = case when $4 then note else $5 end,
                            expires_at = greatest(expires_at, $2 + interval '1 day')
         where task_id = $1 and created_by = $3 and state = 'armed'",
    )
    .bind(&task.id)
    .bind(at)
    .bind(crate::wakeups::BY_ORCHESTRATOR)
    .bind(after_reset)
    .bind(note)
    .execute(&o.db)
    .await?
    .rows_affected();
    if moved == 0 {
        sqlx::query(
            "insert into wakeups (task_id, note, kind, fires_at, state, created_by, expires_at)
             values ($1, $2, 'timer', $3, 'armed', $4, $3 + interval '1 day')",
        )
        .bind(&task.id)
        .bind(note)
        .bind(at)
        .bind(crate::wakeups::BY_ORCHESTRATOR)
        .execute(&o.db)
        .await?;
    }
    Ok(())
}

/// What a turn cost, from the `result` line that ends it, added to its run. Claude counts
/// `total_cost_usd` up across a session's turns, and carries it over when a session is resumed in
/// a new process (verified with 2.1.331: 0.0067, then 0.0113 after a second turn, then 0.0118 on
/// the first turn after `--resume`). So a run keeps the largest total it has seen, which is its
/// session's total so far, and a task's cost counts each session once ([`cost_of_tasks`]).
/// Tokens come from `modelUsage`, the session's running total per model, kept the same way and
/// carried over on a resume like the cost (so a run's own share is [`runs_own_sql`]'s); only a CLI
/// without it falls back to adding each turn's `usage`. A line without a cost changes no cost.
/// The cost is at API prices, which on a subscription is a measure of use rather than a bill.
pub async fn record_turn(o: &Orchestrator, run_id: &str, line: &Value) -> Result<()> {
    // Tokens: `modelUsage` is the running total per model (2.1.268 documents it as "cumulative
    // across turns ... read the latest result rather than summing across results"; 2.1.268
    // started it afresh in a resumed process, 2.1.341 carries it over), so a run keeps the
    // largest total it has seen, like its cost, and what it used on its own is worked out when it
    // is read (`runs_own_sql`). A CLI that sends no `modelUsage` gives the turn's `usage`, added
    // up as before.
    let totals = line["modelUsage"]
        .as_object()
        .filter(|m| !m.is_empty())
        .map(|m| {
            let sum = |k: &str| m.values().map(|v| v[k].as_i64().unwrap_or(0)).sum::<i64>();
            [
                sum("inputTokens"),
                sum("outputTokens"),
                sum("cacheReadInputTokens"),
                sum("cacheCreationInputTokens"),
            ]
        });
    let u = &line["usage"];
    let n = |k: &str| u[k].as_i64().unwrap_or(0);
    let turn = [
        n("input_tokens"),
        n("output_tokens"),
        n("cache_read_input_tokens"),
        n("cache_creation_input_tokens"),
    ];
    let (running, t) = match totals {
        Some(t) => (true, t),
        None => (false, turn),
    };
    sqlx::query(
        "update runs set
            cost_usd = case when $2::float8 is null then cost_usd
                            else greatest(coalesce(cost_usd, 0), $2) end,
            input_tokens = case when $8 then greatest(coalesce(input_tokens, 0), $3)
                                else coalesce(input_tokens, 0) + $3 end,
            output_tokens = case when $8 then greatest(coalesce(output_tokens, 0), $4)
                                 else coalesce(output_tokens, 0) + $4 end,
            cache_read_tokens = case when $8 then greatest(coalesce(cache_read_tokens, 0), $5)
                                     else coalesce(cache_read_tokens, 0) + $5 end,
            cache_write_tokens = case when $8 then greatest(coalesce(cache_write_tokens, 0), $6)
                                      else coalesce(cache_write_tokens, 0) + $6 end,
            turns = coalesce(turns, 0) + case when $9 then 0 else 1 end,
            active_ms = coalesce(active_ms, 0) + case when $9 then 0 else $7 end
         where run_id = $1",
    )
    .bind(run_id)
    .bind(line["total_cost_usd"].as_f64())
    .bind(t[0])
    .bind(t[1])
    .bind(t[2])
    .bind(t[3])
    // The turn's own working time (`duration_ms`), so a run's active time is the sum of its turns.
    .bind(line["duration_ms"].as_i64().unwrap_or(0).max(0))
    .bind(running)
    // A `result` of no turns is the orchestrator's `/compact` (see `compact`): what it cost is
    // the run's, but it is no turn of the agent's, nor its working time.
    .bind(line["num_turns"].as_i64() == Some(0))
    .execute(&o.db)
    .await?;
    Ok(())
}

/// What one run cost on its own, as SQL over a `runs` row `r`: its session's total so far, less
/// what the session had cost before this run began (a resumed session carries its total over).
/// When the run's total is below that, the total was not carried over (Claude restores it only
/// when it can), and the run's whole total is its own.
pub const RUN_COST_SQL: &str = "(select case when r.cost_usd >= coalesce(prev.m, 0)
                     then r.cost_usd - coalesce(prev.m, 0) else r.cost_usd end
      from (select max(p.cost_usd) as m from runs p
            where p.session_id = r.session_id and p.started_at < r.started_at) prev)";

/// What a task's runs cost all together, for its page and its board card: `None` when no run
/// has reported a turn yet.
pub fn cost_json(row: Option<&(String, f64, i64, i64)>) -> Value {
    match row {
        Some((_, usd, tokens, turns)) => json!({"usd": usd, "tokens": tokens, "turns": turns}),
        None => Value::Null,
    }
}

/// The runs `filter` selects (SQL over `runs r`, with `$` parameters the caller binds; never
/// anything but the caller's own text), each with the tokens it used on its own: `own_input`,
/// `own_output`, `own_cache_read` and `own_cache_write`. A run keeps its session's running totals
/// (see [`record_turn`]), and Claude carries those over into the process that resumes the session
/// (2.1.341, checked with the real CLI: cache reads 649, then 4101, then 7983 over three
/// processes of one turn each; 2.1.268 started them afresh), so a run's own share is its total
/// less the most an earlier run of the same session had reached, as [`RUN_COST_SQL`] does for the
/// cost. A total below that was not carried over, and is the run's own. Adding the totals up
/// instead counted a task resumed nine times about four times over (F-2240). On a CLI that starts
/// afresh, a later run that uses more than an earlier one reached is counted short by that much,
/// as its cost is: every node runs a CLI that carries them over.
///
/// The runs of one session are one task's, so `filter` taking a task's runs takes every earlier
/// run its window needs.
pub fn runs_own_sql(filter: &str) -> String {
    let own = |c: &str, name: &str| {
        format!(
            "case when r.{c} >= coalesce(max(r.{c}) over w, 0)
                  then r.{c} - coalesce(max(r.{c}) over w, 0) else r.{c} end as own_{name}"
        )
    };
    format!(
        "(select r.*, {}, {}, {}, {}
            from runs r where {filter}
          window w as (partition by coalesce(r.session_id, r.run_id)
                       order by r.started_at, r.run_id
                       rows between unbounded preceding and 1 preceding))",
        own("input_tokens", "input"),
        own("output_tokens", "output"),
        own("cache_read_tokens", "cache_read"),
        own("cache_write_tokens", "cache_write"),
    )
}

/// Per task of `ids`: its cost (each run's own share, see [`RUN_COST_SQL`], so a resumed
/// session is not counted twice), tokens (all four kinds, each run's own, see [`runs_own_sql`])
/// and turns.
pub async fn cost_of_tasks(
    o: &Orchestrator,
    ids: &[String],
) -> Result<Vec<(String, f64, i64, i64)>> {
    Ok(sqlx::query_as(&format!(
        "select r.task_id, coalesce(sum({RUN_COST_SQL}), 0)::float8,
                coalesce(sum(coalesce(r.own_input, 0) + coalesce(r.own_output, 0)
                             + coalesce(r.own_cache_read, 0) + coalesce(r.own_cache_write, 0)), 0)::bigint,
                coalesce(sum(r.turns), 0)::bigint
         from {} r where r.turns is not null group by r.task_id",
        runs_own_sql("r.task_id = any($1)")
    ))
    .bind(ids)
    .fetch_all(&o.db)
    .await?)
}

/// Called from housekeeping: a node whose limit has reset is no longer held, the owner hears so
/// (silently), and queued work is looked at again.
pub async fn release_lapsed(o: &Arc<Orchestrator>) -> Result<()> {
    // The projects' own accounts too (see `accounts`), quietly.
    if let Err(e) = crate::accounts::release_lapsed(o).await {
        tracing::warn!("releasing Claude accounts' limits failed: {e:#}");
    }
    let names: Vec<String> = sqlx::query_scalar(
        "update nodes set claude_limited_until = null
         where claude_limited_until <= now() returning name",
    )
    .fetch_all(&o.db)
    .await?;
    if names.is_empty() {
        return Ok(());
    }
    o.audit(
        "orchestrator",
        "claude.limit_reset",
        json!({"nodes": names}),
    )
    .await;
    tell_owner(
        o,
        format!(
            "▶️ <b>{}</b>: Claude usage is back.",
            esc(&names.join(", "))
        ),
        Notify::Silent,
    );
    crate::tasks::dispatch_queued(o).await;
    Ok(())
}

/// `at` as the owner reads it: a time of day in their zone, with the day when it is not today.
pub(crate) async fn local_time(o: &Orchestrator, at: DateTime<Utc>) -> String {
    let tz = &o.cfg.secretary.timezone;
    let shown: Option<String> = sqlx::query_scalar(
        "select case when ($1 at time zone $2)::date = (now() at time zone $2)::date
                     then to_char($1 at time zone $2, 'HH24:MI')
                     else to_char($1 at time zone $2, 'Dy DD Mon HH24:MI') end",
    )
    .bind(at)
    .bind(tz)
    .fetch_optional(&o.db)
    .await
    .ok()
    .flatten();
    match shown {
        Some(s) if tz == "UTC" => format!("{s} UTC"),
        Some(s) => s,
        None => at.format("%Y-%m-%d %H:%M UTC").to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_may_carry_its_reset() {
        let soon = (Utc::now() + chrono::Duration::hours(2)).timestamp();
        let at = reset_in_message(&format!("Claude AI usage limit reached|{soon}")).unwrap();
        assert_eq!(at.timestamp(), soon);
        assert!(reset_in_message("You've hit your limit · resets 3pm").is_none());
        assert!(reset_in_message("Claude AI usage limit reached|1000").is_none());
    }

    #[test]
    fn only_the_usage_limit_is_a_limit() {
        assert!(is_limit_message("Claude AI usage limit reached|1795483800"));
        assert!(is_limit_message(
            "You've hit your limit · resets 3pm (Europe/Kyiv)"
        ));
        assert!(is_limit_message("You've hit your 5-hour limit"));
        // Claude retries an API rate limit on its own; it says nothing about the node's usage.
        assert!(!is_limit_message(
            "API Error: 429 {\"type\":\"error\",\"error\":{\"type\":\"rate_limit_error\"}}"
        ));
        assert!(!is_limit_message("Execution error"));
        // An API key's spend limit is the owner's setting, not the subscription's window.
        assert!(!is_limit_message(
            "You have reached your specified workspace API usage limits"
        ));
    }

    #[test]
    fn a_reset_comes_from_the_event_or_the_window_it_rejected() {
        let soon = (Utc::now() + chrono::Duration::hours(2)).timestamp();
        let later = (Utc::now() + chrono::Duration::days(3)).timestamp();
        let own = json!({"status": "rejected", "resetsAt": soon});
        assert_eq!(reset_of(&own).unwrap().timestamp(), soon);
        let windows = json!({"status": "rejected", "unifiedWindows": {
            "five_hour": {"status": "allowed", "resetsAt": soon},
            "seven_day": {"status": "rejected", "resetsAt": later},
        }});
        assert_eq!(reset_of(&windows).unwrap().timestamp(), later);
        // The event's own reset is the 5-hour one, but the weekly window is out too: the node is
        // out until both have reset.
        let both = json!({"status": "rejected", "resetsAt": soon, "unifiedWindows": {
            "five_hour": {"status": "rejected", "resetsAt": soon},
            "seven_day": {"status": "rejected", "resetsAt": later},
        }});
        assert_eq!(reset_of(&both).unwrap().timestamp(), later);
        assert!(any_rejected(&both));
        assert!(!any_rejected(
            &json!({"unifiedWindows": {"five_hour": {"status": "allowed"}}})
        ));
        // A reset in the past is no reset: the caller guesses instead of holding nothing.
        assert!(reset_of(&json!({"resetsAt": 1_000_000})).is_none());
        assert!(reset_of(&json!({})).is_none());
    }
}
