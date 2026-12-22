//! Compacting a long session before its next turn.
//!
//! A task keeps one Claude session from start to finish, resumed across runs, and every call
//! re-reads the whole of it: F-2240's feature owner reached 460k tokens of context and its ticket
//! sessions up to 629k, none compacted (Claude compacts on its own only near the window's end,
//! which on a 1M window is far off), and each turn cost more than the last. So when a worker's or
//! a feature owner's session is about to start a new turn with its context at
//! `FLEET_COMPACT_AT_TOKENS` or more, the orchestrator sends `/compact` first ([`COMMAND`]), and
//! then the text the turn is for, with a note ([`after`]): the conversation is now a summary, the
//! brief again, and whom to ask when something the summary left out is needed (its feature owner,
//! for a feature's ticket, and the orchestrator).
//!
//! The brain's session is compacted the same way, at a threshold of its own
//! (`FLEET_BRAIN_COMPACT_AT_TOKENS`): it is one conversation for months, and from about 500k
//! tokens on it began to write its answers to the owner in its session only, never sending them
//! (4 of 8 messages, against 3 of the 80 before; 2026-12-17). What its summary must keep is its
//! own ([`BRAIN_COMMAND`]), and the turn the compaction takes is counted apart from the owner's
//! (see `secretary::Turns`).
//!
//! The secretary's is too, sooner still (`FLEET_SECRETARY_COMPACT_AT_TOKENS`): it is given every
//! message the owner receives, on a small model, and each of its turns re-read 650k-700k tokens
//! of batches long dealt with. What it needs of them is in the database (its todos, its rules,
//! what it decided), so its summary is short ([`SECRETARY_COMMAND`]).
//!
//! Checked with the real CLI (2.1.341, stream-json both ways): `/compact <instructions>` as a
//! message runs Claude's compaction with those instructions (a `status` line `compacting`, then
//! one with `compact_result` `success` or `failed`, a `compact_boundary` with `pre_tokens` and
//! `post_tokens`, and a `result` with `num_turns` 0), and a message written right after it is
//! taken as a turn of its own once the compaction is over, in a live session and as a resumed
//! process's first two messages alike. One that arrives while a turn runs waits for that turn's
//! end and is then its own turn too: never compaction under a turn in progress. So a node needs
//! nothing new: the two go as they always did, a run's prompt then a `SendToRun`, or two
//! `SendToRun`s.
//!
//! Only between turns, so the note's place in the conversation is right. The session's size is
//! what its newest call on the main thread (not a subagent's, nor one of Claude's own synthetic
//! messages, which report no usage) said it sent, read from the task's transcript; a
//! `compact_boundary` since then means it was compacted already. The node keeps no `status` lines,
//! so a compaction that failed is told by what the transcript lacks: a `/compact` sent with no
//! boundary after it. That one is not tried again for [`RETRY_AFTER_HOURS`], and nothing is
//! compacted while one is still in flight.

use std::collections::HashMap;

use anyhow::Result;
use serde_json::Value;

use crate::core::Orchestrator;
use crate::model::TaskRow;

/// What the orchestrator sends to compact a session: Claude's command, with what the summary must
/// keep for the agent to go on without asking.
pub const COMMAND: &str = "/compact Keep what this task needs to go on: its goal and brief, the \
     approved plan, the checklist with what is done and what is left, the decisions taken and \
     why, what the human, the orchestrator and other agents said that still holds, the worktree, \
     branch, commits and merge request with their state, armed wakeups, open questions, and \
     exactly what comes next.";

/// [`COMMAND`] for the brain: it has no plan or branch, but what the owner asked and decided, what
/// it follows, and how its answers reach them.
pub const BRAIN_COMMAND: &str = "/compact Keep what you need to go on as the orchestrator: what \
     the owner asked for and what of it is still open, with where they wrote (General, or a \
     project's \"needs you\"); the decisions, preferences and rules they gave you; the tasks, \
     features, merge requests and tickets you follow, by key, each with its state and whom it \
     waits on; what you promised to do or check, armed wakeups, and proposals and questions not \
     yet answered; and that the owner reads only what you send with `fleet agent reply` (with \
     `--project <slug>` when they wrote in that project's \"needs you\"), never what you write \
     in your own session.";

