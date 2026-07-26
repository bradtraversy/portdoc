use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use netstat2::{AddressFamilyFlags, ProtocolFlags, ProtocolSocketInfo, TcpState};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind, Users};

use super::{LaunchInfo, ListeningSocket, Probe, ProbeError, ProbeOutput, ProcessInfo, Protocol};

/// Windows probe backed by netstat2 for the socket table
/// (GetExtendedTcpTable under the hood, which carries the owning pid for
/// every socket) and sysinfo for process metadata.
pub struct WindowsProbe;

impl Probe for WindowsProbe {
    fn name(&self) -> &'static str {
        "windows-netstat"
    }

    fn probe(&self) -> Result<ProbeOutput, ProbeError> {
        let mut sockets = listening_sockets()?;
        sockets.sort_by_key(|s| s.port);
        Ok(ProbeOutput { sockets })
    }
}

struct RawListener {
    local_addr: std::net::IpAddr,
    port: u16,
    pid: Option<u32>,
}

fn listening_sockets() -> Result<Vec<ListeningSocket>, ProbeError> {
    let raw = raw_listeners()?;

    let pids: Vec<Pid> = raw
        .iter()
        .filter_map(|l| l.pid)
        .map(Pid::from_u32)
        .collect();
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&pids),
        false,
        ProcessRefreshKind::nothing()
            .with_cmd(UpdateKind::Always)
            .with_exe(UpdateKind::Always)
            .with_cwd(UpdateKind::Always)
            .with_user(UpdateKind::Always),
    );
    let users = Users::new_with_refreshed_list();
    let now = now_epoch_secs();
    let mut info_cache: HashMap<u32, Option<ProcessInfo>> = HashMap::new();

    Ok(raw
        .into_iter()
        .map(|listener| {
            let process = listener.pid.and_then(|p| {
                info_cache
                    .entry(p)
                    .or_insert_with(|| process_info(p, &system, &users, now))
                    .clone()
            });
            ListeningSocket {
                protocol: Protocol::Tcp,
                local_addr: listener.local_addr,
                port: listener.port,
                pid: listener.pid,
                // Windows has no unix uid; when the process join fails
                // (access denied on services) the owner stays honestly
                // unknown, when it works the process user is the owner.
                uid: None,
                user: process.as_ref().and_then(|p| p.user.clone()),
                process,
            }
        })
        .collect())
}

fn raw_listeners() -> Result<Vec<RawListener>, ProbeError> {
    let families = AddressFamilyFlags::IPV4 | AddressFamilyFlags::IPV6;
    let infos =
        netstat2::get_sockets_info(families, ProtocolFlags::TCP).map_err(|e| ProbeError::Io {
            path: "GetExtendedTcpTable".to_string(),
            source: std::io::Error::other(e.to_string()),
        })?;

    Ok(infos
        .into_iter()
        .filter_map(|info| {
            let ProtocolSocketInfo::Tcp(tcp) = &info.protocol_socket_info else {
                return None;
            };
            if tcp.state != TcpState::Listen {
                return None;
            }
            Some(RawListener {
                local_addr: tcp.local_addr,
                port: tcp.local_port,
                pid: info.associated_pids.first().copied(),
            })
        })
        .collect())
}

/// Best-effort process metadata; any unreadable piece degrades to None.
/// Unlike macOS there is no p_comm truncation to expand and no argv env
/// leak to trim - the name and command arrive as-is (".exe" included;
/// labeling strips that downstream).
fn process_info(pid: u32, system: &System, users: &Users, now: u64) -> Option<ProcessInfo> {
    let process = system.process(Pid::from_u32(pid))?;
    let argv = process.cmd().to_vec();
    let cmd: Vec<String> = argv
        .iter()
        .map(|part| part.to_string_lossy().into_owned())
        .collect();
    let cwd = process.cwd().map(std::path::Path::to_path_buf);
    let launch = LaunchInfo::from_parts(
        process.exe().map(std::path::Path::to_path_buf),
        argv,
        cwd.clone(),
    );

    Some(ProcessInfo {
        pid,
        name: process
            .name()
            .to_str()
            .filter(|n| !n.trim().is_empty())
            .map(str::to_string),
        command: (!cmd.is_empty()).then(|| cmd.join(" ")),
        cwd,
        user: process
            .user_id()
            .and_then(|uid| users.get_user_by_id(uid))
            .map(|user| user.name().to_string()),
        started_secs_ago: secs_ago(now, process.start_time()),
        launch,
    })
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// A zero start time means sysinfo could not read it; future times clamp.
fn secs_ago(now: u64, start_epoch: u64) -> Option<u64> {
    (start_epoch > 0).then(|| now.saturating_sub(start_epoch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_sees_own_listener() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind test listener");
        let port = listener.local_addr().expect("local addr").port();

        let output = WindowsProbe.probe().expect("probe should succeed");

        let own = output
            .sockets
            .iter()
            .find(|s| s.port == port)
            .unwrap_or_else(|| panic!("probe should see the test listener on port {port}"));
        assert_eq!(
            own.pid,
            Some(std::process::id()),
            "own listener should be joined to our pid"
        );

        let info = own
            .process
            .as_ref()
            .expect("own process should have metadata");
        assert!(info.name.is_some(), "own process should have a name");
        let command = info
            .command
            .as_deref()
            .expect("own process should have a command");
        assert!(
            command.contains("portdoc"),
            "test binary command should mention portdoc, got: {command}"
        );
        assert!(info.cwd.is_some(), "own process cwd should be readable");
        assert!(info.user.is_some(), "own process user should resolve");
        assert_eq!(
            own.user, info.user,
            "socket user and process user should agree for our own listener"
        );
        assert!(
            info.started_secs_ago.is_some(),
            "own process age should compute"
        );

        eprintln!(
            "probe found {} listening sockets on this machine",
            output.sockets.len()
        );
    }

    #[test]
    fn secs_ago_handles_edges() {
        assert_eq!(secs_ago(1_000, 400), Some(600));
        assert_eq!(secs_ago(1_000, 0), None, "unreadable start time stays None");
        assert_eq!(secs_ago(10, 5_000), Some(0), "future start clamps to zero");
    }
}
