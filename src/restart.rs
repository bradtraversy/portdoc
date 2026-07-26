use std::time::Duration;

use axum::http::StatusCode;
use serde::{Deserialize, Serialize};

use crate::action::{self, ReplacementState};
use crate::adapter;
use crate::probe::{LaunchInfo, ProbeOutput, platform_probe};
use crate::snapshot::{DevSnapshot, Service};

const RELEASE_ATTEMPTS: u32 = 6;
const SUPERVISOR_ATTEMPTS: u32 = 4;
const START_ATTEMPTS: u32 = 12;
const RELEASE_INTERVAL: Duration = Duration::from_millis(500);
const REPLACEMENT_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestartRequest {
    service_id: String,
    pid: u32,
    #[serde(default)]
    force: bool,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RestartOutcome {
    Restarted,
    SupervisorRestarted,
    StillListening,
    PortReplaced,
    NotListening,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct RestartResponse {
    pub outcome: RestartOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct RestartFailure {
    pub status: StatusCode,
    pub message: String,
}

impl RestartFailure {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, message)
    }
}

pub fn execute(request: RestartRequest) -> Result<RestartResponse, RestartFailure> {
    execute_with(request, &mut LiveRuntime)
}

pub(crate) fn verify_target<'a>(
    snapshot: &'a DevSnapshot,
    service_id: &str,
    pid: u32,
) -> Result<&'a Service, RestartFailure> {
    let Some(service) = snapshot
        .services
        .iter()
        .find(|service| service.id == service_id)
    else {
        return Err(RestartFailure::new(
            StatusCode::CONFLICT,
            "service not found - refresh and retry",
        ));
    };
    match service.pid {
        None => Err(RestartFailure::new(
            StatusCode::BAD_REQUEST,
            "service has no known owner pid",
        )),
        Some(current) if current != pid => Err(RestartFailure::new(
            StatusCode::CONFLICT,
            "service changed - refresh and retry",
        )),
        Some(_) => Ok(service),
    }
}

fn execute_with(
    request: RestartRequest,
    runtime: &mut impl RestartRuntime,
) -> Result<RestartResponse, RestartFailure> {
    if request.pid == std::process::id() {
        return Err(RestartFailure::new(
            StatusCode::FORBIDDEN,
            "PortDoc will not restart itself",
        ));
    }

    let snapshot = runtime
        .snapshot()
        .map_err(|message| RestartFailure::internal(format!("probe failed: {message}")))?;
    let service = verify_target(&snapshot, &request.service_id, request.pid)?;
    if !service.restartable {
        let message = service
            .restart_blocked_reason
            .clone()
            .unwrap_or_else(|| "service cannot be restarted safely".into());
        let status = if message.starts_with("PortDoc will not") {
            StatusCode::FORBIDDEN
        } else {
            StatusCode::BAD_REQUEST
        };
        return Err(RestartFailure::new(status, message));
    }
    let launch = service.launch.clone().ok_or_else(|| {
        RestartFailure::new(
            StatusCode::BAD_REQUEST,
            "Executable, arguments, or working directory are unavailable",
        )
    })?;
    let port = service.port;

    let released = match runtime.terminate(request.pid, request.force) {
        Ok(()) | Err(TerminateFailure::Missing) => poll_original_release(
            runtime,
            port,
            request.pid,
            RELEASE_ATTEMPTS,
            RELEASE_INTERVAL,
        )?,
        Err(TerminateFailure::NotPermitted(message)) => {
            return Err(RestartFailure::new(StatusCode::FORBIDDEN, message));
        }
        Err(TerminateFailure::Other(message)) => {
            return Err(RestartFailure::internal(message));
        }
    };
    if !released {
        return Ok(RestartResponse {
            outcome: RestartOutcome::StillListening,
            pid: None,
        });
    }

    match poll_replacement(
        runtime,
        port,
        &launch,
        SUPERVISOR_ATTEMPTS,
        REPLACEMENT_INTERVAL,
    )? {
        ReplacementState::Matching(pid) => {
            return Ok(RestartResponse {
                outcome: RestartOutcome::SupervisorRestarted,
                pid: Some(pid),
            });
        }
        ReplacementState::Unrelated(pid) => {
            return Ok(RestartResponse {
                outcome: RestartOutcome::PortReplaced,
                pid,
            });
        }
        ReplacementState::Absent => {}
    }

    runtime.spawn(&launch).map_err(RestartFailure::internal)?;

    match poll_replacement(runtime, port, &launch, START_ATTEMPTS, REPLACEMENT_INTERVAL)? {
        ReplacementState::Matching(pid) => Ok(RestartResponse {
            outcome: RestartOutcome::Restarted,
            pid: Some(pid),
        }),
        ReplacementState::Unrelated(pid) => Ok(RestartResponse {
            outcome: RestartOutcome::PortReplaced,
            pid,
        }),
        ReplacementState::Absent => Ok(RestartResponse {
            outcome: RestartOutcome::NotListening,
            pid: None,
        }),
    }
}