/// [`COMMAND`] for the secretary: its todos, rules and decisions are kept by the fleet, so what
/// is left is what the owner told it and what is still going on.
pub const SECRETARY_COMMAND: &str = "/compact Keep what you need to go on as the owner's \
     secretary: what the owner told you about people, priorities and how they want messages \
     handled, in their words; what they asked you that is not answered yet; which conversations \
     are still going on, who waits on whom in each, and the todo (T-n) each belongs to; and that \
     you act only through `fleet agent`. Leave out messages already dealt with: the todos, the \
     rules and every message can be read again.";

/// Starts the note the text after a compaction carries, so a text handed back and delivered again
/// is not given a second one.
const NOTE_START: &str = "[The orchestrator compacted your session";

/// How many of a task's newest lines out are looked through for its session's newest call. Calls
/// on the main thread come every few lines; a turn spent in subagents for longer than this is
/// simply not compacted until it has made one.
const LOOK_BACK: i64 = 2000;

/// How much of the brief the note gives again: the start of a long one, the summary having the
/// rest.
const BRIEF_CHARS: usize = 6000;

/// How long after a `/compact` that left no boundary (it failed, or has not finished) the session
/// is not sent another: a compaction that keeps failing must not cost a call before every turn.
const RETRY_AFTER_HOURS: i32 = 6;

/// The least `FLEET_COMPACT_AT_TOKENS`, `FLEET_BRAIN_COMPACT_AT_TOKENS` and
/// `FLEET_SECRETARY_COMPACT_AT_TOKENS` may be (when not 0): a compacted session still carries its
/// system prompt, tools, the files Claude restores and the note, tens of thousands of tokens, and
/// a threshold below that would compact it again before every turn.
pub const MIN_TOKENS: i64 = 100_000;

/// The context at which this task's session is compacted, if it ever is: a worker's and a
/// feature owner's at `FLEET_COMPACT_AT_TOKENS`, the brain's at `FLEET_BRAIN_COMPACT_AT_TOKENS`,
/// the secretary's at `FLEET_SECRETARY_COMPACT_AT_TOKENS` (`0` turns any of them off). Not the fleet's other sessions (replaced, not compacted, when they go
/// wrong), and not a planner's, which is short and sealed.
fn threshold(o: &Orchestrator, task: &TaskRow) -> Option<i64> {
    let at = if is_brain(task) {
        o.cfg.brain_compact_at_tokens
    } else if is_secretary(task) {
        o.cfg.secretary_compact_at_tokens
    } else if crate::model::is_builtin_task(&task.id) || task.is_estimate() {
        return None;
    } else {
        o.cfg.compact_at_tokens
    };
    (at > 0).then_some(at)
}

fn is_brain(task: &TaskRow) -> bool {
    task.id == crate::model::BRAIN_TASK
}

fn is_secretary(task: &TaskRow) -> bool {
    task.id == crate::model::SECRETARY_TASK
}

/// The command that compacts this task's session.
pub fn command(task: &TaskRow) -> &'static str {
    if is_brain(task) {
        BRAIN_COMMAND
    } else if is_secretary(task) {
        SECRETARY_COMMAND
    } else {
        COMMAND
    }
}

/// What a line out of a session says about its size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Seen {
    /// A call on the main thread, with the context it sent (input, cache read and cache written).
    Context(i64),
    /// Compacted since its newest call.
    Compacted,
}

/// What `line` (one of a task's lines out, already one of the kinds [`due`] selects) says.
fn seen(line: &str) -> Option<Seen> {
    let v: Value = serde_json::from_str(line).ok()?;
    match (v["type"].as_str()?, v["subtype"].as_str()) {
        ("assistant", _) if v["parent_tool_use_id"].is_null() => {
            let u = &v["message"]["usage"];
            let n = |k: &str| u[k].as_i64().unwrap_or(0);
            Some(Seen::Context(
                n("input_tokens") + n("cache_read_input_tokens") + n("cache_creation_input_tokens"),
            ))
        }
        ("system", Some("compact_boundary")) => Some(Seen::Compacted),
        _ => None,
    }
}

