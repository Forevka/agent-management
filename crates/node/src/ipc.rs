//! Loopback IPC between agents' `fleet mcp` shims and their node.
//!
//! One request per TCP connection, as a JSON line `{"token", "tool", "args"}`, answered with a
//! JSON line `{"ok", "result"}`. The token, issued per agent process, is the only thing that
//! identifies the caller: an agent cannot speak for another agent even though every agent can
//! reach the port. A request with no token is one of the owner's own sessions (see `session`),
//! identified by which process owns the connection.

use std::{net::SocketAddr, sync::Arc};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};

use crate::Node;

/// Requests are small; a cap keeps a confused client from making the node buffer gigabytes.
const MAX_REQUEST: usize = 4 * 1024 * 1024;

#[derive(Debug, Serialize, Deserialize)]
pub struct IpcRequest {
    pub token: String,
    pub tool: String,
    /// JSON arguments, as text.
    pub args: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct IpcResponse {
    pub ok: bool,
    pub result: String,
}

pub async fn serve(node: Arc<Node>) -> Result<SocketAddr> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, peer)) => {
                    let node = node.clone();
                    let caller = crate::session::Caller {
                        server_port: addr.port(),
                        peer_port: peer.port(),
                    };
                    tokio::spawn(async move {
                        if let Err(e) = handle(node, stream, caller).await {
                            tracing::debug!("ipc connection failed: {e:#}");
                        }
                    });
                }
                Err(e) => tracing::warn!("ipc accept failed: {e}"),
            }
        }
    });
    Ok(addr)
}

async fn handle(node: Arc<Node>, stream: TcpStream, caller: crate::session::Caller) -> Result<()> {
    let (read, mut write) = stream.into_split();
    let mut reader = BufReader::new(read.take(MAX_REQUEST as u64));
    let mut line = String::new();
    reader.read_line(&mut line).await?;
    let resp = match serde_json::from_str::<IpcRequest>(&line) {
        // The node's own report of a session's memory notes (see `automemory`): an agent saves
        // what it wants with `memory retain`, and may not replace or delete the notes the node
        // keeps for its project.
        Ok(req) if req.tool == crate::automemory::NOTE_TOOL => IpcResponse {
            ok: false,
            result: format!("{} is the node's, not an agent's", req.tool),
        },
        // No token: one of the owner's own Claude Code sessions, told apart by the process
        // tree, never by anything it says (see `session`).
        Ok(req) if req.token.is_empty() => node.session_call(caller, req.tool, req.args).await,
        Ok(req) => {
            let r = node.call_tool(&req.token, req.tool, req.args).await;
            IpcResponse {
                ok: r.ok,
                result: r.result,
            }
        }
        Err(e) => IpcResponse {
            ok: false,
            result: format!("bad request: {e}"),
        },
    };
    let mut out = serde_json::to_vec(&resp)?;
    out.push(b'\n');
    write.write_all(&out).await?;
    Ok(())
}

/// Client side, used by the shim.
pub async fn call(addr: &str, req: &IpcRequest) -> Result<IpcResponse> {
    let stream = TcpStream::connect(addr).await?;
    let (read, mut write) = stream.into_split();
    let mut out = serde_json::to_vec(req)?;
    out.push(b'\n');
    write.write_all(&out).await?;
    let mut line = String::new();
    BufReader::new(read).read_line(&mut line).await?;
    Ok(serde_json::from_str(&line)?)
}
