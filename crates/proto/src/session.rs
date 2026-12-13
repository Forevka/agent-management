//! The owner's own Claude Code sessions joined to the fleet (see the orchestrator's `sessions`
//! and the node's `session`).
//!
//! A session the owner opened themselves asks its node to join (`fleet session join`). The node
//! makes sure the request comes from inside an interactive `claude` process that is not one of
//! its own runs, and reports it ([`SessionJoin`]); the owner approves it on a card, and the
//! orchestrator answers with the agent and task the session now speaks as ([`SessionDecision`]).
//! From then on the node forwards that session's fleet commands as that agent's, follows its
//! transcript as the task's output, and says when it leaves ([`SessionLeft`]).

use serde::{Deserialize, Serialize};

/// Node -> orchestrator: a session asks to join. Sent only after [`crate::Body::SessionsWanted`]
/// on the current connection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionJoin {
    /// The node's id for this request, echoed in every later message about it.
    pub request: String,
    /// The session's working directory.
    pub cwd: String,
    /// The interactive `claude` process the node bound the request to, and its start stamp.
    pub claude_pid: u32,
    pub pid_started: Option<u64>,
    /// Claude Code's own session id and transcript file, when the node found them.
    pub session_id: Option<String>,
    pub transcript_path: Option<String>,
    /// Four letters the node made up for this request and handed the session to print, shown on
    /// the approval card so the owner can tell their session from anything else asking. Never
    /// the session's own choice: a code a process picks proves nothing.
    pub code: String,
    /// The `claude` process's executable name, and the process chain from the asking command up
    /// to it (`name (pid)`, nearest first), for the card.
    pub exe: String,
    pub chain: Vec<String>,
}

/// Orchestrator -> node: the owner's decision on a join, or a change of what an approved session
/// speaks as (after `fleet session scope`). Sent only to a node that `node_is_current`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionDecision {
    pub request: String,
    pub approved: bool,
    /// Why it was refused, or what the session now works on: shown to the session.
    pub text: String,
    pub agent_id: String,
    pub task_id: String,
    pub run_id: String,
}

/// Orchestrator -> node: the session is no longer the fleet's (its task was stopped, or the join
/// expired). Sent only to a node that `node_is_current`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionEnd {
    pub request: String,
    pub reason: String,
}

/// Node -> orchestrator: an approved session left (`fleet session leave`), its `claude` process
/// exited, or the orchestrator ended it (a stop; `exited` false). A hand-off is asked for with
/// `handoff`, and done only once `exited` says the interactive process is gone. Also the node's
/// answer to an approval for a join it no longer waits for (`exited` true): nothing is bound.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionLeft {
    pub request: String,
    pub handoff: bool,
    pub exited: bool,
}