/// The context of `session`, a session of `task`, when it is due to be compacted (at least the
/// threshold, not compacted since its newest call, and no `/compact` lately that came to
/// nothing); `None` otherwise.
pub async fn due(o: &Orchestrator, task: &TaskRow, session: &str) -> Result<Option<i64>> {
    let Some(at) = threshold(o, task).filter(|_| !session.is_empty()) else {
        return Ok(None);
    };
    // Put into a pattern below: a session id is a UUID, and anything else is not looked for.
    if !session
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Ok(None);
    }
    // Only each line's first characters are read to pick the kinds that count (Postgres
    // decompresses no more for `left`), with no reliance on how the JSON is spaced; and a line of
    // another session is never taken for this one's: a task's session can change (a fresh one
    // after its node was revoked).
    let newest: Option<String> = sqlx::query_scalar(
        "select e.data from (
             select id, data, replace(left(data, 64), ' ', '') as head from task_events
              where task_id = $1 and kind = 'out' order by id desc limit $3) e
          where (e.head like '{\"type\":\"assistant\",%'
                 or e.head like '{\"type\":\"system\",\"subtype\":\"compact!_boundary\"%' escape '!')
            and e.data ~ $2
            and (e.head not like '{\"type\":\"assistant\",%'
                 or (e.data ~ '\"parent_tool_use_id\":\\s*null'
                     and e.data !~ '\"model\":\\s*\"<synthetic>\"'))
          order by e.id desc limit 1",
    )
    .bind(&task.id)
    .bind(format!("\"session_id\":\\s*\"{session}\""))
    .bind(LOOK_BACK)
    .fetch_optional(&o.db)
    .await?;
    let tokens = match newest.as_deref().and_then(seen) {
        Some(Seen::Context(n)) if n >= at => n,
        _ => return Ok(None),
    };
    // The task's newest `/compact`, and whether a boundary came after it: none means it failed
    // (Claude said so in a `status` line the node does not keep) or is still running.
    let tried: Option<(bool, bool)> = sqlx::query_as(
        "select c.at > now() - make_interval(hours => $3),
                exists(select 1 from task_events b
                        where b.task_id = $1 and b.kind = 'out' and b.id > c.id
                          and replace(left(b.data, 64), ' ', '')
                              like '{\"type\":\"system\",\"subtype\":\"compact!_boundary\"%' escape '!')
           from (select id, at from task_events
                  where task_id = $1 and kind = 'in' and left(data, 9) = '/compact ' and data = $2
                  order by id desc limit 1) c",
    )
    .bind(&task.id)
    .bind(command(task))
    .bind(RETRY_AFTER_HOURS)
    .fetch_optional(&o.db)
    .await?;
    if let Some((recent, compacted)) = tried
        && recent
        && !compacted
    {
        return Ok(None);
    }
    Ok(Some(tokens))
}

/// [`due`] for a live session about to be handed a text: only while it is idle between turns
/// (see `stuck::doing`), never under a turn in progress.
pub async fn due_live(o: &Orchestrator, task: &TaskRow) -> Result<Option<i64>> {
    let Some(session) = task.session_id.as_deref() else {
        return Ok(None);
    };
    if !task.running || threshold(o, task).is_none() {
        return Ok(None);
    }
    let turns: HashMap<_, _> = crate::stuck::turns(o, std::slice::from_ref(&task.id)).await?;
    let idle = matches!(
        crate::stuck::doing(task.running, task.dispatched_at, turns.get(&task.id)),
        crate::stuck::Doing::Idle(_)
    );
    if !idle {
        return Ok(None);
    }
    due(o, task, session).await
}

