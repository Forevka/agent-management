//! Runs that stopped making progress: an agent in the middle of a turn that has written nothing
//! for a long time is most likely stuck (a command that never returns, a tool that hangs, a
//! process wedged on something it cannot see), and it holds its node slot and its agent while it
//! is.
//!
//! Housekeeping looks at every running task. When a turn is in progress (something was sent in, or
//! Claude went to work, after the last `result` came out; see `turn`) and nothing has come for
//! `FLEET_RUN_SILENT_WARN_MINUTES`, the
//! owner is told once in the task's topic (and the session page shows it); after
//! `FLEET_RUN_SILENT_STOP_MINUTES` the run is stopped, exactly as the owner's Stop would, and a
//! message resumes the task later.
//!
//! What is not silence:
//! - waiting on the owner: an open plan, question or permission holds a turn open on purpose;
//! - between turns: a session that has answered and waits to be written to is idle, and the node
//!   closes those itself;
//! - a node that is away: its run's output waits in the node's outbox, so silence is counted only
//!   on a connected node and only from when its connection began (which also covers the
//!   orchestrator's own restart, after which every node connects anew);
//! - a task already stopped, whose run is only waiting for its node to confirm the exit.
//!
//! The thresholds are generous on purpose: Claude's own commands time out after ten minutes, so
//! half an hour of nothing is not a long build. A run that keeps writing (the same failing
//! command again and again) is not caught here.

use std::{collections::HashMap, sync::Arc};

use anyhow::Result;
use chrono::{DateTime, Utc};
use serde_json::json;

use crate::core::Orchestrator;

/// How many of a task's latest lines in and out are looked at to tell whether a turn is in
/// progress. A turn longer than this (many tool calls since the message that started it) counts as
/// in progress, which it is.
const LOOK_BACK: i64 = 40;

/// SQL that is true for a `task_events.data` line out that may be a `result`, cheaply: a line
/// that starts by naming another type is not read past its start (Postgres decompresses only the
/// start for `left`), since only a `result` names its type later (Claude's starts with its
/// figures), and one that names it first is read too. True for some lines that are not results:
/// `ends_turn` decides. Interpolated into queries, never with anything but this text.
pub(crate) const MAY_BE_RESULT: &str = "(left(data, 9) <> '{\"type\":\"'
      or left(data, 16) = '{\"type\":\"result\"')
     and data like '%\"result\"%'";

/// Whether `data`, a line out of a session, is the `result` that ends a turn.
pub(crate) fn ends_turn(kind: &str, data: &str) -> bool {
    kind == "out"
        && data.contains("result")
        && serde_json::from_str::<serde_json::Value>(data).is_ok_and(|v| v["type"] == "result")
}

/// The type a line out of a session names first, from its first few characters. Every line Claude
/// writes starts with its type (`{"type":"assistant",…`) except a `result`, whose type comes after
/// its figures; that one is told by `ends_turn`.
fn head_type(head: &str) -> Option<&str> {
    let rest = head
        .strip_prefix('{')?
        .trim_start()
        .strip_prefix("\"type\"")?
        .trim_start()
        .strip_prefix(':')?
        .trim_start()
        .strip_prefix('"')?;
    rest.split_once('"').map(|(t, _)| t)
}

/// What one line in or out of a session says about its turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Line {
    /// A message sent in.
    In,
    /// Claude at work: what it says and does (`assistant`), and what its tools answer (`user`).
    Work,
    /// The `result` that ends a turn.
    Result,
    /// About the session rather than a turn: usage reports, hooks, background tasks' notices.
    Other,
}

impl Line {
    /// `head` is the line's first characters; `data` the whole of it when it may be a `result`
    /// (else empty).
    fn of(kind: &str, head: &str, data: &str) -> Line {
        if kind == "in" {
            Line::In
        } else if ends_turn(kind, data) {
            Line::Result
        } else if matches!(head_type(head), Some("assistant" | "user")) {
            Line::Work
        } else {
            Line::Other
        }
    }
}

