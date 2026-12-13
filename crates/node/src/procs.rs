//! Which process is on the other end of a loopback connection, and whose child it is.
//!
//! The owner's own Claude Code sessions join the fleet without a token the node handed them (see
//! `session`): fleet agents run as the same OS user, so a file or an environment variable proves
//! nothing. Where a process sits in the process tree, which the node reads from the OS (the
//! process that owns the connection, then its parents), is far harder to fake, but not
//! impossible for a process of the same user (Windows lets a process name another as its parent
//! at creation, and a launch through a parent that then exits leaves a reused pid behind). So it
//! is a strong hint, which the owner's approval of each join and of each action beyond the
//! session's own task completes; never an identity on its own.

use std::net::{IpAddr, SocketAddr};

/// One process, as the OS lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proc {
    pub pid: u32,
    pub ppid: u32,
    /// The executable's file name (`claude.exe`) or command name (`claude`), lowercase.
    pub name: String,
}

/// The process that owns the client side of an established loopback connection: the one whose
/// local end is `client` and whose remote end is `server`, the whole four-tuple and the
/// ESTABLISHED state matched, so a listener or a connection to another port is never taken for
/// it. IPv4 only, as the node listens.
pub fn connection_pid(client: SocketAddr, server: SocketAddr) -> Option<u32> {
    let (IpAddr::V4(cip), IpAddr::V4(sip)) = (client.ip(), server.ip()) else {
        return None;
    };
    imp::find_tcp(|row| {
        row.state == TcpState::Established
            && row.local == (cip.octets(), client.port())
            && row.remote == (sip.octets(), server.port())
    })
}

/// The process listening on `addr` (IPv4): who a client is about to talk to.
pub fn listener_pid(addr: SocketAddr) -> Option<u32> {
    let IpAddr::V4(ip) = addr.ip() else {
        return None;
    };
    imp::find_tcp(|row| {
        row.state == TcpState::Listen
            && row.local.1 == addr.port()
            && (row.local.0 == ip.octets() || row.local.0 == [0, 0, 0, 0])
    })
}

/// A process's executable name (lowercase), if it is running.
pub fn name_of(pid: u32) -> Option<String> {
    imp::table()
        .into_iter()
        .find(|p| p.pid == pid)
        .map(|p| p.name)
}

/// The states of a TCP connection this module tells apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TcpState {
    Listen,
    Established,
    Other,
}

/// One row of the OS's IPv4 TCP table.
#[derive(Debug, Clone, Copy)]
struct TcpRow {
    local: ([u8; 4], u16),
    remote: ([u8; 4], u16),
    state: TcpState,
}

/// `pid` and its parents, nearest first, as far as the OS can tell (at most 64). A parent is only
/// believed while it started before its child: a dead parent's pid may have been reused by a later
/// process, which would otherwise be taken for an ancestor.
pub fn ancestors(pid: u32) -> Vec<Proc> {
    let table = imp::table();
    chain(pid, &table, fleet_node_config::process::start_time)
}

/// [`ancestors`] over a given process table, with `started` giving each process's start stamp.
pub fn chain(pid: u32, table: &[Proc], started: impl Fn(u32) -> Option<u64>) -> Vec<Proc> {
    let mut out: Vec<Proc> = Vec::new();
    let mut cur = pid;
    while out.len() < 64 {
        let Some(p) = table.iter().find(|p| p.pid == cur) else {
            break;
        };
        if let Some(child) = out.last() {
            // The parent must have started first; an unknown stamp is given the benefit, as the
            // OS may refuse to say for another user's process (never the owner's own).
            if let (Some(parent), Some(kid)) = (started(p.pid), started(child.pid))
                && parent > kid
            {
                break;
            }
        }
        if out.iter().any(|q| q.pid == p.pid) {
            break;
        }
        out.push(p.clone());
        if p.ppid == 0 || p.ppid == p.pid {
            break;
        }
        cur = p.ppid;
    }
    out
}

