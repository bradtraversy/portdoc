//! Process actions: signal delivery, release polling, and safe relaunch.
//! The safety guards (self-refusal, verify handshake) live in the stop
//! endpoint; this module only knows pids and signals.

use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use crate::probe::LaunchInfo;

#[derive(Debug, thiserror::Error)]
pub enum StopError {
    // Only the unix terminate constructs these two.
    #[cfg_attr(not(unix), allow(dead_code))]
    #[error("permission denied - the process is owned by another user")]
    NotPermitted,
    #[cfg_attr(not(unix), allow(dead_code))]
    #[error("no such process")]
    NoSuchProcess,
    #[error("failed to signal the process: {0}")]
    Io(#[from] std::io::Error),
    #[cfg(any(windows, test))]
    #[error("failed to stop process: {0}")]
    TaskkillFailed(String),
    #[cfg(not(any(unix, windows)))]
    #[error("stopping processes is not supported on this platform")]
    Unsupported,
}

#[derive(Debug, thiserror::Error)]
pub enum RestartError {
    #[error("failed to create child reaper: {0}")]
    Reaper(#[source] std::io::Error),
    #[error("failed to launch replacement: {0}")]
    Spawn(#[source] std::io::Error),
    #[error("child reaper stopped before receiving replacement")]
    ReaperUnavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplacementState {
    Matching(u32),
    Unrelated(Option<u32>),
    Absent,
}

fn replacement_command(launch: &LaunchInfo) -> Command {
    let mut command = Command::new(&launch.executable);
    command
        .args(launch.arguments())
        .current_dir(&launch.cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    command
}

pub fn spawn_replacement(launch: &LaunchInfo) -> Result<u32, RestartError> {
    let (sender, receiver) = mpsc::sync_channel::<std::process::Child>(1);
    thread::Builder::new()
        .name("portdoc-child-reaper".into())
        .spawn(move || {
            if let Ok(mut child) = receiver.recv() {
                let _ = child.wait();
            }
        })
        .map_err(RestartError::Reaper)?;

    let child = replacement_command(launch)
        .spawn()
        .map_err(RestartError::Spawn)?;
    let pid = child.id();
    if let Err(error) = sender.send(child) {
        let mut child = error.0;
        let _ = child.kill();
        let _ = child.wait();
        return Err(RestartError::ReaperUnavailable);
    }
    Ok(pid)
}

pub fn classify_replacement<'a>(
    expected: &LaunchInfo,
    candidates: impl IntoIterator<Item = (Option<u32>, Option<&'a LaunchInfo>)>,
) -> ReplacementState {
    let mut unrelated: Option<Option<u32>> = None;
    for (pid, launch) in candidates {
        if let Some(pid) = pid
            && launch.is_some_and(|candidate| same_launch_identity(expected, candidate))
        {
            return ReplacementState::Matching(pid);
        }
        if unrelated.is_none() {
            unrelated = Some(pid);
        }
    }
    unrelated
        .map(ReplacementState::Unrelated)
        .unwrap_or(ReplacementState::Absent)
}

fn same_launch_identity(expected: &LaunchInfo, candidate: &LaunchInfo) -> bool {
    expected.executable == candidate.executable
        && expected.arguments() == candidate.arguments()
        && expected.cwd == candidate.cwd
}

#[cfg(unix)]
pub fn terminate(pid: u32, force: bool) -> Result<(), StopError> {
    let signal = if force { libc::SIGKILL } else { libc::SIGTERM };
    // SAFETY: kill(2) takes a pid and a signal number; no memory involved.
    let rc = unsafe { libc::kill(pid as libc::pid_t, signal) };
    if rc == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    match err.raw_os_error() {
        Some(libc::EPERM) => Err(StopError::NotPermitted),
        Some(libc::ESRCH) => Err(StopError::NoSuchProcess),
        _ => Err(StopError::Io(err)),
    }
}

#[cfg(windows)]
pub fn terminate(pid: u32, force: bool) -> Result<(), StopError> {
    terminate_windows_with(
        pid,
        force,
        |args| {
            let output = Command::new("taskkill")
                .args(args)
                .stdin(Stdio::null())
                .output()?;
            let message_bytes = if output.stderr.is_empty() {
                &output.stdout
            } else {
                &output.stderr
            };
            Ok(TaskkillOutcome {
                success: output.status.success(),
                status: output.status.code(),
                message: String::from_utf8_lossy(message_bytes).trim().to_string(),
            })
        },
        windows_process_exists,
    )
}

#[cfg(windows)]
fn windows_process_exists(pid: u32) -> bool {
    let pid = sysinfo::Pid::from_u32(pid);
    let pids = [pid];
    let mut system = sysinfo::System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&pids), true);
    system.process(pid).is_some()
}

#[cfg(any(windows, test))]
struct TaskkillOutcome {
    success: bool,
    status: Option<i32>,
    message: String,
}

#[cfg(any(windows, test))]
fn taskkill_args(pid: u32, force: bool) -> Vec<std::ffi::OsString> {
    let mut args = Vec::with_capacity(if force { 3 } else { 2 });
    if force {
        args.push("/F".into());
    }
    args.extend(["/PID".into(), pid.to_string().into()]);
    args
}

#[cfg(any(windows, test))]
fn terminate_windows_with(
    pid: u32,
    force: bool,
    run: impl FnOnce(&[std::ffi::OsString]) -> Result<TaskkillOutcome, std::io::Error>,
    process_exists: impl FnOnce(u32) -> bool,
) -> Result<(), StopError> {
    let outcome = run(&taskkill_args(pid, force))?;
    if outcome.success {
        return Ok(());
    }
    if !process_exists(pid) {
        return Err(StopError::NoSuchProcess);
    }
    if !force {
        return Ok(());
    }
    let status = outcome
        .status
        .map_or_else(|| "unknown status".to_string(), |code| code.to_string());
    let detail = if outcome.message.is_empty() {
        format!("taskkill exited with {status}")
    } else {
        format!("taskkill exited with {status}: {}", outcome.message)
    };
    Err(StopError::TaskkillFailed(detail))
}

#[cfg(not(any(unix, windows)))]
pub fn terminate(_pid: u32, _force: bool) -> Result<(), StopError> {
    Err(StopError::Unsupported)
}

/// Poll until the listener is gone or attempts run out. Returns true when
/// it released.
pub fn wait_released(
    mut still_listening: impl FnMut() -> bool,
    attempts: u32,
    interval: Duration,
) -> bool {
    for _ in 0..attempts {
        if !still_listening() {
            return true;
        }
        std::thread::sleep(interval);
    }
    !still_listening()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    #[cfg(any(unix, windows))]
    use std::process::{Child, Command};

    fn test_launch(argv: &[&str]) -> LaunchInfo {
        LaunchInfo::from_parts(
            Some(std::env::current_exe().expect("current executable")),
            argv.iter().map(OsString::from).collect(),
            Some(std::env::current_dir().expect("current directory")),
        )
        .expect("complete launch info")
    }

    #[cfg(unix)]
    fn short_launch() -> LaunchInfo {
        LaunchInfo::from_parts(
            Some("/bin/sh".into()),
            ["sh", "-c", "exit 0"].map(OsString::from).to_vec(),
            Some(std::env::current_dir().expect("current directory")),
        )
        .expect("complete shell launch")
    }

    #[cfg(windows)]
    fn short_launch() -> LaunchInfo {
        let executable = std::env::var_os("COMSPEC")
            .map(Into::into)
            .expect("COMSPEC should point to cmd.exe");
        LaunchInfo::from_parts(
            Some(executable),
            ["cmd.exe", "/C", "exit 0"].map(OsString::from).to_vec(),
            Some(std::env::current_dir().expect("current directory")),
        )
        .expect("complete cmd launch")
    }

    #[test]
    fn replacement_command_preserves_argument_boundaries() {
        let launch = test_launch(&["portdoc-test", "value with spaces", "; touch nope"]);
        let command = replacement_command(&launch);
        assert_eq!(command.get_program(), launch.executable.as_os_str());
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            launch
                .arguments()
                .iter()
                .map(OsString::as_os_str)
                .collect::<Vec<_>>()
        );
        assert_eq!(command.get_current_dir(), Some(launch.cwd.as_path()));
    }

    #[test]
    #[cfg(any(unix, windows))]
    fn replacement_is_spawned_and_handed_to_reaper() {
        let pid = spawn_replacement(&short_launch()).expect("replacement should spawn");
        assert!(pid > 0);
    }

    #[test]
    fn replacement_classification_distinguishes_matching_unrelated_and_absent() {
        let expected = test_launch(&["server", "--port", "3000"]);
        let normalized_argv0 = test_launch(&["/canonical/server", "--port", "3000"]);
        let unrelated = test_launch(&["other", "--port", "4000"]);
        assert_eq!(
            classify_replacement(
                &expected,
                [
                    (Some(10), Some(&unrelated)),
                    (Some(11), Some(&normalized_argv0))
                ]
            ),
            ReplacementState::Matching(11)
        );
        assert_eq!(
            classify_replacement(&expected, [(Some(12), Some(&unrelated))]),
            ReplacementState::Unrelated(Some(12))
        );
        assert_eq!(
            classify_replacement(&expected, std::iter::empty()),
            ReplacementState::Absent
        );
        assert_eq!(
            classify_replacement(&expected, [(None, None)]),
            ReplacementState::Unrelated(None)
        );
    }

    /// Bounded reap so a failed signal cannot hang the suite.
    #[cfg(any(unix, windows))]
    fn exits_within(child: &mut Child, tries: u32) -> bool {
        for _ in 0..tries {
            if child.try_wait().expect("try_wait").is_some() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    }

    #[test]
    fn taskkill_arguments_target_only_the_verified_pid() {
        assert_eq!(
            taskkill_args(1234, false),
            ["/PID", "1234"].map(OsString::from)
        );
        assert_eq!(
            taskkill_args(1234, true),
            ["/F", "/PID", "1234"].map(OsString::from)
        );
        assert!(!taskkill_args(1234, true).contains(&OsString::from("/T")));
    }

    #[test]
    fn taskkill_outcomes_distinguish_success_missing_pid_and_command_failure() {
        let success = terminate_windows_with(
            1234,
            false,
            |_| {
                Ok(TaskkillOutcome {
                    success: true,
                    status: Some(0),
                    message: String::new(),
                })
            },
            |_| true,
        );
        assert!(success.is_ok());

        let missing = terminate_windows_with(
            1234,
            false,
            |_| {
                Ok(TaskkillOutcome {
                    success: false,
                    status: Some(128),
                    message: "not found".into(),
                })
            },
            |_| false,
        )
        .expect_err("missing pid should be recognized");
        assert!(matches!(missing, StopError::NoSuchProcess));

        let needs_force = terminate_windows_with(
            1234,
            false,
            |_| {
                Ok(TaskkillOutcome {
                    success: false,
                    status: Some(1),
                    message: "force required".into(),
                })
            },
            |_| true,
        );
        assert!(
            needs_force.is_ok(),
            "the caller should poll and offer force stop"
        );

        let failed = terminate_windows_with(
            1234,
            true,
            |_| {
                Ok(TaskkillOutcome {
                    success: false,
                    status: Some(1),
                    message: "access denied".into(),
                })
            },
            |_| true,
        )
        .expect_err("live process plus command failure should be visible");
        assert!(matches!(failed, StopError::TaskkillFailed(_)));

        let missing_command = terminate_windows_with(
            1234,
            false,
            |_| Err(std::io::Error::from(std::io::ErrorKind::NotFound)),
            |_| true,
        )
        .expect_err("taskkill launch failure should be visible");
        assert!(matches!(missing_command, StopError::Io(_)));
    }

    #[test]
    #[cfg(windows)]
    fn taskkill_normally_stops_a_gui_child() {
        let mut child = Command::new("notepad.exe").spawn().expect("spawn notepad");
        std::thread::sleep(Duration::from_millis(300));
        if let Err(error) = terminate(child.id(), false) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("normal taskkill should stop notepad: {error}");
        }
        let stopped = exits_within(&mut child, 20);
        if !stopped {
            let _ = child.kill();
            let _ = child.wait();
        }
        assert!(stopped, "notepad should stop");
    }

    #[test]
    #[cfg(windows)]
    fn taskkill_force_stops_a_console_child() {
        let mut child = Command::new("cmd.exe")
            .args(["/C", "ping -n 30 127.0.0.1 >NUL"])
            .spawn()
            .expect("spawn console child");
        std::thread::sleep(Duration::from_millis(300));
        if let Err(error) = terminate(child.id(), true) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("forced taskkill should stop console child: {error}");
        }
        let stopped = exits_within(&mut child, 20);
        if !stopped {
            let _ = child.kill();
            let _ = child.wait();
        }
        assert!(stopped, "console child should stop");
    }