/// `text`, the text a compacted session's next turn is for, with the note that tells the agent
/// what happened, gives its brief again (unless `text` has it), and says whom to ask.
pub async fn after(o: &Orchestrator, task: &TaskRow, tokens: i64, text: &str) -> String {
    if carries_note(text) {
        return text.to_owned();
    }
    if is_brain(task) {
        return format!("{}{NOTE_END}{text}", brain_note(tokens));
    }
    if is_secretary(task) {
        return format!("{}{NOTE_END}{text}", secretary_note(tokens));
    }
    // A feature's ticket asks its feature owner first: it planned how the ticket fits.
    let owner = match feature_owner(o, &task.id).await {
        Ok(owner) => owner,
        Err(e) => {
            tracing::warn!("finding {}'s feature owner failed: {e:#}", task.id);
            None
        }
    };
    let ask = match owner {
        Some(owner) => format!(
            "your feature owner, the agent \"{owner}\", planned how this ticket fits the feature \
             (`fleet agent tell \"{owner}\" \"...\"`), and the orchestrator knows the fleet and \
             this task's history (`fleet agent tell orchestrator \"...\"`)."
        ),
        None => "the orchestrator knows the fleet and this task's history (`fleet agent tell \
                 orchestrator \"...\"`)."
            .to_owned(),
    };
    let brief = crate::prompts::task_prompt(task);
    let brief = if text.contains(brief.trim()) {
        String::new()
    } else {
        format!(
            "\n\nYour task's brief, as you were given it{}:\n\n{}",
            if brief.chars().count() > BRIEF_CHARS {
                " (its start, cut at a line)"
            } else {
                ""
            },
            brief_start(&brief)
        )
    };
    format!(
        "{NOTE_START} before this message: its context had grown to about {}k tokens, so what \
         came before is now a summary. If something you need is missing from it (what was \
         decided, what is done, what comes next), ask rather than guess: {ask} Their answer \
         arrives as a message; carry on meanwhile with what does not depend on it. Ask only what \
         you cannot find in your worktree, the ticket or the merge request, and the human \
         (`fleet agent ask`) only what is theirs to decide.]{brief}{NOTE_END}{text}",
        tokens / 1000
    )
}

/// The brain's note: it has no brief and nobody above it to ask, but it can look anything up.
fn brain_note(tokens: i64) -> String {
    format!(
        "{NOTE_START} before this message: its context had grown to about {}k tokens, so what \
         came before is now a summary (unless that failed, and you still have it all). If \
         something you need is missing from it, look it up \
         rather than guess: `fleet agent tasks`, `fleet agent task-log F-n`, `fleet agent \
         feature list`, `fleet agent item Q-n` and your memory have it; ask the owner only what \
         none of them says. The owner reads only what you send with `fleet agent reply`.]",
        tokens / 1000
    )
}

/// The secretary's note: what it can read again.
fn secretary_note(tokens: i64) -> String {
    format!(
        "{NOTE_START} before this message: its context had grown to about {}k tokens, so what \
         came before is now a summary (unless that failed, and you still have it all). Nothing \
         is lost: `fleet agent todo list`, `fleet agent rule list`, `fleet agent feed read` and \
         your memory have what the summary left out. Do not triage or answer again what was \
         already dealt with.]",
        tokens / 1000
    )
}

/// The start of `brief`, at most [`BRIEF_CHARS`], cut at the end of a line: a brief quotes others'
/// words as JSON strings, one per line, and a cut inside one would leave it open over what follows.
fn brief_start(brief: &str) -> &str {
    let Some((limit, _)) = brief.char_indices().nth(BRIEF_CHARS) else {
        return brief;
    };
    match brief[..limit].rfind('\n') {
        Some(i) => &brief[..i],
        None => "",
    }
}

/// The name of the agent that owns the feature `task` is a ticket of, if it is one.
async fn feature_owner(o: &Orchestrator, task: &str) -> Result<Option<String>> {
    Ok(sqlx::query_scalar(
        "select a.name from feature_members m
           join tasks f on f.id = m.feature_task
           join agents a on a.id = f.agent_id
          where m.task_id = $1 and m.state <> 'dropped'
          limit 1",
    )
    .bind(task)
    .fetch_optional(&o.db)
    .await?)
}

/// Between the note (with the brief) and the text a compacted session's next turn is for: words
/// no brief has, as a ticket's text may well have a Markdown rule.
const NOTE_END: &str = "\n\n(End of the orchestrator's note. What this turn is for:)\n\n";

