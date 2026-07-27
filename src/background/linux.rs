#[cfg(any(test, target_os = "linux"))]
use super::{BackgroundSpec, DefinitionError, definition_text, required_path};

#[cfg(any(test, target_os = "linux"))]
pub(crate) fn render(spec: &BackgroundSpec) -> Result<String, DefinitionError> {
    let executable = definition_text(spec.executable.as_os_str(), "executable")?;
    let path = required_path(spec)?;
    let executable = quote(executable, true);
    let environment = quote(&format!("PATH={path}"), false);
    let port = spec.port;

    Ok(format!(
        r#"[Unit]
Description=PortDoc local dev server control panel

[Service]
Type=exec
ExecStart={executable} serve --port {port} --no-open
Environment={environment}
Restart=on-failure
RestartSec=5s

[Install]
WantedBy=default.target
"#
    ))
}

#[cfg(any(test, target_os = "linux"))]
fn quote(value: &str, escape_dollars: bool) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    for character in value.chars() {
        match character {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            '%' => quoted.push_str("%%"),
            '$' if escape_dollars => quoted.push_str("$$"),
            _ => quoted.push(character),
        }
    }
    quoted.push('"');
    quoted
}

#[cfg(target_os = "linux")]
pub(super) mod management {
    use std::path::PathBuf;
    use std::time::Duration;

    use super::super::command::{CommandOutput, CommandRequest, CommandRunner};
    use super::super::{BackgroundError, ManagerState};
    use crate::atomic_file;

    const UNIT_NAME: &str = "portdoc.service";

