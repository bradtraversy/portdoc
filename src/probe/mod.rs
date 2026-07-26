//! Platform probing boundary (feature 4). A `Probe` answers "what is
//! listening on this machine" in raw OS terms; the snapshot adapter
//! (feature 6) turns that into the `DevSnapshot` contract. Platforms without
//! an implementation return `None` from `platform_probe()` so the binary
//! still builds and runs everywhere.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

use std::ffi::OsString;
use std::net::IpAddr;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    // Only probe implementations construct this; platforms without one
    // would otherwise flag it dead.
    #[cfg_attr(
        not(any(target_os = "linux", target_os = "macos", target_os = "windows")),
        allow(dead_code)
    )]
    Tcp,
}

#[derive(Debug, Clone)]
pub struct ListeningSocket {
    pub protocol: Protocol,
    pub local_addr: IpAddr,
    pub port: u16,
    pub pid: Option<u32>,
    pub process: Option<ProcessInfo>,
    /// Socket owner from the kernel table - readable even when the pid
    /// join fails, which is what unknown-owner diagnostics rely on.
    pub uid: Option<u32>,
    pub user: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchInfo {
    pub executable: PathBuf,
    pub argv: Vec<OsString>,
    pub cwd: PathBuf,
}

impl LaunchInfo {
    pub fn from_parts(
        executable: Option<PathBuf>,
        argv: Vec<OsString>,
        cwd: Option<PathBuf>,
    ) -> Option<Self> {
        let executable = executable.filter(|path| path.is_absolute())?;
        let cwd = cwd.filter(|path| path.is_absolute())?;
        if argv.is_empty() {
            return None;
        }
        Some(Self {
            executable,
            argv,
            cwd,
        })
    }

    pub fn arguments(&self) -> &[OsString] {
        &self.argv[1..]
    }
}

/// Everything but `pid` is optional: unknown owners are a first-class case.
#[derive(Debug, Clone)]
pub struct ProcessInfo {
    // Duplicates ListeningSocket.pid, which consumers read instead.
    #[allow(dead_code)]
    pub pid: u32,
    pub name: Option<String>,
    pub command: Option<String>,
    pub cwd: Option<PathBuf>,
    pub user: Option<String>,
    pub started_secs_ago: Option<u64>,
    pub launch: Option<LaunchInfo>,
}

#[derive(Debug, Default)]
pub struct ProbeOutput {
    pub sockets: Vec<ListeningSocket>,
}

#[derive(Debug, thiserror::Error)]
pub enum ProbeError {
    #[error("failed to read {path}: {source}")]
    #[cfg_attr(
        not(any(target_os = "linux", target_os = "macos", target_os = "windows")),
        allow(dead_code)
    )]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    // Never constructed today: platform_probe() returns None instead.
    #[allow(dead_code)]
    #[error("probing is not supported on this platform")]
    Unsupported,
}

pub trait Probe {
    /// Short backend name for diagnostics ("linux-proc").
    fn name(&self) -> &'static str;
    fn probe(&self) -> Result<ProbeOutput, ProbeError>;
}

#[cfg(target_os = "linux")]
pub fn platform_probe() -> Option<Box<dyn Probe>> {
    Some(Box::new(linux::LinuxProbe))
}

#[cfg(target_os = "macos")]
pub fn platform_probe() -> Option<Box<dyn Probe>> {
    Some(Box::new(macos::MacProbe))
}

#[cfg(target_os = "windows")]
pub fn platform_probe() -> Option<Box<dyn Probe>> {
    Some(Box::new(windows::WindowsProbe))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub fn platform_probe() -> Option<Box<dyn Probe>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(target_os = "linux")]
    fn linux_gets_a_probe() {
        let probe = platform_probe().expect("linux should have a probe");
        assert_eq!(probe.name(), "linux-proc");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn linux_probe_runs() {
        let probe = platform_probe().expect("linux should have a probe");
        let output = probe.probe().expect("probe should succeed on linux");
        // sorted by port, per the probe's stability guarantee
        assert!(output.sockets.is_sorted_by_key(|s| s.port));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn macos_gets_a_probe() {
        let probe = platform_probe().expect("macos should have a probe");
        assert_eq!(probe.name(), "macos-netstat");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn macos_probe_runs() {
        let probe = platform_probe().expect("macos should have a probe");
        let output = probe.probe().expect("probe should succeed on macos");
        // sorted by port, per the probe's stability guarantee
        assert!(output.sockets.is_sorted_by_key(|s| s.port));
    }

    #[test]
    #[cfg(target_os = "windows")]
    fn windows_gets_a_probe() {
        let probe = platform_probe().expect("windows should have a probe");
        assert_eq!(probe.name(), "windows-netstat");
    }

    #[test]
    #[cfg(target_os = "windows")]
    fn windows_probe_runs() {
        let probe = platform_probe().expect("windows should have a probe");
        let output = probe.probe().expect("probe should succeed on windows");
        // sorted by port, per the probe's stability guarantee
        assert!(output.sockets.is_sorted_by_key(|s| s.port));
    }

    #[test]
    fn probe_error_formats_with_context() {
        let err = ProbeError::Io {
            path: "/proc/net/tcp".into(),
            source: std::io::Error::from(std::io::ErrorKind::PermissionDenied),
        };
        assert!(err.to_string().contains("/proc/net/tcp"));
        assert_eq!(
            ProbeError::Unsupported.to_string(),
            "probing is not supported on this platform"
        );
    }

    #[test]
    fn launch_info_requires_exact_absolute_parts() {
        let executable = std::env::current_exe().expect("current executable");
        let cwd = std::env::current_dir().expect("current directory");
        let argv = vec![OsString::from("node"), OsString::from("server.js")];
        assert!(LaunchInfo::from_parts(None, argv.clone(), Some(cwd.clone())).is_none());
        assert!(
            LaunchInfo::from_parts(Some("node".into()), argv.clone(), Some(cwd.clone())).is_none()
        );
        assert!(LaunchInfo::from_parts(Some(executable.clone()), Vec::new(), Some(cwd)).is_none());
        assert!(
            LaunchInfo::from_parts(Some(executable), argv, Some("relative-cwd".into())).is_none()
        );
    }

    #[test]
    fn launch_info_preserves_argument_boundaries() {
        let executable = std::env::current_exe().expect("current executable");
        let cwd = std::env::current_dir().expect("current directory");
        let launch = LaunchInfo::from_parts(
            Some(executable),
            ["node", "server with spaces.js", "; touch /tmp/nope"]
                .map(OsString::from)
                .to_vec(),
            Some(cwd),
        )
        .expect("complete launch info");
        assert_eq!(launch.arguments(), &launch.argv[1..]);
        assert_eq!(launch.arguments().len(), 2);
    }
}