/// Where a session's turn stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Turn<T> {
    /// Something happened after the last `result` (a message in, or Claude at work): a turn is in
    /// progress. With when it began, when that is known.
    Open(Option<T>),
    /// The last turn ended, at its `result`, and nothing has happened since: the session is idle.
    Ended(T),
}

/// Where a turn stands, from a task's latest lines, newest first.
///
/// A message in opens a turn, and so does Claude at work: a message that arrives while the agent
/// works is queued and taken as a turn of its own after the current one's `result` (see
/// `working`), so the line that says the next turn has begun is Claude's, not the message's. Lines
/// about the session (Claude's usage report, a hook, a background task's notice) neither open a
/// turn nor end one.
fn turn<T>(newest_first: impl IntoIterator<Item = (Line, T)>) -> Turn<T> {
    // The oldest sign of work since the last `result`: when the turn in progress began.
    let mut began = None;
    for (line, at) in newest_first {
        match line {
            Line::Result => {
                return match began {
                    Some(began) => Turn::Open(Some(began)),
                    None => Turn::Ended(at),
                };
            }
            Line::In | Line::Work => began = Some(at),
            Line::Other => {}
        }
    }
    // No `result` in the window: a long turn, which began before the lines seen here, or a run
    // that has not answered yet.
    Turn::Open(None)
}

/// Whether a turn is in progress, from a task's latest lines in and out, newest first.
#[cfg(test)]
fn mid_turn<'a>(newest_first: impl IntoIterator<Item = (&'a str, &'a str)>) -> bool {
    matches!(
        turn(
            newest_first
                .into_iter()
                .map(|(k, d)| (Line::of(k, d, d), ()))
        ),
        Turn::Open(_)
    )
}

/// Where the turn of each of these tasks' sessions stands, from their latest lines in and out; a
/// task with no lines at all is in its first turn. Claude keeps a session open after it answers,
/// idle until the node closes it, so a live session is not by itself an agent at work.
///
/// One query for all of them, which brings only each line's first characters (its type) and the
/// whole of a line only when it may be a `result` ([`MAY_BE_RESULT`]): the rest is mostly tool
/// output, which can be long. A turn longer than the lines looked at is dated from its last
/// message in, one more lookup for those only.
pub(crate) async fn turns(
    o: &Orchestrator,
    ids: &[String],
) -> Result<HashMap<String, Turn<DateTime<Utc>>>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(String, String, DateTime<Utc>, String, String)> = sqlx::query_as(&format!(
        "select e.task_id, e.kind, e.at, e.head, e.body
         from unnest($1::text[]) as t(id)
         cross join lateral (
             select task_id, id, kind, at,
                    case when kind = 'out' then left(data, 32) else '' end as head,
                    case when kind = 'out' and {MAY_BE_RESULT} then data else '' end as body
             from task_events
             where task_id = t.id and kind in ('in', 'out')
             order by id desc limit $2
         ) e
         order by e.task_id, e.id desc"
    ))
    .bind(ids)
    .bind(LOOK_BACK)
    .fetch_all(&o.db)
    .await?;
    let mut out: HashMap<String, Turn<DateTime<Utc>>> = ids
        .iter()
        .map(|id| {
            let lines = rows
                .iter()
                .filter(|r| r.0 == *id)
                .map(|(_, kind, at, head, data)| (Line::of(kind, head, data), *at));
            (id.clone(), turn(lines))
        })
        .collect();
    // A turn longer than the window: its last message in is when it began, near enough (the
    // owner's message it works on, or its run's first). Only the message's time is read, not
    // the tool output in between.
    let long: Vec<String> = out
        .iter()
        .filter(|(_, t)| matches!(t, Turn::Open(None)))
        .map(|(id, _)| id.clone())
        .collect();
    if !long.is_empty() {
        let began: Vec<(String, Option<DateTime<Utc>>)> = sqlx::query_as(
            "select t.id, (select at from task_events
                           where task_id = t.id and kind = 'in' order by id desc limit 1)
             from unnest($1::text[]) as t(id)",
        )
        .bind(&long)
        .fetch_all(&o.db)
        .await?;
        for (id, at) in began {
            if let Some(at) = at {
                out.insert(id, Turn::Open(Some(at)));
            }
        }
    }
    Ok(out)
}

