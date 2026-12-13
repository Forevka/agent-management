//! `fleet session ...`: joining one of the owner's own Claude Code sessions to the fleet.
//!
//! Run from inside an interactive session (the owner tells it "connect to the fleet"). The node
//! decides who is asking from the process tree, so nothing here is a credential: the commands only
//! say where the session is and which Claude Code session it is (see the node's `session`).
//!
//! Joining is two commands, because Claude Code's Bash tool shows a command's output only when it
//! ends, and stops waiting for it after two minutes: `join` prints the code the owner's card
//! shows and ends at once; `status --wait` waits a while for the owner's answer.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use serde_json::{Value, json};

use crate::ipc::{self, IpcRequest};

#[derive(Debug, Subcommand)]
pub enum SessionCmd {
    /// Ask to join the fleet. Prints the four letters the owner's card (Telegram, the web) shows,
    /// and ends; `fleet session status --wait` then waits for their answer. Once joined this
    /// session reads the fleet and works on a task of its own, its work accounted there; what it
    /// does to other tasks or tickets asks the owner first.
    Join,
    /// Say what this session works on: a new task (`--title`, in this folder's project or
    /// `--project`), a Jira ticket (`--ticket BIOINS-6250`), or an existing task (`--task F-2240`,
    /// whose agent is stopped first). A project the fleet does not have is asked of the owner.
    Scope {
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        ticket: Option<String>,
        #[arg(long)]
        task: Option<String>,
        /// What the work is, for the task's page ("-" reads it from stdin).
        #[arg(long)]
        brief: Option<String>,
    },
    /// Leave the fleet. The task waits for you; with `--handoff` the fleet resumes this same
    /// session on this machine once you close its window, and finishes the task.
    Leave {
        #[arg(long)]
        handoff: bool,
    },
    /// Whether this session is joined, and on what; with `--wait`, waits up to 100 seconds for
    /// the owner's answer to a join (run it again until it comes).
    Status {
        #[arg(long)]
        wait: bool,
    },
    /// Install the prompt hook (once per machine): what the fleet writes to a joined session's
    /// task then shows when you send your next message. Sessions started before it get messages
    /// only with their fleet commands.
    Setup,
    /// The prompt hook itself (Claude Code runs it; prints what waits for a joined session).
    Hook,
}

pub async fn run(cmd: SessionCmd) -> Result<i32> {
    match cmd {
        SessionCmd::Setup => {
            let path = setup()?;
            println!(
                "The fleet's prompt hook is in {}. Claude Code sessions you start from now on show \
                 what the fleet writes to them when you send a message.",
                path.display()
            );
            return Ok(0);
        }
        SessionCmd::Hook => {
            // Never fails the owner's prompt: anything that goes wrong prints nothing.
            let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut String::new());
            if let Ok(addr) = node_addr()
                && let Ok(Ok(r)) = tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    call(&addr, "session_hook", json!({})),
                )
                .await
                && r.ok
                && !r.result.is_empty()
            {
                println!("{}", r.result);
            }
            return Ok(0);
        }
        _ => {}
    }
    let addr = node_addr()?;
    let (tool, args) = match cmd {
        SessionCmd::Join => {
            let cwd = std::env::current_dir()
                .map(|d| d.display().to_string())
                .unwrap_or_default();
            let session_id = std::env::var("CLAUDE_CODE_SESSION_ID").ok();
            let transcript = session_id
                .as_deref()
                .and_then(|sid| transcript_path(Path::new(&cwd), sid));
            // Hints only: the node checks each against what the OS says.
            (
                "session_join",
                json!({
                    "cwd": cwd,
                    "claude_pid": std::env::var("CLAUDE_PID").ok().and_then(|p| p.parse::<u64>().ok()),
                    "session_id": session_id,
                    "transcript": transcript.map(|t| t.display().to_string()),
                }),
            )
        }
        SessionCmd::Scope {
            title,
            project,
            ticket,
            task,
            brief,
        } => {
            if title.is_none() && ticket.is_none() && task.is_none() {
                bail!("say what this session works on: --title, --ticket or --task");
            }
            let brief = match brief.as_deref() {
                Some("-") => {
                    let mut s = String::new();
                    std::io::Read::read_to_string(&mut std::io::stdin(), &mut s)?;
                    Some(s)
                }
                other => other.map(str::to_owned),
            };
            (
                "session_scope",
                json!({"title": title, "project": project, "ticket": ticket, "task": task,
                       "brief": brief}),
            )
        }
        SessionCmd::Leave { handoff } => ("session_leave", json!({"handoff": handoff})),
        SessionCmd::Status { wait } => ("session_status", json!({"wait": wait})),
        SessionCmd::Setup | SessionCmd::Hook => unreachable!(),
    };
    let r = call(&addr, tool, args).await?;
    if r.ok {
        println!("{}", r.result);
        Ok(0)
    } else {
        eprintln!("error: {}", r.result);
        Ok(1)
    }
}

async fn call(addr: &str, tool: &str, args: Value) -> Result<ipc::IpcResponse> {
    ipc::call(
        addr,
        &IpcRequest {
            token: String::new(),
            tool: tool.into(),
            args: args.to_string(),
        },
    )
    .await
    .with_context(|| format!("the fleet node at {addr} did not answer"))
}