enum TerminateFailure {
    Missing,
    NotPermitted(String),
    Other(String),
}

trait RestartRuntime {
    fn snapshot(&mut self) -> Result<DevSnapshot, String>;
    fn terminate(&mut self, pid: u32, force: bool) -> Result<(), TerminateFailure>;
    fn probe(&mut self) -> Result<ProbeOutput, String>;
    fn spawn(&mut self, launch: &LaunchInfo) -> Result<u32, String>;
    fn sleep(&mut self, duration: Duration);
}

struct LiveRuntime;

impl RestartRuntime for LiveRuntime {
    fn snapshot(&mut self) -> Result<DevSnapshot, String> {
        adapter::live_snapshot().map_err(|error| error.to_string())
    }

    fn terminate(&mut self, pid: u32, force: bool) -> Result<(), TerminateFailure> {
        match action::terminate(pid, force) {
            Ok(()) => Ok(()),
            Err(action::StopError::NoSuchProcess) => Err(TerminateFailure::Missing),
            Err(error @ action::StopError::NotPermitted) => {
                Err(TerminateFailure::NotPermitted(error.to_string()))
            }
            Err(error) => Err(TerminateFailure::Other(error.to_string())),
        }
    }

    fn probe(&mut self) -> Result<ProbeOutput, String> {
        let probe = platform_probe().ok_or_else(|| "probing is not supported".to_string())?;
        probe.probe().map_err(|error| error.to_string())
    }

    fn spawn(&mut self, launch: &LaunchInfo) -> Result<u32, String> {
        action::spawn_replacement(launch).map_err(|error| error.to_string())
    }

