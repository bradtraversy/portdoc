use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use serde::Deserialize;

use super::command::{CommandRunner, SystemCommandRunner};
use super::{Action, BackgroundError, BackgroundSpec, BackgroundStatus, ManagerState, Status};
use crate::config;
use crate::server::RunMode;

const MANAGER_TIMEOUT: Duration = Duration::from_secs(5);
const HEALTH_TIMEOUT: Duration = Duration::from_millis(300);
const POLL_INTERVAL: Duration = Duration::from_millis(200);
const POLL_ATTEMPTS: usize = 30;

pub(crate) fn run(action: Action, port: u16) -> Result<BackgroundStatus, BackgroundError> {
    if !platform_supported() {
        let detail = unsupported_detail();
        return if action == Action::Status {
            Ok(BackgroundStatus {
                status: Status::Unsupported,
                manager_state: ManagerState::NotConfigured,
                port: None,
                detail: Some(detail),
            })
        } else {
            Err(BackgroundError::Unsupported(detail))
        };
    }

    let config_path = config::config_path().ok_or(BackgroundError::ConfigDirectory)?;
    let executable = if action == Action::Start {
        std::env::current_exe().map_err(BackgroundError::CurrentExecutable)?
    } else {
        PathBuf::new()
    };
    let spec = BackgroundSpec::new(
        executable,
        port,
        std::env::var_os("PATH"),
        definition_path().ok_or(BackgroundError::ConfigDirectory)?,
    )?;
    let definition = if action == Action::Start {
        Some(render(&spec)?)
    } else {
        None
    };
    let runner = SystemCommandRunner;
    let manager = platform_manager(&runner, &spec);
    let probe = TcpHealthProbe;
    let lifecycle = Lifecycle {
        manager: manager.as_ref(),
        probe: &probe,
        spec: &spec,
        config_path: &config_path,
        health_timeout: HEALTH_TIMEOUT,
        poll_interval: POLL_INTERVAL,
        poll_attempts: POLL_ATTEMPTS,
    };

    lifecycle.execute(action, definition.as_deref())
}

trait NativeManager {
    fn install(&self, definition: &str) -> Result<(), BackgroundError>;
    fn start(&self) -> Result<(), BackgroundError>;
    fn state(&self) -> Result<ManagerState, BackgroundError>;
    fn stop(&self) -> Result<(), BackgroundError>;
    fn disable(&self) -> Result<(), BackgroundError>;
}

#[cfg(target_os = "linux")]
impl NativeManager for super::linux::management::Manager<'_> {
    fn install(&self, definition: &str) -> Result<(), BackgroundError> {
        super::linux::management::Manager::install(self, definition)
    }

    fn start(&self) -> Result<(), BackgroundError> {
        super::linux::management::Manager::start(self)
    }

    fn state(&self) -> Result<ManagerState, BackgroundError> {
        super::linux::management::Manager::state(self)
    }

    fn stop(&self) -> Result<(), BackgroundError> {
        super::linux::management::Manager::stop(self)
    }

    fn disable(&self) -> Result<(), BackgroundError> {
        super::linux::management::Manager::disable(self)
    }
}

#[cfg(target_os = "macos")]
impl NativeManager for super::macos::management::Manager<'_> {
    fn install(&self, definition: &str) -> Result<(), BackgroundError> {
        super::macos::management::Manager::install(self, definition)
    }

    fn start(&self) -> Result<(), BackgroundError> {
        super::macos::management::Manager::start(self)
    }

    fn state(&self) -> Result<ManagerState, BackgroundError> {
        super::macos::management::Manager::state(self)
    }

    fn stop(&self) -> Result<(), BackgroundError> {
        super::macos::management::Manager::stop(self)
    }

    fn disable(&self) -> Result<(), BackgroundError> {
        super::macos::management::Manager::disable(self)
    }
}

#[cfg(target_os = "windows")]
impl NativeManager for super::windows::management::Manager<'_> {
    fn install(&self, definition: &str) -> Result<(), BackgroundError> {
        super::windows::management::Manager::install(self, definition)
    }

    fn start(&self) -> Result<(), BackgroundError> {
        super::windows::management::Manager::start(self)
    }

    fn state(&self) -> Result<ManagerState, BackgroundError> {
        super::windows::management::Manager::state(self)
    }

    fn stop(&self) -> Result<(), BackgroundError> {
        super::windows::management::Manager::stop(self)
    }

    fn disable(&self) -> Result<(), BackgroundError> {
        super::windows::management::Manager::disable(self)
    }
}

