//! `fleet`: one binary for every role in the agent fleet.
//!
//! - `fleet orchestrator`: the coordinator on the VPS (Postgres, Telegram, web UI, iroh hub).
//! - `fleet join <ticket>` / `fleet node`: a host that runs Claude Code agents.
//! - `fleet mcp`: the MCP server Claude starts inside each agent (not run by hand).
//! - `fleet project ...`, `fleet secret ...`, `fleet invite`: small helpers.

use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, bail};
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use fleet_net::{
    Client, ClientConfig, EndpointAddr, InviteTicket, RelayChoice, SecretKey, Server, bind_endpoint,
};
use fleet_node::config::NodeConfig;
use fleet_orchestrator::{Config, MIGRATOR, Orchestrator, Vault, auth::DbAuth, tg::TelegramChat};
use fleet_proto::ALPN;
use iroh::protocol::Router;

#[derive(Parser)]
// `version = BUILD_VERSION` rather than clap's default (the package version): `fleet --version` is how
// an updater asks a binary which release it is, and the package version never changes.
#[command(name = "fleet", version = fleet_proto::BUILD_VERSION, about = "Claude Code agent fleet")]
struct Cli {
    /// Where this host keeps its identity key and state.
    #[arg(long, global = true, env = "FLEET_DATA_DIR")]
    data_dir: Option<PathBuf>,
    /// Relay for NAT traversal: `none`, `n0` (public relays), or your relay's URL. Nodes default
    /// to the relay in their invite ticket.
    #[arg(long, global = true, env = "FLEET_RELAY")]
    relay: Option<String>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the orchestrator (on the VPS). Configured through environment variables.
    Orchestrator {
        /// UDP address for the iroh endpoint.
        #[arg(long, default_value = "0.0.0.0:7700")]
        bind: SocketAddr,
        /// Public IP:port of this host, put in invite tickets.
        #[arg(long, env = "FLEET_PUBLIC_ADDR")]
        public_addr: Option<SocketAddr>,
        /// HTTP address for the web UI (put it behind a TLS reverse proxy).
        #[arg(long, default_value = "127.0.0.1:8080")]
        web_bind: SocketAddr,
    },
    /// Print a single-use invite ticket for a new node (run where the orchestrator runs).
    Invite {
        #[arg(long, env = "FLEET_PUBLIC_ADDR")]
        public_addr: Option<SocketAddr>,
    },
    /// Join the fleet with an invite ticket, then keep running as a node.
    Join {
        ticket: InviteTicket,
        #[arg(long)]
        name: Option<String>,
    },
    /// Run as a node that has already joined.
    Node {
        #[arg(long)]
        name: Option<String>,
    },
    /// Map server-side projects to directories on this host.
    Project {
        #[command(subcommand)]
        cmd: ProjectCmd,
    },
    /// Read task secrets without printing whole files.
    Secret {
        #[command(subcommand)]
        cmd: SecretCmd,
    },
    /// Commands for agent sessions: milestones, questions, messages, feeds, memory.
    #[command(subcommand)]
    Agent(fleet_node::agent_cli::AgentCmd),
    /// Join one of your own Claude Code sessions to the fleet (run from inside it): `join`, then
    /// `status --wait` for your approval, `scope`, `leave [--handoff]`; `setup` installs the
    /// prompt hook once.
    #[command(subcommand)]
    Session(fleet_node::session_cli::SessionCmd),
    /// MCP server for an agent session (started by Claude Code, speaks JSON-RPC on stdio).
    Mcp,
    /// Print this host's endpoint id.
    Id,
    /// Database migrations (uses DATABASE_URL).
    Migrate {
        /// Apply every pending migration in one transaction against the live database, report
        /// what happened, and roll it all back. Exit status 0 only if every one applied. The
        /// updater runs this with a new image before deploying it.
        #[arg(long, required = true)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
enum ProjectCmd {
    /// Map a project slug (created in the web UI) to a local directory.
    Map {
        slug: String,
        dir: PathBuf,
    },
    Unmap {
        slug: String,
    },
    List,
}

#[derive(Subcommand)]
enum SecretCmd {
    /// Print one value from a secrets file (a name like `jira`, or a path).
    Get { file: String, key: String },
    /// Run a command with the variables of one or more secrets files in its environment.
    Exec {
        #[arg(long = "file", required = true)]
        files: Vec<String>,
        #[arg(last = true, required = true)]
        cmd: Vec<String>,
    },
}

/// Runs the real `main` on a thread with room to spare.
///
/// clap's derive builds this whole command tree — every `fleet agent` subcommand and its
/// arguments — on the stack before it looks at a single argument. The tree outgrew Windows' 1 MiB
/// main-thread stack in debug builds, where frames are large: `fleet --version` overflowed before
/// printing anything. Release builds fit, which is why nodes never showed it, but a binary that
/// cannot be built and run locally is one nobody can debug.
fn main() -> Result<()> {
    std::thread::Builder::new()
        .name("main".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(real_main)?
        .join()
        .map_err(|_| anyhow::anyhow!("the main thread panicked"))?
}

fn real_main() -> Result<()> {
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    // A fleet run's role, or one of the owner's own joined sessions' (`fleet agent` inside Claude
    // Code without a run's token): help then shows only what that session may use.
    let role = fleet_node::agent_cli::help_role(
        std::env::var("FLEET_ROLE").ok(),
        std::env::var("FLEET_IPC_TOKEN").is_ok_and(|t| !t.is_empty()),
        std::env::var_os("CLAUDECODE").is_some_and(|v| !v.is_empty()),
        &args,
    );
    let cli = parse(role.as_deref(), args);
    // Logs go to stderr: for `fleet mcp`, stdout is the protocol channel.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,iroh=warn,noq=warn,iroh_relay=warn,sqlx=warn".into()),
        )
        .init();
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(run(cli))
}

/// The command line, as `Cli::parse()` would read it, except in an agent session (the node sets
/// `FLEET_ROLE`): there help shows the session only its own commands, and a group named without
/// a command (or a command that is not there) answers with that help rather than clap's list of
/// every command (`agent_cli::for_role`, `session_help`). Everything parses as before either way.
fn parse(role: Option<&str>, args: Vec<std::ffi::OsString>) -> Cli {
    let mut cmd = fleet_node::agent_cli::for_role(Cli::command(), role);
    let mut matches = match cmd.try_get_matches_from_mut(args.clone()) {
        Ok(m) => m,
        Err(e) => {
            if let Some(help) = fleet_node::agent_cli::session_help(&mut cmd, role, &e, &args) {
                eprint!("{help}");
                std::process::exit(2);
            }
            e.exit()
        }
    };
    Cli::from_arg_matches_mut(&mut matches)
        .map_err(|e| e.format(&mut cmd))
        .unwrap_or_else(|e| e.exit())
}

async fn run(cli: Cli) -> Result<()> {
    let data_dir = cli.data_dir.clone().unwrap_or_else(default_data_dir);
    match cli.cmd {
        Cmd::Mcp => fleet_node::mcp::serve_stdio(fleet_node::mcp::ShimEnv::from_env()?).await,
        Cmd::Agent(cmd) => std::process::exit(fleet_node::agent_cli::run(cmd).await?),
        Cmd::Session(cmd) => std::process::exit(fleet_node::session_cli::run(cmd).await?),
        Cmd::Secret { cmd } => secret(cmd),
        Cmd::Project { cmd } => project(&data_dir, cmd),
        Cmd::Migrate { dry_run: _ } => {
            // Only --dry-run exists: applying migrations for real is what the orchestrator does
            // at startup, under its own checks, and there is no reason for a second way.
            let db = connect_db().await?;
            let run = fleet_orchestrator::preflight::dry_run(&db).await?;
            println!("{} pending migration(s)", run.pending.len());
            for (v, d) in &run.pending {
                let mark = match &run.failed {
                    Some((f, _)) if f == v => "FAIL",
                    Some((f, _)) if f < v => "skip",
                    _ => "ok",
                };
                println!("  {mark:4} {v:04} {d}");
            }
            match run.failed {
                None => {
                    println!("dry run passed; nothing was kept");
                    Ok(())
                }
                Some((v, e)) => {
                    // Printed in full rather than returned, so the updater's log has the
                    // database's own words; the exit status is what it acts on. 75 is
                    // EX_TEMPFAIL: a lock or statement wait ran out, so try again later; 1 means
                    // the migration itself is wrong for this database, so do not deploy it.
                    if run.transient {
                        eprintln!("dry run could not finish at {v:04} (try again later): {e}");
                        std::process::exit(75)
                    }
                    eprintln!("dry run FAILED at {v:04}: {e}");
                    std::process::exit(1)
                }
            }
        }
        Cmd::Id => {
            println!("{}", load_or_create_key(&data_dir)?.public());
            Ok(())
        }
        Cmd::Invite { public_addr } => {
            let key = load_or_create_key(&data_dir)?;
            let addr = orchestrator_addr(&key, cli.relay.as_deref(), public_addr)?;
            let db = connect_db().await?;
            let ticket = InviteTicket::new(addr);
            sqlx::query("insert into invites (secret) values ($1)")
                .bind(&ticket.secret)
                .execute(&db)
                .await?;
            println!("fleet join {ticket}");
            Ok(())
        }
        Cmd::Orchestrator {
            bind,
            public_addr,
            web_bind,
        } => orchestrator(&data_dir, cli.relay.as_deref(), bind, public_addr, web_bind).await,
        Cmd::Join { ticket, name } => {
            std::fs::create_dir_all(&data_dir)?;
            write_atomic(
                &data_dir.join("orchestrator.addr"),
                &hex(&ticket.orchestrator)?,
            )?;
            node(
                &data_dir,
                cli.relay.as_deref(),
                ticket.orchestrator,
                name,
                Some(ticket.secret),
                // `fleet join` only runs until the node is admitted (the installer stops it
                // then); the `fleet node` that follows starts the tray.
                false,
            )
            .await
        }
        Cmd::Node { name } => {
            let path = data_dir.join("orchestrator.addr");
            let text = std::fs::read_to_string(&path).with_context(|| {
                format!(
                    "{} not found; run `fleet join <ticket>` first",
                    path.display()
                )
            })?;
            node(
                &data_dir,
                cli.relay.as_deref(),
                unhex(&text)?,
                name,
                None,
                true,
            )
            .await
        }
    }
}

async fn connect_db() -> Result<sqlx::PgPool> {
    let url = std::env::var("DATABASE_URL").context("DATABASE_URL is required")?;
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(20)
        .connect(&url)
        .await
        .context("connecting to Postgres")
}

async fn orchestrator(
    data_dir: &Path,
    relay: Option<&str>,
    bind: SocketAddr,
    public_addr: Option<SocketAddr>,
    web_bind: SocketAddr,
) -> Result<()> {
    std::fs::create_dir_all(data_dir)?;
    let key = load_or_create_key(data_dir)?;
    let invite_addr = orchestrator_addr(&key, relay, public_addr)?;
    let cfg = Config::from_env()?;
    let vault = Vault::from_hex(
        &std::env::var("FLEET_MASTER_KEY").context("FLEET_MASTER_KEY is required")?,
    )?;
    let tg_token = std::env::var("TELEGRAM_ORCHESTRATOR_TOKEN")
        .context("TELEGRAM_ORCHESTRATOR_TOKEN is required")?;
    let chat_id: i64 = std::env::var("TELEGRAM_CHAT_ID")
        .context("TELEGRAM_CHAT_ID is required")?
        .parse()
        .context("TELEGRAM_CHAT_ID must be a number")?;

    let db = connect_db().await?;
    MIGRATOR
        .run(&db)
        .await
        .context("running database migrations")?;
    // The fleet's own task keys (`F-41`) are only worth having if one of them names exactly one
    // thing, so a project whose Jira key is the same letter stops the orchestrator here rather
    // than leaving the owner with two meanings for the same word.
    let jira_keys: Vec<String> =
        sqlx::query_scalar("select jira_key from projects where jira_key is not null")
            .fetch_all(&db)
            .await
            .context("reading project Jira keys")?;
    fleet_orchestrator::model::check_key_prefix(&jira_keys)?;
    let auth = DbAuth::new(db.clone());

    let ep = bind_endpoint(
        key,
        parse_relay(relay.unwrap_or("n0"))?,
        Some(bind),
        vec![ALPN.to_vec()],
    )
    .await?;
    let (server, events) = Server::new(auth.clone());
    // A node too old for this protocol is refused before any message can reach it; the refusal
    // itself names the release to update to, so it can bring itself back (see `releases`).
    server.set_update_hint(fleet_orchestrator::releases::this_release());
    let router = Router::builder(ep.clone())
        .accept(ALPN, server.clone())
        .spawn();

    // A self-hosted Bot API server (or a test double) can stand in for api.telegram.org.
    let api_url = std::env::var("TELEGRAM_API_URL")
        .ok()
        .filter(|u| !u.is_empty());
    let bot = match &api_url {
        Some(url) => fleet_telegram::Bot::with_base_url(tg_token, url.clone())?,
        None => fleet_telegram::Bot::new(tg_token)?,
    };
    let me = bot
        .get_me()
        .await
        .context("the orchestrator bot token is invalid")?;
    let chat = Arc::new(TelegramChat::new(bot.clone(), chat_id));
    let o = Orchestrator::new(db, vault, server, chat, cfg, auth);
    *o.invite_addr.write().unwrap() = Some(invite_addr);
    // Before anything is sent: a restart while the owner is away must not ping them.
    fleet_orchestrator::away::load(&o).await?;

    tokio::spawn(o.clone().run_node_events(events));
    tokio::spawn(o.clone().run_housekeeping());
    tokio::spawn(fleet_orchestrator::tg::run_updates(o.clone(), bot, chat_id));
    tokio::spawn(fleet_orchestrator::feeds::run_feeds(o.clone()));
    tokio::spawn(fleet_orchestrator::secretary::run(o.clone()));
    tokio::spawn(fleet_orchestrator::triage::run(o.clone()));
    tokio::spawn(fleet_orchestrator::wakeups::run(o.clone()));

    tracing::info!(id = %ep.id(), %bind, %web_bind, bot = ?me.username, "orchestrator up");
    let listener = tokio::net::TcpListener::bind(web_bind).await?;
    let web = axum::serve(listener, fleet_orchestrator::web::router(o.clone()));
    tokio::select! {
        r = web => r?,
        _ = tokio::signal::ctrl_c() => tracing::info!("shutting down"),
    }
    router.shutdown().await?;
    Ok(())
}

/// The address nodes dial: our key, the public IP:port, and our relay if it is a custom one.
fn orchestrator_addr(
    key: &SecretKey,
    relay: Option<&str>,
    public_addr: Option<SocketAddr>,
) -> Result<EndpointAddr> {
    let mut addr = EndpointAddr::new(key.public());
    if let Some(ip) = public_addr {
        addr = addr.with_ip_addr(ip);
    }
    if let RelayChoice::Custom(url) = parse_relay(relay.unwrap_or("n0"))? {
        addr = addr.with_relay_url(url);
    }
    if addr.is_empty() {
        bail!(
            "set FLEET_PUBLIC_ADDR (and/or FLEET_RELAY to your relay) so nodes can find the orchestrator"
        );
    }
    Ok(addr)
}

async fn node(
    data_dir: &Path,
    relay: Option<&str>,
    orchestrator: EndpointAddr,
    name: Option<String>,
    join_secret: Option<String>,
    with_tray: bool,
) -> Result<()> {
    std::fs::create_dir_all(data_dir)?;
    let key = load_or_create_key(data_dir)?;
    // Without an explicit relay, use the one the orchestrator advertises.
    let relay = match relay {
        Some(r) => parse_relay(r)?,
        None => orchestrator
            .addrs
            .iter()
            .find_map(|a| match a {
                iroh::TransportAddr::Relay(url) => Some(RelayChoice::Custom(url.clone())),
                _ => None,
            })
            .unwrap_or(RelayChoice::N0Public),
    };
    let ep = bind_endpoint(key, relay, None, vec![]).await?;
    let (client, events) = Client::new(orchestrator.clone());
    let cfg = ClientConfig {
        orchestrator,
        node_name: name.unwrap_or_else(default_node_name),
        // The release this binary came from, so the fleet can tell which machines are behind.
        app_version: fleet_proto::BUILD_VERSION.into(),
        os: std::env::consts::OS.into(),
        join_secret,
    };
    let exe = std::env::current_exe()?;
    let node = fleet_node::Node::new(
        data_dir.to_path_buf(),
        exe.clone(),
        client.clone(),
        cfg.node_name.clone(),
    )?;
    tracing::info!(id = %ep.id(), name = %cfg.node_name, "node starting");
    // After `Node::new`, which writes this process's pid into status.json for the tray to find.
    if with_tray {
        launch_tray(&exe, data_dir);
    }
    // Right after an update, this binary has to prove itself: connect, or hand the machine back
    // to the previous one (see `update::watch_new_binary`).
    {
        let node = node.clone();
        tokio::spawn(fleet_node::update::watch_new_binary(
            exe.clone(),
            move || node.is_connected(),
        ));
    }
    let link = tokio::spawn(async move { client.run(&ep, cfg).await });
    let agents = node.clone();
    let result = tokio::select! {
        r = node.clone().run(events) => r,
        r = link => {
            let r = r?;
            // The link only ends in an error when the orchestrator refuses this node (revoked).
            // Its agent sessions must not linger on, with their secrets, once it is out.
            if r.is_err() {
                agents.stop_all(std::time::Duration::from_secs(15)).await;
            }
            r
        }
        _ = tokio::signal::ctrl_c() => Ok(()),
    };
    // Refused for an old protocol: the refusal names the release to move to, and nothing else can
    // reach a node in that state, so it updates itself from here. Its agents were stopped with the
    // link, so the update goes ahead at once and ends the process; until then (a download that
    // keeps failing is retried) the node stays down rather than being refused again every five
    // seconds. Without this every protocol bump would strand every node until someone
    // reinstalled it by hand.
    if let Err(e) = &result
        && let Some(u) = fleet_proto::parse_update_hint(&format!("{e:#}"))
        && node.start_update(u, true)
    {
        tokio::time::sleep(fleet_node::update::RETRY_MAX).await;
    }
    node.mark_stopped();
    result
}

/// Starts the tray app (`fleet-tray.exe` next to this executable) for managing project
/// mappings. Once per node start: a tray the owner quit stays quit. Optional in every way: a
/// missing tray, `FLEET_NO_TRAY=1` or a failed start only means no tray.
#[cfg(windows)]
fn launch_tray(exe: &Path, data_dir: &Path) {
    use std::os::windows::process::CommandExt;
    // Detached, so it has no console and is not tied to ours; it exits when this pid does.
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

    if std::env::var_os("FLEET_NO_TRAY").is_some_and(|v| !v.is_empty() && v != "0") {
        return;
    }
    let tray = exe.with_file_name("fleet-tray.exe");
    if !tray.is_file() {
        return;
    }
    // Only the null stdio handles below are passed on: std and tokio open files and sockets
    // non-inheritable, so the tray holds none of the node's handles.
    let started = std::process::Command::new(&tray)
        // Not the node's working directory, which the tray would otherwise keep in use.
        .current_dir(tray.parent().unwrap_or(Path::new(".")))
        .arg("--data-dir")
        .arg(std::path::absolute(data_dir).unwrap_or_else(|_| data_dir.to_path_buf()))
        .arg("--node-pid")
        .arg(std::process::id().to_string())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn();
    match started {
        Ok(_) => tracing::info!(tray = %tray.display(), "tray app started"),
        Err(e) => tracing::warn!(tray = %tray.display(), "could not start the tray app: {e}"),
    }
}

#[cfg(not(windows))]
fn launch_tray(_exe: &Path, _data_dir: &Path) {}

fn project(data_dir: &Path, cmd: ProjectCmd) -> Result<()> {
    std::fs::create_dir_all(data_dir)?;
    // Changes go through `NodeConfig::update`, under the lock the node and the tray app hold.
    match cmd {
        ProjectCmd::Map { slug, dir } => {
            let (cfg, ()) = NodeConfig::update(data_dir, |cfg| cfg.map_project(&slug, &dir))?;
            println!(
                "mapped {slug} -> {}",
                cfg.project_dir(&slug).unwrap_or_default().display()
            );
        }
        ProjectCmd::Unmap { slug } => {
            NodeConfig::update(data_dir, |cfg| {
                if !cfg.unmap_project(&slug) {
                    bail!("{slug} is not mapped");
                }
                Ok(())
            })?;
        }
        ProjectCmd::List => {
            for p in &NodeConfig::load(data_dir)?.projects {
                println!("{}\t{}", p.project, p.path);
            }
        }
    }
    Ok(())
}

fn secret(cmd: SecretCmd) -> Result<()> {
    let resolve = |f: &str| -> PathBuf {
        let p = PathBuf::from(f);
        if p.components().count() > 1 || p.extension().is_some() {
            return p;
        }
        // A bare name refers to the current task's file.
        let dir = std::env::var_os("FLEET_SECRETS_DIR")
            .map(PathBuf::from)
            .unwrap_or_default();
        dir.join(format!("{f}.env"))
    };
    match cmd {
        SecretCmd::Get { file, key } => {
            println!("{}", fleet_node::secrets::get(&resolve(&file), &key)?);
            Ok(())
        }
        SecretCmd::Exec { files, cmd } => {
            let paths: Vec<PathBuf> = files.iter().map(|f| resolve(f)).collect();
            std::process::exit(fleet_node::secrets::exec(&paths, &cmd)?);
        }
    }
}

fn default_data_dir() -> PathBuf {
    // Per-user, because a node runs Claude with its user's login.
    if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA")
            .map(|p| PathBuf::from(p).join("fleet"))
            .unwrap_or_else(|| PathBuf::from("fleet-data"))
    } else {
        std::env::var_os("HOME")
            .map(|p| PathBuf::from(p).join(".local/share/fleet"))
            .unwrap_or_else(|| PathBuf::from("fleet-data"))
    }
}

fn load_or_create_key(dir: &Path) -> Result<SecretKey> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join("node.key");
    if let Ok(text) = std::fs::read_to_string(&path) {
        let bytes: [u8; 32] = data_encoding::HEXLOWER
            .decode(text.trim().as_bytes())
            .ok()
            .and_then(|b| b.try_into().ok())
            .with_context(|| format!("{} is not a 32-byte hex key", path.display()))?;
        return Ok(SecretKey::from_bytes(&bytes));
    }
    let key = SecretKey::generate();
    write_atomic(&path, &data_encoding::HEXLOWER.encode(&key.to_bytes()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(key)
}

fn parse_relay(s: &str) -> Result<RelayChoice> {
    Ok(match s {
        "none" => RelayChoice::Disabled,
        "n0" | "" => RelayChoice::N0Public,
        url => RelayChoice::Custom(
            url.parse()
                .with_context(|| format!("bad relay URL {url}"))?,
        ),
    })
}

fn write_atomic(path: &Path, text: &str) -> Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn hex<T: serde::Serialize>(v: &T) -> Result<String> {
    Ok(data_encoding::HEXLOWER.encode(&postcard::to_stdvec(v)?))
}

fn unhex<T: serde::de::DeserializeOwned>(s: &str) -> Result<T> {
    Ok(postcard::from_bytes(
        &data_encoding::HEXLOWER.decode(s.trim().as_bytes())?,
    )?)
}

fn default_node_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "node".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On the stack `main` gives the real command line (see [`main`]): building it overflows a
    /// test thread's default stack in debug builds on Windows.
    fn with_room(f: impl FnOnce() + Send + 'static) {
        std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(f)
            .unwrap()
            .join()
            .unwrap();
    }

    /// The real command line under every session's help: building it must not panic (an id the
    /// help filter names, renamed here, would take every agent session down, the permission hook
    /// `fleet mcp` included), and every invocation a node or a session makes still parses.
    #[test]
    fn every_session_still_parses_every_command() {
        with_room(|| {
            for role in [
                None,
                Some("implementor"),
                Some("orchestrator"),
                Some("secretary"),
                Some("retro"),
                Some("planner"),
            ] {
                let cmd = fleet_node::agent_cli::for_role(Cli::command(), role);
                cmd.clone().debug_assert();
                for args in [
                    &["fleet", "mcp"][..],
                    &["fleet", "agent", "projects"],
                    &["fleet", "agent", "ask", "Q?"],
                    &["fleet", "agent", "feed", "share", "Tal", "--task", "F-1"],
                    &["fleet", "agent", "admin", "show", "nodes", "--note", "x"],
                    &["fleet", "secret", "get", "jira", "KEY"],
                    &["fleet", "node"],
                    &["fleet", "--data-dir", "x", "id"],
                    &["fleet", "--relay", "none", "agent", "tasks"],
                ] {
                    let m = cmd
                        .clone()
                        .try_get_matches_from(args)
                        .unwrap_or_else(|e| panic!("{role:?} {args:?}: {e}"));
                    Cli::from_arg_matches(&m).unwrap_or_else(|e| panic!("{role:?} {args:?}: {e}"));
                }
            }
        });
    }

    /// What a session is told for a bare `fleet agent`, as `parse` would say it: the session's
    /// own help, whichever way clap gets there. With nothing given, clap shows the (filtered)
    /// help itself; with a global option given (on a node `FLEET_RELAY` and `FLEET_DATA_DIR`
    /// always come from the environment, and this test may run on one), it is a missing command,
    /// whose clap error would list every command, so `session_help` answers instead.
    #[test]
    fn a_bare_agent_command_in_a_session_answers_with_its_own_help() {
        with_room(|| {
            for args in [
                &["fleet", "agent"][..],
                &["fleet", "--relay", "none", "agent"],
                &["fleet", "agent", "--relay", "none"],
            ] {
                let mut cmd = fleet_node::agent_cli::for_role(Cli::command(), Some("implementor"));
                let args: Vec<std::ffi::OsString> = args.iter().map(Into::into).collect();
                let e = cmd.try_get_matches_from_mut(args.clone()).unwrap_err();
                let said =
                    fleet_node::agent_cli::session_help(&mut cmd, Some("implementor"), &e, &args)
                        .unwrap_or_else(|| e.to_string());
                assert!(
                    said.contains("Your commands (role: implementor)"),
                    "{args:?}: {said}"
                );
                assert!(!said.contains("create-task"), "{args:?}: {said}");
            }
        });
    }
}