/// Where this machine's node listens, for one of the owner's own sessions: the address the node
/// writes into its data directory (`FLEET_DATA_DIR`, which the Windows installer sets for the
/// user, or the default places), and only once the OS confirms that the process listening there
/// is the node that wrote it (the pid it names, a `fleet` executable). A session's fleet commands
/// carry what it is working on, so they must not go to whatever process an agent put on a port
/// and named in a file or in `FLEET_IPC_ADDR`; that variable is taken only when it names the
/// same address.
pub fn node_addr() -> Result<String> {
    let (addr, pid) = written_addr()?;
    if let Ok(a) = std::env::var("FLEET_IPC_ADDR")
        && !a.is_empty()
        && a != addr
    {
        bail!(
            "FLEET_IPC_ADDR ({a}) is not where this machine's node says it listens ({addr}): \
             not talking to it"
        );
    }
    let at: std::net::SocketAddr = addr
        .parse()
        .with_context(|| format!("{} names no address", crate::session::IPC_FILE))?;
    let listener = crate::procs::listener_pid(at);
    let name = listener.and_then(crate::procs::name_of).unwrap_or_default();
    if listener != Some(pid) || !name.starts_with("fleet") {
        bail!(
            "the process listening at {addr} is not the fleet node that wrote {} (pid {pid}): \
             not talking to it",
            crate::session::IPC_FILE
        );
    }
    Ok(addr)
}

/// The address and pid the node wrote into its data directory.
fn written_addr() -> Result<(String, u32)> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("FLEET_DATA_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .into_iter()
        .collect();
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("fleet"))
    } else {
        std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/share/fleet"))
    };
    if let Some(b) = base {
        dirs.push(b.join("data"));
        dirs.push(b);
    }
    for d in dirs {
        if let Ok(text) = std::fs::read_to_string(d.join(crate::session::IPC_FILE))
            && let Ok(v) = serde_json::from_str::<Value>(&text)
            && let Some(addr) = v["addr"].as_str()
            && let Some(pid) = v["pid"].as_u64()
        {
            return Ok((addr.to_owned(), pid as u32));
        }
    }
    bail!(
        "no fleet node runs for this user on this machine (no {} found)",
        crate::session::IPC_FILE
    )
}

/// Claude Code's transcript of session `sid` started in `cwd`: `<config>/projects/<slug>/<sid>.jsonl`,
/// the slug being the folder with every character but letters and digits as `-`; else wherever
/// under `projects/` a file of that name is.
pub fn transcript_path(cwd: &Path, sid: &str) -> Option<PathBuf> {
    let config = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            let home = if cfg!(windows) {
                std::env::var_os("USERPROFILE")
            } else {
                std::env::var_os("HOME")
            }?;
            Some(PathBuf::from(home).join(".claude"))
        })?;
    let projects = config.join("projects");
    let direct = projects.join(slug(cwd)).join(format!("{sid}.jsonl"));
    if direct.is_file() {
        return Some(direct);
    }
    std::fs::read_dir(&projects)
        .ok()?
        .flatten()
        .map(|e| e.path().join(format!("{sid}.jsonl")))
        .find(|p| p.is_file())
}

/// Claude Code's folder name for a working directory.
pub fn slug(cwd: &Path) -> String {
    cwd.display()
        .to_string()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// Adds the prompt hook to the owner's Claude Code settings, keeping everything else there. Run
/// again, it changes nothing.
fn setup() -> Result<PathBuf> {
    let config = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            let home = if cfg!(windows) {
                std::env::var_os("USERPROFILE")
            } else {
                std::env::var_os("HOME")
            }?;
            Some(PathBuf::from(home).join(".claude"))
        })
        .context("no home folder to find Claude Code's settings in")?;
    let path = config.join("settings.json");
    let mut v: Value = match std::fs::read_to_string(&path) {
        Ok(t) => serde_json::from_str(&t)
            .with_context(|| format!("{} is not JSON; fix it first", path.display()))?,
        Err(_) => json!({}),
    };
    let exe = std::env::current_exe()?;
    let command = format!("\"{}\" session hook", exe.display());
    add_hook(&mut v, &command)?;
    std::fs::create_dir_all(&config)?;
    std::fs::write(&path, serde_json::to_string_pretty(&v)? + "\n")?;
    Ok(path)
}

/// Puts the hook into a settings object under `hooks.UserPromptSubmit`, unless one running
/// `session hook` is there already.
pub fn add_hook(v: &mut Value, command: &str) -> Result<()> {
    let root = v
        .as_object_mut()
        .context("settings must be a JSON object")?;
    let hooks = root
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .context("settings' hooks must be an object")?;
    let list = hooks
        .entry("UserPromptSubmit")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .context("settings' UserPromptSubmit hooks must be a list")?;
    let present = list.iter().any(|m| {
        m["hooks"].as_array().is_some_and(|hs| {
            hs.iter().any(|h| {
                h["command"]
                    .as_str()
                    .is_some_and(|c| c.ends_with("session hook"))
            })
        })
    });
    if !present {
        list.push(json!({"hooks": [{"type": "command", "command": command}]}));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_codes_folder_name_for_a_directory() {
        assert_eq!(
            slug(Path::new(r"C:\repos\agent-management")),
            "C--repos-agent-management"
        );
        assert_eq!(slug(Path::new("/home/me/x.y")), "-home-me-x-y");
    }

    #[test]
    fn the_hook_is_added_once_and_keeps_what_is_there() {
        let mut v = json!({"model": "opus", "hooks": {"Stop": [{"hooks": []}]}});
        add_hook(&mut v, "\"fleet\" session hook").unwrap();
        add_hook(&mut v, "\"fleet\" session hook").unwrap();
        assert_eq!(v["model"], "opus");
        assert!(v["hooks"]["Stop"].is_array());
        assert_eq!(v["hooks"]["UserPromptSubmit"].as_array().unwrap().len(), 1);
        assert!(add_hook(&mut json!([]), "x").is_err());
    }
}