/// What a task's agent is doing, as every view says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Doing {
    /// At work: its session is live and in the middle of a turn, since then (when known).
    Working(Option<DateTime<Utc>>),
    /// Not at work, since its last answer (when known), whether its session has closed or Claude
    /// keeps it open after the answer.
    Idle(Option<DateTime<Utc>>),
}

/// What a task's agent is doing, from whether its session is live (`running`), when its run began
/// (`dispatched`), and its turn (from `turns`; `None` when not looked up, which counts a live
/// session as at work, as before turns were told apart).
pub(crate) fn doing(
    running: bool,
    dispatched: Option<DateTime<Utc>>,
    turn: Option<&Turn<DateTime<Utc>>>,
) -> Doing {
    if !running {
        return Doing::Idle(match turn {
            Some(Turn::Ended(at)) => Some(*at),
            _ => None,
        });
    }
    match turn {
        // An answer older than the run is the previous run's: this one was started with a message
        // and has not recorded it yet (it is recorded once the spawn is built).
        Some(Turn::Ended(at)) if dispatched.is_none_or(|d| *at >= d) => Doing::Idle(Some(*at)),
        // A message older than the run belongs to an earlier run that ended before answering.
        Some(Turn::Open(Some(began))) => Doing::Working(Some(match dispatched {
            Some(d) => (*began).max(d),
            None => *began,
        })),
        _ => Doing::Working(dispatched),
    }
}

/// Called from housekeeping.
pub async fn check(o: &Arc<Orchestrator>) -> Result<()> {
    let warn = o.cfg.run_silent_warn_minutes;
    let stop_after = o.cfg.run_silent_stop_minutes;
    if warn == 0 && stop_after == 0 {
        return Ok(());
    }
    // Per running task on a connected node: its run, and when it last did anything — its last
    // line, its dispatch (a run that never wrote a line), or the node's connection, whichever is
    // latest. Few tasks run at once, and each lookup walks the `(task_id, id)` index backwards.
    // A task whose turn is held by a prompt waiting on the owner (a plan, question or permission:
    // the items with a tool call) is waiting, not silent. An open `ask` holds no turn, and an
    // agent may work on while one about something else waits, so that is no reason to look away.
    // A joined session of the owner's is not judged: its owner is at the keyboard, and a long
    // think or a lunch break is theirs (see `sessions`).
    let rows: Vec<(String, Option<String>, DateTime<Utc>)> = sqlx::query_as(
        "select t.id, t.run_id,
                greatest(coalesce(t.dispatched_at, t.updated_at),
                         coalesce(n.connected_at, '-infinity'),
                         coalesce((select at from task_events
                                   where task_id = t.id and kind in ('in', 'out', 'err')
                                   order by id desc limit 1), '-infinity'))
         from tasks t join nodes n on n.id = t.node_id
         where t.running and n.online and t.status <> 'stopped' and t.id <> all($1)
           and not exists (select 1 from owner_sessions s
                           where s.run_id = t.run_id and s.state in ('active', 'leaving'))
           and not exists (select 1 from human_items h
                           where h.task_id = t.id and h.state = 'open' and h.blocking
                             and h.call_id is not null)",
    )
    .bind(crate::model::BUILTIN_TASKS)
    .fetch_all(&o.db)
    .await?;
    for (task_id, run_id, last_at) in rows {
        let silent = (Utc::now() - last_at).num_minutes();
        let due_warn = warn > 0 && silent >= warn;
        let due_stop = stop_after > 0 && silent >= stop_after;
        if !(due_warn || due_stop) {
            continue;
        }
        // Between turns: idle, not stuck.
        let turn = turns(o, std::slice::from_ref(&task_id)).await?;
        if matches!(turn.get(&task_id), Some(Turn::Ended(_))) {
            continue;
        }
        let done = if due_stop {
            stop(o, &task_id, run_id.as_deref(), silent).await
        } else {
            tell(o, &task_id, last_at, silent, stop_after).await
        };
        if let Err(e) = done {
            tracing::warn!(task = %task_id, "handling a silent run failed: {e:#}");
        }
    }
    Ok(())
}