/// Whether a process name is Claude Code's own executable: the native build (`claude.exe` on
/// Windows, as `CLAUDE_PID` names it on this machine; `claude` elsewhere, where an npm install
/// also renames its process to `claude`). An npm install on Windows runs as `node.exe`, which
/// any script could be, so it cannot join.
pub fn is_claude(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n == "claude" || n == "claude.exe"
}

#[cfg(windows)]
mod imp {
    use super::{Proc, TcpRow, TcpState};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
        NetworkManagement::IpHelper::{
            GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_ALL,
        },
        System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
    };

    const AF_INET: u32 = 2;
    /// `MIB_TCP_STATE_LISTEN` and `MIB_TCP_STATE_ESTAB`.
    const LISTEN: u32 = 2;
    const ESTABLISHED: u32 = 5;

    pub fn find_tcp(want: impl Fn(&TcpRow) -> bool) -> Option<u32> {
        // SAFETY: the buffer is sized by the first call and only read within the count the
        // second call wrote.
        unsafe {
            let mut size: u32 = 0;
            GetExtendedTcpTable(
                std::ptr::null_mut(),
                &mut size,
                0,
                AF_INET,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            );
            if size == 0 {
                return None;
            }
            // Room for rows added between the two calls.
            size += 16 * std::mem::size_of::<MIB_TCPROW_OWNER_PID>() as u32;
            let mut buf = vec![0u8; size as usize];
            let rc = GetExtendedTcpTable(
                buf.as_mut_ptr().cast(),
                &mut size,
                0,
                AF_INET,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            );
            if rc != 0 {
                return None;
            }
            let count = u32::from_ne_bytes(buf[..4].try_into().ok()?) as usize;
            let rows = buf.as_ptr().add(4).cast::<MIB_TCPROW_OWNER_PID>();
            // Ports are in network order in the low 16 bits; addresses are in network order, so
            // their bytes as stored are the address's octets.
            let port = |p: u32| u16::from_be((p & 0xffff) as u16);
            (0..count)
                .map(|i| std::ptr::read_unaligned(rows.add(i)))
                .find(|r| {
                    want(&TcpRow {
                        local: (r.dwLocalAddr.to_ne_bytes(), port(r.dwLocalPort)),
                        remote: (r.dwRemoteAddr.to_ne_bytes(), port(r.dwRemotePort)),
                        state: match r.dwState {
                            LISTEN => TcpState::Listen,
                            ESTABLISHED => TcpState::Established,
                            _ => TcpState::Other,
                        },
                    })
                })
                .map(|r| r.dwOwningPid)
        }
    }

    pub fn table() -> Vec<Proc> {
        let mut out = Vec::new();
        // SAFETY: plain Win32 snapshot walk; the handle is closed before returning.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE || snap.is_null() {
                return out;
            }
            let mut e: PROCESSENTRY32W = std::mem::zeroed();
            e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut ok = Process32FirstW(snap, &mut e);
            while ok != 0 {
                let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
                out.push(Proc {
                    pid: e.th32ProcessID,
                    ppid: e.th32ParentProcessID,
                    name: String::from_utf16_lossy(&e.szExeFile[..len]).to_ascii_lowercase(),
                });
                ok = Process32NextW(snap, &mut e);
            }
            CloseHandle(snap);
        }
        out
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::{Proc, TcpRow, TcpState};

    pub fn find_tcp(want: impl Fn(&TcpRow) -> bool) -> Option<u32> {
        let tcp = std::fs::read_to_string("/proc/net/tcp").ok()?;
        // `0100007F:1F90`: the address is the kernel's network-order word printed as a host
        // integer, so its bytes in host order are the octets; the port is plain hex.
        let end = |field: &str| -> Option<([u8; 4], u16)> {
            let (ip, port) = field.split_once(':')?;
            let ip = u32::from_str_radix(ip, 16).ok()?.to_ne_bytes();
            Some((ip, u16::from_str_radix(port, 16).ok()?))
        };
        let inode = tcp.lines().skip(1).find_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() <= 9 {
                return None;
            }
            let row = TcpRow {
                local: end(f[1])?,
                remote: end(f[2])?,
                state: match f[3] {
                    "0A" => TcpState::Listen,
                    "01" => TcpState::Established,
                    _ => TcpState::Other,
                },
            };
            want(&row).then(|| f[9].to_owned())
        })?;
        let want = format!("socket:[{inode}]");
        for e in std::fs::read_dir("/proc").ok()?.flatten() {
            let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            let Ok(fds) = std::fs::read_dir(e.path().join("fd")) else {
                continue;
            };
            for fd in fds.flatten() {
                if std::fs::read_link(fd.path()).is_ok_and(|l| l.to_string_lossy() == want) {
                    return Some(pid);
                }
            }
        }
        None
    }

    pub fn table() -> Vec<Proc> {
        let mut out = Vec::new();
        let Ok(dir) = std::fs::read_dir("/proc") else {
            return out;
        };
        for e in dir.flatten() {
            let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            let Ok(stat) = std::fs::read_to_string(e.path().join("stat")) else {
                continue;
            };
            // Field 2 (the name) is in parentheses and may hold spaces: fields after it are
            // counted from the last ')'. The parent is field 4.
            let (Some(open), Some(close)) = (stat.find('('), stat.rfind(')')) else {
                continue;
            };
            let ppid = stat[close + 1..]
                .split_whitespace()
                .nth(1)
                .and_then(|p| p.parse().ok())
                .unwrap_or(0);
            out.push(Proc {
                pid,
                ppid,
                name: stat[open + 1..close].to_ascii_lowercase(),
            });
        }
        out
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod imp {
    use super::{Proc, TcpRow};

    pub fn find_tcp(_want: impl Fn(&TcpRow) -> bool) -> Option<u32> {
        None
    }

    pub fn table() -> Vec<Proc> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: u32, ppid: u32, name: &str) -> Proc {
        Proc {
            pid,
            ppid,
            name: name.into(),
        }
    }

    #[test]
    fn the_chain_follows_parents_and_stops_at_a_reused_pid() {
        let table = vec![
            p(10, 5, "bash.exe"),
            p(5, 3, "claude.exe"),
            p(3, 1, "windowsterminal.exe"),
            p(1, 0, "init"),
        ];
        // Here a lower pid started earlier, as parents do.
        let started = |pid: u32| Some(u64::from(pid));
        let c = chain(10, &table, started);
        assert_eq!(c.iter().map(|p| p.pid).collect::<Vec<_>>(), [10, 5, 3, 1]);
        // A "parent" that started after its child is a later process on a reused pid.
        let reused = |pid: u32| Some(if pid == 3 { 1_000 } else { u64::from(pid) });
        let c = chain(10, &table, reused);
        assert_eq!(c.iter().map(|p| p.pid).collect::<Vec<_>>(), [10, 5]);
        // A loop in a broken table ends.
        let looped = vec![p(7, 8, "a"), p(8, 7, "b")];
        assert_eq!(chain(7, &looped, |_| None).len(), 2);
        assert!(chain(99, &table, started).is_empty());
    }

    #[test]
    fn claude_is_known_by_its_executable() {
        assert!(is_claude("claude.exe") && is_claude("claude") && is_claude("Claude.EXE"));
        assert!(!is_claude("node.exe") && !is_claude("claude-helper"));
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn this_process_is_found_on_its_own_connection_and_in_the_table() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let server = listener.local_addr().unwrap();
        let client = std::net::TcpStream::connect(server).unwrap();
        let peer = client.local_addr().unwrap();
        let _accepted = listener.accept().unwrap();
        assert_eq!(connection_pid(peer, server), Some(std::process::id()));
        // The server's own end of it, the other way round, is a connection too, but not to the
        // listener: a swapped tuple is not the client's.
        let elsewhere: SocketAddr = format!("127.0.0.1:{}", server.port().wrapping_add(1))
            .parse()
            .unwrap();
        assert_eq!(connection_pid(peer, elsewhere), None);
        assert_eq!(listener_pid(server), Some(std::process::id()));
        assert!(name_of(std::process::id()).is_some());
        let me = ancestors(std::process::id());
        assert_eq!(me.first().map(|p| p.pid), Some(std::process::id()));
    }
}