    pub(crate) struct Manager<'a> {
        runner: &'a dyn CommandRunner,
        definition_path: PathBuf,
        timeout: Duration,
    }

    impl<'a> Manager<'a> {
        pub fn new(
            runner: &'a dyn CommandRunner,
            definition_path: PathBuf,
            timeout: Duration,
        ) -> Self {
            Self {
                runner,
                definition_path,
                timeout,
            }
        }

        pub fn install(&self, definition: &str) -> Result<(), BackgroundError> {
            atomic_file::replace(&self.definition_path, definition.as_bytes()).map_err(
                |source| BackgroundError::File {
                    action: "write definition",
                    path: self.definition_path.clone(),
                    source,
                },
            )?;
            self.run_checked(&["daemon-reload"])?;
            self.run_checked(&["enable", UNIT_NAME])?;
            Ok(())
        }

        pub fn start(&self) -> Result<(), BackgroundError> {
            self.run_checked(&["start", UNIT_NAME])?;
            Ok(())
        }

        pub fn state(&self) -> Result<ManagerState, BackgroundError> {
            if !self.definition_path.is_file() {
                return Ok(ManagerState::NotConfigured);
            }
            let output = self.run(&["is-active", UNIT_NAME])?;
            match output.stdout.trim() {
                "active" | "activating" | "reloading" | "refreshing" => Ok(ManagerState::Active),
                "inactive" | "deactivating" => Ok(ManagerState::Stopped),
                "failed" | "maintenance" => Ok(ManagerState::Failed),
                "unknown" => Ok(ManagerState::NotConfigured),
                status if output.success => Err(BackgroundError::UnexpectedStatus {
                    manager: "systemd",
                    status: status.to_owned(),
                }),
                _ => Err(command_failure(&["is-active", UNIT_NAME], output)),
            }
        }

        pub fn stop(&self) -> Result<(), BackgroundError> {
            self.run_checked(&["stop", UNIT_NAME])?;
            Ok(())
        }

        pub fn disable(&self) -> Result<(), BackgroundError> {
            self.run_checked(&["disable", UNIT_NAME])?;
            atomic_file::remove(&self.definition_path).map_err(|source| BackgroundError::File {
                action: "remove definition",
                path: self.definition_path.clone(),
                source,
            })?;
            self.run_checked(&["daemon-reload"])?;
            Ok(())
        }

        fn run(&self, args: &[&str]) -> Result<CommandOutput, BackgroundError> {
            let request = CommandRequest::new(
                "systemctl",
                std::iter::once("--user").chain(args.iter().copied()),
                self.timeout,
            );
            Ok(self.runner.run(&request)?)
        }

        fn run_checked(&self, args: &[&str]) -> Result<CommandOutput, BackgroundError> {
            let output = self.run(args)?;
            if output.success {
                Ok(output)
            } else {
                Err(command_failure(args, output))
            }
        }
    }

    fn command_failure(args: &[&str], output: CommandOutput) -> BackgroundError {
        let detail = if output.stderr.trim().is_empty() {
            output.stdout.trim()
        } else {
            output.stderr.trim()
        };
        BackgroundError::CommandFailed {
            program: format!("systemctl --user {}", args.join(" ")),
            code: output
                .code
                .map(|code| code.to_string())
                .unwrap_or_else(|| "signal".into()),
            stderr: if detail.is_empty() {
                "no error output".into()
            } else {
                detail.to_owned()
            },
        }
    }

    #[cfg(test)]
    mod tests {
        use std::collections::VecDeque;
        use std::ffi::OsString;
        use std::fs;
        use std::path::PathBuf;
        use std::sync::Mutex;

        use super::super::super::BackgroundSpec;
        use super::super::super::command::CommandError;
        use super::super::render;
        use super::*;

        #[derive(Default)]
        struct FakeRunner {
            calls: Mutex<Vec<CommandRequest>>,
            outputs: Mutex<VecDeque<Result<CommandOutput, CommandError>>>,
        }

        impl FakeRunner {
            fn with_outputs(outputs: Vec<Result<CommandOutput, CommandError>>) -> Self {
                Self {
                    calls: Mutex::new(Vec::new()),
                    outputs: Mutex::new(outputs.into()),
                }
            }

            fn calls(&self) -> Vec<CommandRequest> {
                self.calls.lock().expect("calls lock").clone()
            }
        }

        impl CommandRunner for FakeRunner {
            fn run(&self, request: &CommandRequest) -> Result<CommandOutput, CommandError> {
                self.calls.lock().expect("calls lock").push(request.clone());
                self.outputs
                    .lock()
                    .expect("outputs lock")
                    .pop_front()
                    .unwrap_or_else(|| Ok(output(true, Some(0), "", "")))
            }
        }

        fn output(success: bool, code: Option<i32>, stdout: &str, stderr: &str) -> CommandOutput {
            CommandOutput {
                success,
                code,
                stdout: stdout.into(),
                stderr: stderr.into(),
            }
        }

        fn temp_base(tag: &str) -> PathBuf {
            std::env::temp_dir().join(format!("portdoc-systemd-test-{tag}-{}", std::process::id()))
        }

        fn request(args: &[&str]) -> CommandRequest {
            CommandRequest::new(
                "systemctl",
                std::iter::once("--user").chain(args.iter().copied()),
                Duration::from_secs(2),
            )
        }

        fn spec(path: PathBuf) -> BackgroundSpec {
            BackgroundSpec::new(
                PathBuf::from("/home/dev/.cargo/bin/portdoc"),
                7788,
                Some(OsString::from("/usr/local/bin:/usr/bin:/bin")),
                path,
            )
            .expect("valid spec")
        }

        #[test]
        fn install_atomically_replaces_the_unit_then_enables_it() {
            let base = temp_base("install");
            let path = base.join("portdoc.service");
            fs::create_dir_all(&base).expect("create test directory");
            fs::write(&path, "old unit").expect("write old unit");
            let spec = spec(path.clone());
            let definition = render(&spec).expect("render unit");
            let runner = FakeRunner::default();
            let manager = Manager::new(&runner, path.clone(), Duration::from_secs(2));

            manager.install(&definition).expect("install unit");

            assert_eq!(fs::read_to_string(&path).expect("read unit"), definition);
            assert_eq!(
                runner.calls(),
                vec![request(&["daemon-reload"]), request(&["enable", UNIT_NAME])]
            );
            assert_eq!(fs::read_dir(&base).expect("read directory").count(), 1);
            fs::remove_dir_all(base).expect("clean test directory");
        }

        #[test]
        fn stop_and_disable_remain_separate_operations() {
            let base = temp_base("lifecycle");
            let path = base.join("portdoc.service");
            fs::create_dir_all(&base).expect("create test directory");
            fs::write(&path, "unit").expect("write unit");
            let runner = FakeRunner::default();
            let manager = Manager::new(&runner, path.clone(), Duration::from_secs(2));

            manager.start().expect("start unit");
            manager.stop().expect("stop unit");
            assert!(path.exists(), "stop must keep sign-in startup configured");
            manager.disable().expect("disable unit");

            assert!(!path.exists(), "disable must remove the unit");
            assert_eq!(
                runner.calls(),
                vec![
                    request(&["start", UNIT_NAME]),
                    request(&["stop", UNIT_NAME]),
                    request(&["disable", UNIT_NAME]),
                    request(&["daemon-reload"]),
                ]
            );
            fs::remove_dir_all(base).expect("clean test directory");
        }

        #[test]
        fn status_maps_stable_systemd_states() {
            let base = temp_base("status");
            let path = base.join("portdoc.service");
            fs::create_dir_all(&base).expect("create test directory");
            fs::write(&path, "unit").expect("write unit");
            let runner = FakeRunner::with_outputs(vec![
                Ok(output(true, Some(0), "active\n", "")),
                Ok(output(false, Some(3), "inactive\n", "")),
                Ok(output(false, Some(3), "failed\n", "")),
            ]);
            let manager = Manager::new(&runner, path.clone(), Duration::from_secs(2));

            assert_eq!(manager.state().expect("active state"), ManagerState::Active);
            assert_eq!(
                manager.state().expect("stopped state"),
                ManagerState::Stopped
            );
            assert_eq!(manager.state().expect("failed state"), ManagerState::Failed);

            fs::remove_file(&path).expect("remove unit");
            assert_eq!(
                manager.state().expect("missing state"),
                ManagerState::NotConfigured
            );
            assert_eq!(
                runner.calls(),
                vec![
                    request(&["is-active", UNIT_NAME]),
                    request(&["is-active", UNIT_NAME]),
                    request(&["is-active", UNIT_NAME]),
                ]
            );
            fs::remove_dir_all(base).expect("clean test directory");
        }

        #[test]
        fn command_failure_stops_the_sequence_and_preserves_the_definition() {
            let base = temp_base("failure");
            let path = base.join("portdoc.service");
            fs::create_dir_all(&base).expect("create test directory");
            fs::write(&path, "unit").expect("write unit");
            let runner = FakeRunner::with_outputs(vec![Ok(output(
                false,
                Some(1),
                "",
                "Failed to connect to bus",
            ))]);
            let manager = Manager::new(&runner, path.clone(), Duration::from_secs(2));

            let error = manager.disable().expect_err("disable must fail");

            assert!(matches!(
                error,
                BackgroundError::CommandFailed {
                    code,
                    stderr,
                    ..
                } if code == "1" && stderr == "Failed to connect to bus"
            ));
            assert!(path.exists(), "failed disable must preserve the unit");
            assert_eq!(runner.calls(), vec![request(&["disable", UNIT_NAME])]);
            fs::remove_dir_all(base).expect("clean test directory");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::PathBuf;

    use super::*;

    fn spec(executable: &str, path: Option<&str>) -> BackgroundSpec {
        BackgroundSpec::new(
            PathBuf::from(executable),
            7799,
            path.map(OsString::from),
            PathBuf::from("/home/dev/.config/systemd/user/portdoc.service"),
        )
        .expect("non-zero port")
    }

    #[test]
    fn renders_direct_managed_command_and_captured_path() {
        let unit = render(&spec(
            r#"/home/Dev Tools/port"doc%25$\résumé"#,
            Some(r#"/usr/bin:/opt/Dev Tools/%bin\tools"#),
        ))
        .expect("unit renders");

        assert!(unit.contains(
            r#"ExecStart="/home/Dev Tools/port\"doc%%25$$\\résumé" serve --port 7799 --no-open"#
        ));
        assert!(unit.contains(r#"Environment="PATH=/usr/bin:/opt/Dev Tools/%%bin\\tools""#));
        assert!(unit.contains("Restart=on-failure"));
        assert!(unit.contains("WantedBy=default.target"));
        assert!(!unit.contains("/bin/sh"));
    }

    #[test]
    fn rejects_a_missing_or_empty_path() {
        assert_eq!(
            render(&spec("/usr/local/bin/portdoc", None)),
            Err(DefinitionError::MissingValue { field: "PATH" })
        );
        assert_eq!(
            render(&spec("/usr/local/bin/portdoc", Some(""))),
            Err(DefinitionError::MissingValue { field: "PATH" })
        );
    }
}