/// Tells the owner once per silence: a run that wakes up and goes quiet again is told again.
async fn tell(
    o: &Arc<Orchestrator>,
    task_id: &str,
    last_at: DateTime<Utc>,
    silent: i64,
    stop_after: i64,
) -> Result<()> {
    let told: bool = sqlx::query_scalar(
        "select exists(select 1 from task_events where task_id = $1 and kind = 'silent' and at >= $2)",
    )
    .bind(task_id)
    .bind(last_at)
    .fetch_one(&o.db)
    .await?;
    if told {
        return Ok(());
    }
    let Some(task) = o.task(task_id).await? else {
        return Ok(());
    };
    o.record(
        task_id,
        "silent",
        &format!("No output for {silent} min in the middle of a turn: it may be stuck"),
    )
    .await?;
    let then = if stop_after > 0 {
        format!(
            " It is stopped after {stop_after} min of silence; stop it sooner from its page if it is."
        )
    } else {
        " Stop it from its page if it is.".to_owned()
    };
    // On its page (the `silent` line above); the brain hears of it and decides whether the owner
    // should.
    crate::tasks::notify_brain(
        o,
        &task,
        format!(
            "[Task {} may be stuck] No output from its agent for {silent} min in the middle of a turn (a command that never returns, a tool that hangs).{then}",
            task.key()
        ),
    );
    Ok(())
}

