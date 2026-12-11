//! Watches: a wakeup the node checks instead of the agent (see the orchestrator's `wakeups`).
//!
//! An agent waiting on something a command can check (a pipeline, a merge request, a deploy)
//! used to be woken on a timer to look for itself, which resumes its whole session to read one
//! status line. A watch hands the check to the node: the orchestrator, still the clock, sends a
//! [`WatchCheck`] when one is due; the node runs the command where the agent works, decides
//! whether the condition holds (deterministically, or by asking a small model), and answers with
//! a [`WatchChecked`]. Only a check whose condition holds wakes the agent.

use serde::{Deserialize, Serialize};

use crate::SecretFile;

/// The most of a check's output that is kept and sent on: its last part, where a status or an
/// error usually is.
pub const OUTPUT_MAX: usize = 16 * 1024;

/// The longest a check's command may run before the node kills it (and every process it
/// started).
pub const TIMEOUT_MAX_SECS: u32 = 120;

/// Orchestrator -> node: run one check of a watch now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WatchCheck {
    /// This check's own id, echoed in the answer (`<wakeup>-<n>`).
    pub id: String,
    pub wakeup_id: i64,
    pub task_id: String,
    pub project: String,
    /// The command, run by the node's shell (Git Bash on Windows, as an agent's Bash tool).
    pub command: String,
    /// Where the agent was when it armed the watch. The node runs the command there only when it
    /// is the project's checkout or one of its repository's worktrees; otherwise in the checkout.
    pub dir: Option<String>,
    /// The project's secrets, as a spawn carries them: `fleet secret get`/`exec` work in the
    /// command, and every value is removed from the output.
    pub secret_files: Vec<SecretFile>,
    pub timeout_secs: u32,
    /// The deterministic conditions; all that are set must hold.
    pub until_exit: Option<i32>,
    pub until_match: Option<String>,
    /// Holds when the output differs from the last check's (`previous_digest`); the first check
    /// only records it.
    pub on_change: bool,
    pub previous_digest: Option<String>,
    /// A condition in words for a small model, asked only once the deterministic ones hold.
    pub judge: Option<WatchJudge>,
}

/// The small model's part of a check.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WatchJudge {
    /// The agent's condition, in its own words.
    pub condition: String,
    /// The model to ask (`claude-haiku-5-5` unless the owner set another).
    pub model: String,
}

/// Node -> orchestrator: what one [`WatchCheck`] found. Sent only in answer to one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WatchChecked {
    pub id: String,
    pub wakeup_id: i64,
    /// Why the check could not run at all (no checkout, no shell, a regex that does not compile).
    /// A command that ran and failed is not an error: its exit code and output are the answer.
    pub error: Option<String>,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    /// The output's last [`OUTPUT_MAX`] bytes, stdout then stderr, with the secrets removed.
    pub output: String,
    /// SHA-256 of the whole output, for `on_change`.
    pub digest: String,
    /// Whether the deterministic conditions held.
    pub matched: bool,
    /// The small model's answer, when it was asked.
    pub verdict: Option<WatchVerdict>,
    /// The outcome: wake the agent now.
    pub wake: bool,
}

/// What the small model decided.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WatchVerdict {
    pub wake: bool,
    pub why: String,
    /// What the agent needs from the output, in a few sentences.
    pub summary: String,
    /// Why the model could not be asked or gave no usable answer (then `wake` is false and the
    /// orchestrator tries again at the next check).
    pub error: Option<String>,
    /// What the call cost, as the CLI reported it.
    pub cost_usd: Option<f64>,
}