    fn sleep(&mut self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

fn poll_original_release(
    runtime: &mut impl RestartRuntime,
    port: u16,
    pid: u32,
    attempts: u32,
    interval: Duration,
) -> Result<bool, RestartFailure> {
    for attempt in 0..attempts {
        let output = runtime
            .probe()
            .map_err(|message| RestartFailure::internal(format!("probe failed: {message}")))?;
        let still_owned = output
            .sockets
            .iter()
            .any(|socket| socket.port == port && socket.pid == Some(pid));
        if !still_owned {
            return Ok(true);
        }
        if attempt + 1 < attempts {
            runtime.sleep(interval);
        }
    }
    Ok(false)
}

fn poll_replacement(
    runtime: &mut impl RestartRuntime,
    port: u16,
    expected: &LaunchInfo,
    attempts: u32,
    interval: Duration,
) -> Result<ReplacementState, RestartFailure> {
    for attempt in 0..attempts {
        let output = runtime
            .probe()
            .map_err(|message| RestartFailure::internal(format!("probe failed: {message}")))?;
        let state = replacement_from_probe(&output, port, expected);
        if state != ReplacementState::Absent {
            return Ok(state);
        }
        if attempt + 1 < attempts {
            runtime.sleep(interval);
        }
    }
    Ok(ReplacementState::Absent)
}

fn replacement_from_probe(
    output: &ProbeOutput,
    port: u16,
    expected: &LaunchInfo,
) -> ReplacementState {
    action::classify_replacement(
        expected,
        output
            .sockets
            .iter()
            .filter(|socket| socket.port == port)
            .map(|socket| {
                (
                    socket.pid,
                    socket
                        .process
                        .as_ref()
                        .and_then(|process| process.launch.as_ref()),
                )
            }),
    )
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::ffi::OsString;
    use std::net::{IpAddr, Ipv4Addr};

    use super::*;
    use crate::probe::{ListeningSocket, ProcessInfo, Protocol};
    use crate::snapshot::Exposure;

    struct MockRuntime {
        snapshot: Option<Result<DevSnapshot, String>>,
        terminate: Option<Result<(), TerminateFailure>>,
        probes: VecDeque<Result<ProbeOutput, String>>,
        spawn: Option<Result<u32, String>>,
        snapshot_calls: usize,
        terminate_calls: Vec<(u32, bool)>,
        probe_calls: usize,
        spawn_calls: usize,
        sleep_calls: usize,
    }

    impl RestartRuntime for MockRuntime {
        fn snapshot(&mut self) -> Result<DevSnapshot, String> {
            self.snapshot_calls += 1;
            self.snapshot
                .take()
                .unwrap_or_else(|| Err("unexpected snapshot call".into()))
        }

        fn terminate(&mut self, pid: u32, force: bool) -> Result<(), TerminateFailure> {
            self.terminate_calls.push((pid, force));
            self.terminate.take().unwrap_or(Ok(()))
        }

        fn probe(&mut self) -> Result<ProbeOutput, String> {
            self.probe_calls += 1;
            self.probes
                .pop_front()
                .unwrap_or_else(|| Ok(ProbeOutput::default()))
        }

        fn spawn(&mut self, _launch: &LaunchInfo) -> Result<u32, String> {
            self.spawn_calls += 1;
            self.spawn.take().unwrap_or(Ok(9000))
        }

        fn sleep(&mut self, _duration: Duration) {
            self.sleep_calls += 1;
        }
    }

    fn launch(label: &str) -> LaunchInfo {
        LaunchInfo::from_parts(
            Some(std::env::current_exe().expect("current executable")),
            [label, "--serve"].map(OsString::from).to_vec(),
            Some(std::env::current_dir().expect("current directory")),
        )
        .expect("complete launch info")
    }

    fn service(pid: Option<u32>, launch: Option<LaunchInfo>) -> Service {
        Service {
            id: "svc-3000-node".into(),
            port: 3000,
            pid,
            process_name: Some("node".into()),
            command: Some("node --serve".into()),
            cwd: Some("/project".into()),
            user: Some("brad".into()),
            project_id: None,
            framework: Some("Node.js".into()),
            exposure: Exposure::Local,
            url: Some("http://localhost:3000".into()),
            started_age: Some("1m".into()),
            stale: None,
            restartable: launch.is_some(),
            restart_blocked_reason: launch
                .is_none()
                .then(|| "Executable, arguments, or working directory are unavailable".into()),
            launch,
        }
    }

    fn snapshot(service: Service) -> DevSnapshot {
        DevSnapshot {
            generated_at: 1,
            services: vec![service],
            projects: Vec::new(),
            conflicts: Vec::new(),
            docker_hints: Vec::new(),
        }
    }

    fn socket(pid: Option<u32>, launch: Option<LaunchInfo>) -> ListeningSocket {
        ListeningSocket {
            protocol: Protocol::Tcp,
            local_addr: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: 3000,
            pid,
            process: pid.map(|pid| ProcessInfo {
                pid,
                name: Some("node".into()),
                command: Some("node --serve".into()),
                cwd: Some(std::env::current_dir().expect("current directory")),
                user: Some("brad".into()),
                started_secs_ago: Some(1),
                launch,
            }),
            uid: None,
            user: None,
        }
    }

    fn output(socket: ListeningSocket) -> ProbeOutput {
        ProbeOutput {
            sockets: vec![socket],
        }
    }

    fn runtime(service: Service) -> MockRuntime {
        MockRuntime {
            snapshot: Some(Ok(snapshot(service))),
            terminate: Some(Ok(())),
            probes: VecDeque::new(),
            spawn: Some(Ok(9000)),
            snapshot_calls: 0,
            terminate_calls: Vec::new(),
            probe_calls: 0,
            spawn_calls: 0,
            sleep_calls: 0,
        }
    }

    fn request(pid: u32, force: bool) -> RestartRequest {
        RestartRequest {
            service_id: "svc-3000-node".into(),
            pid,
            force,
        }
    }

    #[test]
    fn request_rejects_browser_supplied_launch_data() {
        let json = serde_json::json!({
            "service_id": "svc-3000-node",
            "pid": 10,
            "force": false,
            "executable": "/tmp/anything"
        });
        assert!(serde_json::from_value::<RestartRequest>(json).is_err());
    }

    #[test]
    fn target_validation_rejects_missing_changed_and_unknown_owners() {
        let launch = launch("node");
        let current = snapshot(service(Some(10), Some(launch.clone())));
        let missing = verify_target(&current, "missing", 10)
            .err()
            .expect("missing service");
        assert_eq!(missing.status, StatusCode::CONFLICT);

        let changed = verify_target(&current, "svc-3000-node", 11)
            .err()
            .expect("changed pid");
        assert_eq!(changed.status, StatusCode::CONFLICT);

        let unknown = snapshot(service(None, Some(launch)));
        let unknown = verify_target(&unknown, "svc-3000-node", 10)
            .err()
            .expect("unknown owner");
        assert_eq!(unknown.status, StatusCode::BAD_REQUEST);
    }

    #[test]
    fn self_refusal_happens_before_probe_or_signal() {
        let launch = launch("portdoc");
        let mut runtime = runtime(service(Some(std::process::id()), Some(launch)));
        let failure = execute_with(request(std::process::id(), false), &mut runtime)
            .expect_err("PortDoc must not restart itself");
        assert_eq!(failure.status, StatusCode::FORBIDDEN);
        assert_eq!(runtime.snapshot_calls, 0);
        assert!(runtime.terminate_calls.is_empty());
    }

    #[test]
    fn matching_supervisor_replacement_prevents_duplicate_spawn() {
        let expected = launch("node");
        let mut runtime = runtime(service(Some(10), Some(expected.clone())));
        runtime.probes.extend([
            Ok(ProbeOutput::default()),
            Ok(output(socket(Some(20), Some(expected)))),
        ]);

        let result = execute_with(request(10, false), &mut runtime).expect("restart result");
        assert_eq!(result.outcome, RestartOutcome::SupervisorRestarted);
        assert_eq!(result.pid, Some(20));
        assert_eq!(runtime.spawn_calls, 0);
    }

    #[test]
    fn reused_pid_after_proven_release_still_prevents_duplicate_spawn() {
        let expected = launch("node");
        let mut runtime = runtime(service(Some(10), Some(expected.clone())));
        runtime.probes.extend([
            Ok(ProbeOutput::default()),
            Ok(output(socket(Some(10), Some(expected)))),
        ]);

        let result = execute_with(request(10, false), &mut runtime).expect("restart result");
        assert_eq!(result.outcome, RestartOutcome::SupervisorRestarted);
        assert_eq!(result.pid, Some(10));
        assert_eq!(runtime.spawn_calls, 0);
    }

    #[test]
    fn unrelated_port_replacement_prevents_duplicate_spawn() {
        let expected = launch("node");
        let mut unrelated = launch("other");
        unrelated.argv[1] = "--other".into();
        let mut runtime = runtime(service(Some(10), Some(expected)));
        runtime.probes.extend([
            Ok(ProbeOutput::default()),
            Ok(output(socket(Some(20), Some(unrelated)))),
        ]);

        let result = execute_with(request(10, false), &mut runtime).expect("restart result");
        assert_eq!(result.outcome, RestartOutcome::PortReplaced);
        assert_eq!(result.pid, Some(20));
        assert_eq!(runtime.spawn_calls, 0);
    }

    #[test]
    fn failed_release_returns_force_escalation_without_spawning() {
        let expected = launch("node");
        let mut runtime = runtime(service(Some(10), Some(expected.clone())));
        for _ in 0..RELEASE_ATTEMPTS {
            runtime
                .probes
                .push_back(Ok(output(socket(Some(10), Some(expected.clone())))));
        }

        let result = execute_with(request(10, false), &mut runtime).expect("restart result");
        assert_eq!(result.outcome, RestartOutcome::StillListening);
        assert_eq!(result.pid, None);
        assert_eq!(runtime.spawn_calls, 0);
        assert_eq!(runtime.probe_calls, RELEASE_ATTEMPTS as usize);
    }

    #[test]
    fn force_request_is_forwarded_to_the_verified_termination() {
        let expected = launch("node");
        let mut runtime = runtime(service(Some(10), Some(expected)));
        runtime.terminate = Some(Err(TerminateFailure::NotPermitted("denied".into())));

        let failure = execute_with(request(10, true), &mut runtime).expect_err("permission error");
        assert_eq!(failure.status, StatusCode::FORBIDDEN);
        assert_eq!(runtime.terminate_calls, vec![(10, true)]);
        assert_eq!(runtime.probe_calls, 0);
    }

    #[test]
    fn spawn_failure_is_visible_after_supervisor_window() {
        let expected = launch("node");
        let mut runtime = runtime(service(Some(10), Some(expected)));
        runtime.spawn = Some(Err("binary missing".into()));

        let failure = execute_with(request(10, false), &mut runtime).expect_err("spawn failure");
        assert_eq!(failure.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(failure.message.contains("binary missing"));
        assert_eq!(runtime.probe_calls, 1 + SUPERVISOR_ATTEMPTS as usize);
        assert_eq!(runtime.spawn_calls, 1);
    }

    #[test]
    fn spawned_replacement_returning_to_port_is_success() {
        let expected = launch("node");
        let mut replacement = expected.clone();
        replacement.argv[0] = "/canonical/node".into();
        let mut runtime = runtime(service(Some(10), Some(expected.clone())));
        for _ in 0..=SUPERVISOR_ATTEMPTS {
            runtime.probes.push_back(Ok(ProbeOutput::default()));
        }
        runtime
            .probes
            .push_back(Ok(output(socket(Some(30), Some(replacement)))));

        let result = execute_with(request(10, false), &mut runtime).expect("restart result");
        assert_eq!(result.outcome, RestartOutcome::Restarted);
        assert_eq!(result.pid, Some(30));
        assert_eq!(runtime.spawn_calls, 1);
        assert_eq!(
            serde_json::to_value(&result).expect("response json"),
            serde_json::json!({ "outcome": "restarted", "pid": 30 })
        );
    }

    #[test]
    fn spawned_process_that_never_listens_returns_bounded_outcome() {
        let expected = launch("node");
        let mut runtime = runtime(service(Some(10), Some(expected)));

        let result = execute_with(request(10, false), &mut runtime).expect("restart result");
        assert_eq!(result.outcome, RestartOutcome::NotListening);
        assert_eq!(result.pid, None);
        assert_eq!(runtime.spawn_calls, 1);
        assert_eq!(
            runtime.probe_calls,
            1 + SUPERVISOR_ATTEMPTS as usize + START_ATTEMPTS as usize
        );
    }

    #[test]
    fn unreadable_pid_on_returned_port_is_reported_without_spawning() {
        let expected = launch("node");
        let mut runtime = runtime(service(Some(10), Some(expected)));
        runtime
            .probes
            .extend([Ok(ProbeOutput::default()), Ok(output(socket(None, None)))]);

        let result = execute_with(request(10, false), &mut runtime).expect("restart result");
        assert_eq!(result.outcome, RestartOutcome::PortReplaced);
        assert_eq!(result.pid, None);
        assert_eq!(runtime.spawn_calls, 0);
    }
}