    #[test]
    #[cfg(unix)]
    fn sigterm_stops_a_cooperative_child() {
        let mut child = Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn sleep");
        terminate(child.id(), false).expect("terminate should signal");
        assert!(exits_within(&mut child, 20), "child should exit on TERM");
    }

    #[test]
    #[cfg(unix)]
    fn sigkill_stops_a_term_ignoring_child() {
        let mut child = Command::new("sh")
            .args(["-c", r#"trap "" TERM; sleep 30"#])
            .spawn()
            .expect("spawn trap child");
        // let the shell install its trap before signaling
        std::thread::sleep(Duration::from_millis(200));

        terminate(child.id(), false).expect("TERM should deliver");
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            child.try_wait().expect("try_wait").is_none(),
            "child ignores TERM and should still be alive"
        );

        terminate(child.id(), true).expect("KILL should deliver");
        assert!(exits_within(&mut child, 20), "child cannot ignore KILL");
    }

    #[test]
    #[cfg(unix)]
    fn nonexistent_pid_is_no_such_process() {
        // far above any default pid_max, so it cannot exist
        let err = terminate(0x3FF_FFFF, false).expect_err("must fail");
        assert!(matches!(err, StopError::NoSuchProcess));
    }

    #[test]
    #[cfg(not(any(unix, windows)))]
    fn terminate_is_unsupported_on_other_platforms() {
        let err = terminate(1234, false).expect_err("must fail");
        assert!(matches!(err, StopError::Unsupported));
    }

    #[test]
    #[cfg(unix)]
    fn signaling_init_is_not_permitted() {
        // SAFETY-adjacent guard: only meaningful (and only safe) as non-root.
        // SAFETY: geteuid has no preconditions.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let err = terminate(1, false).expect_err("non-root cannot signal init");
        assert!(matches!(err, StopError::NotPermitted));
    }

    #[test]
    fn wait_released_polls_until_released_or_gives_up() {
        let mut calls = 0;
        let released = wait_released(
            || {
                calls += 1;
                calls < 3
            },
            5,
            Duration::from_millis(1),
        );
        assert!(released);
        assert_eq!(calls, 3);

        assert!(
            !wait_released(|| true, 3, Duration::from_millis(1)),
            "never releasing exhausts attempts"
        );
    }
}