/// Stops the run as the owner's Stop would (its wakeups too), and says why. Only the run that was
/// judged, and only while it is still running and still quiet: one that exited, or a fresh run
/// dispatched since, is not this one.
async fn stop(
    o: &Arc<Orchestrator>,
    task_id: &str,
    run_id: Option<&str>,
    silent: i64,
) -> Result<()> {
    let Some(task) = o.task(task_id).await? else {
        return Ok(());
    };
    if !task.running || task.status == "stopped" || task.run_id.as_deref() != run_id {
        return Ok(());
    }
    // Once per run: a task whose status a stop leaves as it is (a done task written to again)
    // would otherwise be stopped, and the owner told, on every tick until its exit arrives.
    let stopped_before: bool = sqlx::query_scalar(
        "select exists(select 1 from audit_log where action = 'task.stop_silent'
                       and detail->>'task' = $1 and detail->>'run' = $2)",
    )
    .bind(&task.id)
    .bind(run_id)
    .fetch_one(&o.db)
    .await?;
    if stopped_before {
        return Ok(());
    }
    crate::tasks::stop(o, &task, false).await?;
    o.audit(
        "orchestrator",
        "task.stop_silent",
        json!({"task": task.id, "run": run_id, "silent_minutes": silent}),
    )
    .await;
    o.record(
        &task.id,
        "silent",
        &format!("Stopped after {silent} min without output in the middle of a turn"),
    )
    .await?;
    crate::tasks::notify_brain(
        o,
        &task,
        format!(
            "[Task {} stopped] No output from its agent for {silent} min in the middle of a turn. A message to it carries on.",
            task.key()
        ),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_result_ends_a_turn() {
        assert!(ends_turn("out", r#"{"type":"result","subtype":"success"}"#));
        // The e2e's fake writes with spaces after colons; the real CLI does not.
        assert!(ends_turn(
            "out",
            r#"{"type": "result", "subtype": "success"}"#
        ));
        assert!(!ends_turn(
            "out",
            r#"{"type":"assistant","message":{"content":[]}}"#
        ));
        // A tool's output that mentions a result is still mid-turn.
        assert!(!ends_turn(
            "out",
            r#"{"type":"user","message":{"content":"result: ok"}}"#
        ));
        assert!(!ends_turn("in", r#"{"type":"result"}"#));
    }

    #[test]
    fn a_turn_is_open_from_a_message_in_until_its_result() {
        let result = r#"{"type":"result"}"#;
        let tool = r#"{"type":"assistant","message":{"content":[]}}"#;
        let usage = r#"{"type":"rate_limit_event","rate_limit_info":{}}"#;
        // Answered, then Claude's usage report: still idle.
        assert!(!mid_turn([("out", usage), ("out", result), ("in", "go")]));
        // Written to again: a turn is open, whatever came before.
        assert!(mid_turn([("in", "more"), ("out", result)]));
        // Working through tools.
        assert!(mid_turn([("out", tool), ("out", tool), ("in", "go")]));
        // Nothing yet at all.
        assert!(mid_turn([]));
    }

    #[test]
    fn a_line_says_its_type_first_unless_it_is_a_result() {
        assert_eq!(
            head_type(r#"{"type":"assistant","message":{"mo"#),
            Some("assistant")
        );
        assert_eq!(head_type(r#"{"type": "user", "message""#), Some("user"));
        // The real CLI's `result` starts with its figures.
        assert_eq!(head_type(r#"{"duration_api_ms":2968787,"st"#), None);
        assert_eq!(head_type("plain text"), None);
        let real_result = r#"{"duration_api_ms":1,"stop_reason":"end_turn","type":"result"}"#;
        assert_eq!(Line::of("out", real_result, real_result), Line::Result);
        // Only a line that may be a result brings its whole text; the others are their head.
        assert_eq!(Line::of("out", r#"{"type":"user","mess"#, ""), Line::Work);
        assert_eq!(
            Line::of("out", r#"{"type":"system","subtype":"task_"#, ""),
            Line::Other
        );
        assert_eq!(
            Line::of("out", r#"{"type":"rate_limit_event","ra"#, ""),
            Line::Other
        );
        assert_eq!(Line::of("in", "", ""), Line::In);
    }

    #[test]
    fn a_turn_begins_at_its_first_sign_of_work_and_ends_at_its_result() {
        use Line::{In, Other, Result, Work};
        // Idle since its answer, whatever Claude reported about the session after it.
        assert_eq!(
            turn([(Other, 5), (Result, 4), (Work, 3), (Work, 2), (In, 1)]),
            Turn::Ended(4)
        );
        // Written to again while it worked: Claude takes the message as a turn of its own after
        // the first one's answer, so that turn is under way although its message came before.
        assert_eq!(
            turn([
                (Work, 7),
                (Work, 6),
                (Result, 5),
                (Work, 4),
                (In, 3),
                (Work, 2),
                (In, 1)
            ]),
            Turn::Open(Some(6))
        );
        // Two messages taken in one turn: one turn, from the first.
        assert_eq!(
            turn([(Work, 6), (In, 5), (Work, 4), (In, 3), (Result, 2)]),
            Turn::Open(Some(3))
        );
        // No answer in sight: when the turn began is not known from these lines.
        assert_eq!(turn([(Work, 2), (In, 1)]), Turn::Open(None));
    }

    #[test]
    fn an_agent_is_at_work_only_mid_turn_in_a_live_session() {
        let t = |m: i64| DateTime::<Utc>::from_timestamp(m * 60, 0).unwrap();
        // A closed session is idle, since its last answer when that is known.
        assert_eq!(
            doing(false, Some(t(1)), Some(&Turn::Ended(t(5)))),
            Doing::Idle(Some(t(5)))
        );
        assert_eq!(
            doing(false, None, Some(&Turn::Open(None))),
            Doing::Idle(None)
        );
        // A live session that answered is idle too.
        assert_eq!(
            doing(true, Some(t(1)), Some(&Turn::Ended(t(5)))),
            Doing::Idle(Some(t(5)))
        );
        // A new run whose message is not recorded yet: the answer is the last run's.
        assert_eq!(
            doing(true, Some(t(9)), Some(&Turn::Ended(t(5)))),
            Doing::Working(Some(t(9)))
        );
        // At work since its turn began, never before its run did.
        assert_eq!(
            doing(true, Some(t(1)), Some(&Turn::Open(Some(t(7))))),
            Doing::Working(Some(t(7)))
        );
        assert_eq!(
            doing(true, Some(t(9)), Some(&Turn::Open(Some(t(7))))),
            Doing::Working(Some(t(9)))
        );
        // Not looked up: a live session counts as at work.
        assert_eq!(doing(true, Some(t(1)), None), Doing::Working(Some(t(1))));
    }
}