#[cfg(target_os = "linux")]
fn platform_manager<'a>(
    runner: &'a dyn CommandRunner,
    spec: &BackgroundSpec,
) -> Box<dyn NativeManager + 'a> {
    Box::new(super::linux::management::Manager::new(
        runner,
        spec.definition_path.clone(),
        MANAGER_TIMEOUT,
    ))
}

#[cfg(target_os = "macos")]
fn platform_manager<'a>(
    runner: &'a dyn CommandRunner,
    spec: &BackgroundSpec,
) -> Box<dyn NativeManager + 'a> {
    Box::new(super::macos::management::Manager::current(
        runner,
        spec.definition_path.clone(),
        MANAGER_TIMEOUT,
    ))
}

#[cfg(target_os = "windows")]
fn platform_manager<'a>(
    runner: &'a dyn CommandRunner,
    spec: &BackgroundSpec,
) -> Box<dyn NativeManager + 'a> {
    Box::new(super::windows::management::Manager::new(
        runner,
        spec.definition_path.clone(),
        MANAGER_TIMEOUT,
    ))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn platform_manager<'a>(
    _runner: &'a dyn CommandRunner,
    _spec: &BackgroundSpec,
) -> Box<dyn NativeManager + 'a> {
    unreachable!("unsupported platforms return before manager construction")
}