/// `text` without the note [`after`] put before it: what the turn is for, as the task's history
/// shows it.
pub fn without_note(text: &str) -> &str {
    if text.trim_start().starts_with(NOTE_START)
        && let Some(i) = text.find(NOTE_END)
    {
        return &text[i + NOTE_END.len()..];
    }
    text
}

/// What the task's page says when its session is compacted (the orchestrator's own note).
pub fn page_note(task: &TaskRow, tokens: i64) -> String {
    format!(
        "🗜 The session's context had grown to about {}k tokens: compacting it before its next turn \
         ({}).",
        tokens / 1000,
        if is_brain(task) {
            "FLEET_BRAIN_COMPACT_AT_TOKENS"
        } else if is_secretary(task) {
            "FLEET_SECRETARY_COMPACT_AT_TOKENS"
        } else {
            "FLEET_COMPACT_AT_TOKENS"
        }
    )
}

/// Whether `text` is the orchestrator's compaction command: one handed back by a run that was gone
/// is not delivered again as a message, since the session it was for is compacted (or not) when
/// its next text goes.
pub fn is_command(text: &str) -> bool {
    text == COMMAND || text == BRAIN_COMMAND || text == SECRETARY_COMMAND
}

/// Whether `text` is one that followed a compaction (it carries [`after`]'s note). Handed back by
/// a run that never started, its texts are back in the task's queue already (they were the run's,
/// in `messages`), so it is not delivered again.
pub fn carries_note(text: &str) -> bool {
    text.trim_start().starts_with(NOTE_START)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_main_thread_call_says_its_context() {
        let line = r#"{"type":"assistant","message":{"usage":{"input_tokens":3,"cache_creation_input_tokens":1200,"cache_read_input_tokens":700000,"output_tokens":9}},"parent_tool_use_id":null,"session_id":"s"}"#;
        assert_eq!(seen(line), Some(Seen::Context(701_203)));
        // A subagent's call is not the session's context.
        let sub = line.replace(
            r#""parent_tool_use_id":null"#,
            r#""parent_tool_use_id":"toolu_1""#,
        );
        assert_eq!(seen(&sub), None);
    }

    #[test]
    fn a_compaction_is_seen() {
        let boundary = r#"{"type":"system","subtype":"compact_boundary","session_id":"s","compact_metadata":{"trigger":"manual","pre_tokens":39450,"post_tokens":1315}}"#;
        assert_eq!(seen(boundary), Some(Seen::Compacted));
        let compacting =
            r#"{"type":"system","subtype":"status","status":"compacting","session_id":"s"}"#;
        assert_eq!(seen(compacting), None);
    }

    #[test]
    fn a_long_brief_is_cut_at_a_line() {
        let short = "# Task x: y\n\nshort\n";
        assert_eq!(brief_start(short), short);
        let line = format!("\"{}\"\n", "q".repeat(100));
        let long = line.repeat(100);
        let cut = brief_start(&long);
        assert!(cut.len() <= BRIEF_CHARS && !cut.is_empty());
        // Every quoted line it keeps is whole.
        assert!(cut.lines().all(|l| l.starts_with('"') && l.ends_with('"')));
    }

    #[test]
    fn only_a_note_at_the_start_counts() {
        assert!(carries_note(&format!("{NOTE_START} before ...")));
        assert!(!carries_note(&format!(
            "[Message from the human] they wrote {NOTE_START}"
        )));
        assert_eq!(without_note("plain"), "plain");
        let t = format!("{NOTE_START} x]{NOTE_END}[Message from the human] hi");
        assert_eq!(without_note(&t), "[Message from the human] hi");
    }

    #[test]
    fn the_command_is_claudes() {
        assert!(COMMAND.starts_with("/compact "));
        assert!(BRAIN_COMMAND.starts_with("/compact "));
        assert!(SECRETARY_COMMAND.starts_with("/compact "));
        assert!(is_command(COMMAND) && is_command(BRAIN_COMMAND) && is_command(SECRETARY_COMMAND));
        assert!(!is_command("/compact"));
    }
}