#[cfg(target_os = "linux")]
fn platform_supported() -> bool {
    Path::new("/run/systemd/system").is_dir()
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn platform_supported() -> bool {
    true
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn platform_supported() -> bool {
    false
}

#[cfg(target_os = "linux")]
fn unsupported_detail() -> String {
    "this Linux session is not managed by systemd".into()
}

#[cfg(target_os = "macos")]
fn unsupported_detail() -> String {
    "launchd is unavailable".into()
}

#[cfg(target_os = "windows")]
fn unsupported_detail() -> String {
    "Task Scheduler is unavailable".into()
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn unsupported_detail() -> String {
    "the current operating system has no supported per-user manager".into()
}

#[cfg(target_os = "linux")]
fn definition_path() -> Option<PathBuf> {
    dirs::config_dir().map(|path| path.join("systemd/user/portdoc.service"))
}

#[cfg(target_os = "macos")]
fn definition_path() -> Option<PathBuf> {
    dirs::home_dir().map(|path| {
        path.join("Library")
            .join("LaunchAgents")
            .join("com.traversymedia.portdoc.plist")
    })
}

#[cfg(target_os = "windows")]
fn definition_path() -> Option<PathBuf> {
    dirs::config_dir().map(|path| path.join("portdoc").join("PortDoc.xml"))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn definition_path() -> Option<PathBuf> {
    None
}

#[cfg(target_os = "linux")]
fn render(spec: &BackgroundSpec) -> Result<String, BackgroundError> {
    Ok(super::linux::render(spec)?)
}

#[cfg(target_os = "macos")]
fn render(spec: &BackgroundSpec) -> Result<String, BackgroundError> {
    Ok(super::macos::render(spec)?)
}

#[cfg(target_os = "windows")]
fn render(spec: &BackgroundSpec) -> Result<String, BackgroundError> {
    Ok(super::windows::render(spec)?)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn render(_spec: &BackgroundSpec) -> Result<String, BackgroundError> {
    unreachable!("unsupported platforms return before definition rendering")
}

struct Lifecycle<'a> {
    manager: &'a dyn NativeManager,
    probe: &'a dyn HealthProbe,
    spec: &'a BackgroundSpec,
    config_path: &'a Path,
    health_timeout: Duration,
    poll_interval: Duration,
    poll_attempts: usize,
}

impl Lifecycle<'_> {
    fn execute(
        &self,
        action: Action,
        definition: Option<&str>,
    ) -> Result<BackgroundStatus, BackgroundError> {
        match action {
            Action::Start => self.start(definition.expect("start always renders a definition")),
            Action::Stop => self.stop(),
            Action::Status => self.status(),
            Action::Disable => self.disable(),
        }
    }

    fn start(&self, definition: &str) -> Result<BackgroundStatus, BackgroundError> {
        let previous_config = config::load(self.config_path);
        let manager_state = self.manager.state()?;
        let endpoint = self.probe.probe(self.spec.port, self.health_timeout);
        self.reject_conflict(self.spec.port, manager_state, &endpoint)?;

        if manager_state != ManagerState::NotConfigured {
            self.manager.stop()?;
            self.wait_for_stop(previous_config.background_port.or(Some(self.spec.port)))?;
        }

        self.manager.install(definition)?;
        self.manager.start()?;
        self.wait_for_background()?;
        if self.manager.state()? == ManagerState::NotConfigured {
            return Err(BackgroundError::UnexpectedStatus {
                manager: "native manager",
                status: "not configured after start".into(),
            });
        }

        let mut updated_config = previous_config;
        updated_config.background_port = Some(self.spec.port);
        config::save(self.config_path, &updated_config).map_err(|source| {
            BackgroundError::SaveConfig {
                path: self.config_path.to_path_buf(),
                source,
            }
        })?;

        Ok(BackgroundStatus {
            status: Status::Running,
            manager_state: ManagerState::Active,
            port: Some(self.spec.port),
            detail: None,
        })
    }

    fn stop(&self) -> Result<BackgroundStatus, BackgroundError> {
        let saved_port = config::load(self.config_path).background_port;
        let manager_state = self.manager.state()?;
        let endpoint = saved_port.map(|port| self.probe.probe(port, self.health_timeout));

        if manager_state == ManagerState::NotConfigured {
            if let (Some(port), Some(endpoint)) = (saved_port, endpoint.as_ref()) {
                self.reject_conflict(port, manager_state, endpoint)?;
                return Ok(status_for(manager_state, Some(port), endpoint.clone()));
            }
            return Ok(status_for(
                manager_state,
                saved_port,
                EndpointState::Unavailable,
            ));
        }

        self.manager.stop()?;
        self.wait_for_stop(saved_port)?;

        Ok(BackgroundStatus {
            status: Status::Stopped,
            manager_state: ManagerState::Stopped,
            port: saved_port,
            detail: None,
        })
    }

    fn status(&self) -> Result<BackgroundStatus, BackgroundError> {
        let saved_port = config::load(self.config_path).background_port;
        let manager_state = self.manager.state()?;
        let endpoint = saved_port
            .map(|port| self.probe.probe(port, self.health_timeout))
            .unwrap_or(EndpointState::Unavailable);
        Ok(status_for(manager_state, saved_port, endpoint))
    }

    fn disable(&self) -> Result<BackgroundStatus, BackgroundError> {
        let mut saved_config = config::load(self.config_path);
        let manager_state = self.manager.state()?;
        let saved_port = saved_config.background_port;

        if manager_state != ManagerState::NotConfigured {
            self.manager.stop()?;
            self.wait_for_stop(saved_port)?;
            self.manager.disable()?;
            self.wait_for_disable()?;
        }

        if saved_config.background_port.take().is_some() {
            config::save(self.config_path, &saved_config).map_err(|source| {
                BackgroundError::SaveConfig {
                    path: self.config_path.to_path_buf(),
                    source,
                }
            })?;
        }

        Ok(BackgroundStatus {
            status: Status::NotConfigured,
            manager_state: ManagerState::NotConfigured,
            port: None,
            detail: None,
        })
    }

    fn reject_conflict(
        &self,
        port: u16,
        manager_state: ManagerState,
        endpoint: &EndpointState,
    ) -> Result<(), BackgroundError> {
        let owned_background = manager_state != ManagerState::NotConfigured
            && matches!(endpoint, EndpointState::PortDoc(RunMode::Background, _));
        if matches!(endpoint, EndpointState::Unavailable) || owned_background {
            return Ok(());
        }

        Err(BackgroundError::PortConflict {
            port,
            detail: endpoint.detail(),
        })
    }

    fn wait_for_background(&self) -> Result<(), BackgroundError> {
        for attempt in 0..self.poll_attempts {
            match self.probe.probe(self.spec.port, self.health_timeout) {
                EndpointState::PortDoc(RunMode::Background, _) => return Ok(()),
                EndpointState::Unavailable => self.pause(attempt),
                endpoint => {
                    return Err(BackgroundError::PortConflict {
                        port: self.spec.port,
                        detail: endpoint.detail(),
                    });
                }
            }
        }
        Err(BackgroundError::StartTimeout {
            port: self.spec.port,
        })
    }

    fn wait_for_stop(&self, port: Option<u16>) -> Result<(), BackgroundError> {
        for attempt in 0..self.poll_attempts {
            let manager_stopped = !manager_state_matches_running(self.manager.state()?);
            let endpoint_stopped = port.is_none_or(|port| {
                !matches!(
                    self.probe.probe(port, self.health_timeout),
                    EndpointState::PortDoc(RunMode::Background, _)
                )
            });
            if manager_stopped && endpoint_stopped {
                return Ok(());
            }
            self.pause(attempt);
        }
        Err(BackgroundError::StopTimeout)
    }

    fn wait_for_disable(&self) -> Result<(), BackgroundError> {
        for attempt in 0..self.poll_attempts {
            if self.manager.state()? == ManagerState::NotConfigured {
                return Ok(());
            }
            self.pause(attempt);
        }
        Err(BackgroundError::DisableTimeout)
    }

    fn pause(&self, attempt: usize) {
        if attempt + 1 < self.poll_attempts && !self.poll_interval.is_zero() {
            thread::sleep(self.poll_interval);
        }
    }
}

fn manager_state_matches_running(state: ManagerState) -> bool {
    matches!(state, ManagerState::Active | ManagerState::Failed)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum EndpointState {
    Unavailable,
    PortDoc(RunMode, u32),
    Other(String),
}

impl EndpointState {
    fn detail(&self) -> String {
        match self {
            Self::Unavailable => "the endpoint is unavailable".into(),
            Self::PortDoc(RunMode::Foreground, pid) => {
                format!("foreground PortDoc process {pid} is using the port")
            }
            Self::PortDoc(RunMode::Background, pid) => {
                format!("unmanaged background PortDoc process {pid} is using the port")
            }
            Self::Other(detail) => detail.clone(),
        }
    }
}

trait HealthProbe {
    fn probe(&self, port: u16, timeout: Duration) -> EndpointState;
}

struct TcpHealthProbe;

impl HealthProbe for TcpHealthProbe {
    fn probe(&self, port: u16, timeout: Duration) -> EndpointState {
        let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
        let mut stream = match TcpStream::connect_timeout(&address.into(), timeout) {
            Ok(stream) => stream,
            Err(_) => return EndpointState::Unavailable,
        };
        if stream.set_read_timeout(Some(timeout)).is_err()
            || stream.set_write_timeout(Some(timeout)).is_err()
        {
            return EndpointState::Other("a listener accepted the connection but timed out".into());
        }
        let request = format!(
            "GET /api/health HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        );
        if stream.write_all(request.as_bytes()).is_err() {
            return EndpointState::Other(
                "a listener accepted the connection but did not accept an HTTP request".into(),
            );
        }

        let mut response = Vec::new();
        if stream.take(16 * 1024).read_to_end(&mut response).is_err() {
            return EndpointState::Other(
                "a listener accepted the connection but did not return PortDoc health".into(),
            );
        }
        parse_health_response(&response)
    }
}

#[derive(Deserialize)]
struct HealthPayload {
    status: String,
    pid: u32,
    run_mode: RunMode,
}

fn parse_health_response(response: &[u8]) -> EndpointState {
    let Some(header_end) = response.windows(4).position(|window| window == b"\r\n\r\n") else {
        return EndpointState::Other("the listener returned a malformed HTTP response".into());
    };
    let headers = String::from_utf8_lossy(&response[..header_end]);
    if !headers
        .lines()
        .next()
        .is_some_and(|line| line.starts_with("HTTP/1.0 200") || line.starts_with("HTTP/1.1 200"))
    {
        return EndpointState::Other("the listener did not return PortDoc health".into());
    }
    let body = &response[header_end + 4..];
    match serde_json::from_slice::<HealthPayload>(body) {
        Ok(health) if health.status == "ok" && health.pid > 0 => {
            EndpointState::PortDoc(health.run_mode, health.pid)
        }
        _ => EndpointState::Other("the listener returned invalid PortDoc health".into()),
    }
}

fn status_for(
    manager_state: ManagerState,
    port: Option<u16>,
    endpoint: EndpointState,
) -> BackgroundStatus {
    let (status, detail) = match (&endpoint, manager_state) {
        (EndpointState::Unavailable, ManagerState::NotConfigured) => (Status::NotConfigured, None),
        (EndpointState::Unavailable, ManagerState::Stopped) => (
            Status::Stopped,
            port.is_none()
                .then(|| "the configured health port is unknown".into()),
        ),
        (EndpointState::Unavailable, ManagerState::Active | ManagerState::Failed) => (
            Status::Unhealthy,
            Some("the native manager entry exists but PortDoc health is unavailable".into()),
        ),
        (EndpointState::PortDoc(RunMode::Background, _), ManagerState::NotConfigured) => {
            (Status::PortConflict, Some(endpoint.detail()))
        }
        (EndpointState::PortDoc(RunMode::Background, _), _) => (Status::Running, None),
        (EndpointState::PortDoc(RunMode::Foreground, _) | EndpointState::Other(_), _) => {
            (Status::PortConflict, Some(endpoint.detail()))
        }
    };
    BackgroundStatus {
        status,
        manager_state,
        port,
        detail,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::fs;
    use std::sync::Mutex;

    use super::*;

    struct FakeManager {
        states: Mutex<VecDeque<ManagerState>>,
        calls: Mutex<Vec<&'static str>>,
    }

    impl FakeManager {
        fn new(states: impl IntoIterator<Item = ManagerState>) -> Self {
            Self {
                states: Mutex::new(states.into_iter().collect()),
                calls: Mutex::new(Vec::new()),
            }
        }

        fn calls(&self) -> Vec<&'static str> {
            self.calls.lock().expect("calls lock").clone()
        }
    }

    impl NativeManager for FakeManager {
        fn install(&self, _definition: &str) -> Result<(), BackgroundError> {
            self.calls.lock().expect("calls lock").push("install");
            Ok(())
        }

        fn start(&self) -> Result<(), BackgroundError> {
            self.calls.lock().expect("calls lock").push("start");
            Ok(())
        }

        fn state(&self) -> Result<ManagerState, BackgroundError> {
            self.calls.lock().expect("calls lock").push("state");
            let mut states = self.states.lock().expect("states lock");
            let state = states.front().copied().unwrap_or(ManagerState::Stopped);
            if states.len() > 1 {
                states.pop_front();
            }
            Ok(state)
        }

        fn stop(&self) -> Result<(), BackgroundError> {
            self.calls.lock().expect("calls lock").push("stop");
            Ok(())
        }

        fn disable(&self) -> Result<(), BackgroundError> {
            self.calls.lock().expect("calls lock").push("disable");
            Ok(())
        }
    }

    struct FakeProbe {
        states: Mutex<VecDeque<EndpointState>>,
        ports: Mutex<Vec<u16>>,
    }

    impl FakeProbe {
        fn new(states: impl IntoIterator<Item = EndpointState>) -> Self {
            Self {
                states: Mutex::new(states.into_iter().collect()),
                ports: Mutex::new(Vec::new()),
            }
        }

        fn ports(&self) -> Vec<u16> {
            self.ports.lock().expect("ports lock").clone()
        }
    }

    impl HealthProbe for FakeProbe {
        fn probe(&self, port: u16, _timeout: Duration) -> EndpointState {
            self.ports.lock().expect("ports lock").push(port);
            let mut states = self.states.lock().expect("states lock");
            let state = states
                .front()
                .cloned()
                .unwrap_or(EndpointState::Unavailable);
            if states.len() > 1 {
                states.pop_front();
            }
            state
        }
    }

    fn temp_base(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "portdoc-lifecycle-test-{tag}-{}",
            std::process::id()
        ))
    }

    fn spec(base: &Path) -> BackgroundSpec {
        BackgroundSpec::new(
            PathBuf::from("/opt/PortDoc/portdoc"),
            7799,
            Some("/usr/bin".into()),
            base.join("portdoc.service"),
        )
        .expect("spec")
    }

    fn lifecycle<'a>(
        manager: &'a dyn NativeManager,
        probe: &'a dyn HealthProbe,
        spec: &'a BackgroundSpec,
        config_path: &'a Path,
    ) -> Lifecycle<'a> {
        Lifecycle {
            manager,
            probe,
            spec,
            config_path,
            health_timeout: Duration::ZERO,
            poll_interval: Duration::ZERO,
            poll_attempts: 3,
        }
    }

    #[test]
    fn status_reports_every_stable_state() {
        let cases = [
            (
                ManagerState::NotConfigured,
                None,
                EndpointState::Unavailable,
                Status::NotConfigured,
            ),
            (
                ManagerState::Stopped,
                Some(7799),
                EndpointState::Unavailable,
                Status::Stopped,
            ),
            (
                ManagerState::Active,
                Some(7799),
                EndpointState::PortDoc(RunMode::Background, 42),
                Status::Running,
            ),
            (
                ManagerState::Active,
                Some(7799),
                EndpointState::Unavailable,
                Status::Unhealthy,
            ),
            (
                ManagerState::Stopped,
                Some(7799),
                EndpointState::PortDoc(RunMode::Foreground, 43),
                Status::PortConflict,
            ),
            (
                ManagerState::Stopped,
                Some(7799),
                EndpointState::Other("another server is using the port".into()),
                Status::PortConflict,
            ),
        ];

        for (manager_state, port, endpoint, expected) in cases {
            assert_eq!(status_for(manager_state, port, endpoint).status, expected);
        }
    }

    #[test]
    fn start_persists_the_port_only_after_verified_background_health() {
        let base = temp_base("start");
        let config_path = base.join("config.json");
        let spec = spec(&base);
        let manager = FakeManager::new([ManagerState::NotConfigured, ManagerState::Stopped]);
        let probe = FakeProbe::new([
            EndpointState::Unavailable,
            EndpointState::Unavailable,
            EndpointState::PortDoc(RunMode::Background, 42),
        ]);

        let status = lifecycle(&manager, &probe, &spec, &config_path)
            .execute(Action::Start, Some("definition"))
            .expect("start");

        assert_eq!(status.status, Status::Running);
        assert_eq!(manager.calls(), vec!["state", "install", "start", "state"]);
        assert_eq!(config::load(&config_path).background_port, Some(7799));
        fs::remove_dir_all(base).expect("cleanup");
    }

    #[test]
    fn failed_start_preserves_the_previous_config() {
        let base = temp_base("failed-start");
        let config_path = base.join("config.json");
        let saved = config::Config {
            background_port: Some(7788),
            ..config::Config::default()
        };
        config::save(&config_path, &saved).expect("save prior config");
        let spec = spec(&base);
        let manager = FakeManager::new([ManagerState::NotConfigured]);
        let probe = FakeProbe::new([EndpointState::Unavailable]);

        let result = lifecycle(&manager, &probe, &spec, &config_path)
            .execute(Action::Start, Some("definition"));

        assert!(matches!(
            result,
            Err(BackgroundError::StartTimeout { port: 7799 })
        ));
        assert_eq!(config::load(&config_path), saved);
        fs::remove_dir_all(base).expect("cleanup");
    }

    #[test]
    fn changing_ports_waits_for_the_previous_managed_endpoint_to_stop() {
        let base = temp_base("changed-port");
        let config_path = base.join("config.json");
        let saved = config::Config {
            background_port: Some(7788),
            ..config::Config::default()
        };
        config::save(&config_path, &saved).expect("save prior config");
        let spec = spec(&base);
        let manager = FakeManager::new([
            ManagerState::Active,
            ManagerState::Stopped,
            ManagerState::Stopped,
        ]);
        let probe = FakeProbe::new([
            EndpointState::Unavailable,
            EndpointState::Unavailable,
            EndpointState::PortDoc(RunMode::Background, 42),
        ]);

        lifecycle(&manager, &probe, &spec, &config_path)
            .execute(Action::Start, Some("definition"))
            .expect("start on changed port");

        assert_eq!(probe.ports(), vec![7799, 7788, 7799]);
        assert_eq!(config::load(&config_path).background_port, Some(7799));
        fs::remove_dir_all(base).expect("cleanup");
    }

    #[test]
    fn start_never_stops_a_foreground_portdoc() {
        let base = temp_base("foreground-conflict");
        let spec = spec(&base);
        let manager = FakeManager::new([ManagerState::NotConfigured]);
        let probe = FakeProbe::new([EndpointState::PortDoc(RunMode::Foreground, 88)]);

        let result = lifecycle(&manager, &probe, &spec, &base.join("config.json"))
            .execute(Action::Start, Some("definition"));

        assert!(matches!(result, Err(BackgroundError::PortConflict { .. })));
        assert_eq!(manager.calls(), vec!["state"]);
    }

    #[test]
    fn start_never_stops_an_unrelated_listener() {
        let base = temp_base("listener-conflict");
        let spec = spec(&base);
        let manager = FakeManager::new([ManagerState::NotConfigured]);
        let probe = FakeProbe::new([EndpointState::Other("not PortDoc".into())]);

        let result = lifecycle(&manager, &probe, &spec, &base.join("config.json"))
            .execute(Action::Start, Some("definition"));

        assert!(matches!(result, Err(BackgroundError::PortConflict { .. })));
        assert_eq!(manager.calls(), vec!["state"]);
    }

    #[test]
    fn stop_addresses_only_a_registered_manager_entry() {
        let base = temp_base("safe-stop");
        let config_path = base.join("config.json");
        let saved = config::Config {
            background_port: Some(7799),
            ..config::Config::default()
        };
        config::save(&config_path, &saved).expect("save config");
        let spec = spec(&base);
        let manager = FakeManager::new([ManagerState::NotConfigured]);
        let probe = FakeProbe::new([EndpointState::PortDoc(RunMode::Foreground, 91)]);

        let result = lifecycle(&manager, &probe, &spec, &config_path).stop();

        assert!(matches!(result, Err(BackgroundError::PortConflict { .. })));
        assert_eq!(manager.calls(), vec!["state"]);
        fs::remove_dir_all(base).expect("cleanup");
    }

    #[test]
    fn disable_unregisters_the_manager_and_clears_only_the_saved_port() {
        let base = temp_base("disable");
        let config_path = base.join("config.json");
        let saved = config::Config {
            ignored_services: vec!["svc-3000-node".into()],
            editor: "cursor".into(),
            background_port: Some(7799),
        };
        config::save(&config_path, &saved).expect("save config");
        let spec = spec(&base);
        let manager = FakeManager::new([
            ManagerState::Active,
            ManagerState::Stopped,
            ManagerState::NotConfigured,
        ]);
        let probe = FakeProbe::new([
            EndpointState::PortDoc(RunMode::Background, 99),
            EndpointState::Unavailable,
        ]);

        let result = lifecycle(&manager, &probe, &spec, &config_path)
            .disable()
            .expect("disable");

        assert_eq!(result.status, Status::NotConfigured);
        assert_eq!(
            manager.calls(),
            vec!["state", "stop", "state", "state", "disable", "state"]
        );
        let updated = config::load(&config_path);
        assert_eq!(updated.background_port, None);
        assert_eq!(updated.editor, "cursor");
        assert_eq!(updated.ignored_services, vec!["svc-3000-node"]);
        fs::remove_dir_all(base).expect("cleanup");
    }

    #[test]
    fn health_parser_rejects_wrong_modes_and_malformed_payloads_safely() {
        let response = b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\r\n{\"status\":\"ok\",\"pid\":42,\"run_mode\":\"background\"}";
        assert_eq!(
            parse_health_response(response),
            EndpointState::PortDoc(RunMode::Background, 42)
        );

        let malformed =
            b"HTTP/1.1 200 OK\r\n\r\n{\"status\":\"ok\",\"pid\":0,\"run_mode\":\"background\"}";
        assert!(matches!(
            parse_health_response(malformed),
            EndpointState::Other(_)
        ));

        let wrong_path = b"HTTP/1.1 404 Not Found\r\n\r\n";
        assert!(matches!(
            parse_health_response(wrong_path),
            EndpointState::Other(_)
        ));
    }
}
