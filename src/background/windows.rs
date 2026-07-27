#[cfg(any(test, target_os = "windows"))]
use super::{BackgroundSpec, DefinitionError, definition_text, xml_escape};

#[cfg(any(test, target_os = "windows"))]
pub(crate) fn render(spec: &BackgroundSpec) -> Result<String, DefinitionError> {
    let executable = xml_escape(definition_text(spec.executable.as_os_str(), "executable")?);
    let port = spec.port;

    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<Task version="1.3" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>PortDoc local dev server control panel</Description>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="CurrentUser">
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <RestartOnFailure>
      <Interval>PT1M</Interval>
      <Count>3</Count>
    </RestartOnFailure>
  </Settings>
  <Actions Context="CurrentUser">
    <Exec>
      <Command>{executable}</Command>
      <Arguments>serve --port {port} --no-open</Arguments>
    </Exec>
  </Actions>
</Task>
"#
    ))
}

#[cfg(any(target_os = "windows", test))]
pub(super) mod management {
    use std::ffi::OsString;
    use std::path::PathBuf;
    use std::time::Duration;

    use super::super::command::{CommandOutput, CommandRequest, CommandRunner};
    use super::super::{BackgroundError, ManagerState};
    use crate::atomic_file;

    const TASK_NAME: &str = "PortDoc";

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
            self.run_checked(vec![
                "/Create".into(),
                "/TN".into(),
                TASK_NAME.into(),
                "/XML".into(),
                self.definition_path.as_os_str().to_owned(),
                "/F".into(),
            ])?;
            Ok(())
        }

        pub fn start(&self) -> Result<(), BackgroundError> {
            self.run_checked(task_args("/Run"))?;
            Ok(())
        }

        pub fn state(&self) -> Result<ManagerState, BackgroundError> {
            let output = self.run({
                let mut args = task_args("/Query");
                args.push("/XML".into());
                args
            })?;
            if output.success {
                Ok(ManagerState::Stopped)
            } else {
                Ok(ManagerState::NotConfigured)
            }
        }

        pub fn stop(&self) -> Result<(), BackgroundError> {
            self.run_checked(task_args("/End"))?;
            Ok(())
        }

        pub fn disable(&self) -> Result<(), BackgroundError> {
            let mut args = task_args("/Delete");
            args.push("/F".into());
            self.run_checked(args)?;
            atomic_file::remove(&self.definition_path).map_err(|source| BackgroundError::File {
                action: "remove definition",
                path: self.definition_path.clone(),
                source,
            })
        }

        fn run(&self, args: Vec<OsString>) -> Result<CommandOutput, BackgroundError> {
            let request = CommandRequest::new("schtasks", args, self.timeout);
            Ok(self.runner.run(&request)?)
        }

        fn run_checked(&self, args: Vec<OsString>) -> Result<CommandOutput, BackgroundError> {
            let output = self.run(args.clone())?;
            if output.success {
                Ok(output)
            } else {
                Err(command_failure(&args, output))
            }
        }
    }

    fn task_args(command: &str) -> Vec<OsString> {
        vec![command.into(), "/TN".into(), TASK_NAME.into()]
    }

    fn command_failure(args: &[OsString], output: CommandOutput) -> BackgroundError {
        let detail = if output.stderr.trim().is_empty() {
            output.stdout.trim()
        } else {
            output.stderr.trim()
        };
        let args = args
            .iter()
            .map(|arg| arg.to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ");
        BackgroundError::CommandFailed {
            program: format!("schtasks {args}"),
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

        use super::super::super::command::CommandError;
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
            std::env::temp_dir().join(format!(
                "portdoc-schtasks-test-{tag}-{}",
                std::process::id()
            ))
        }

        fn manager<'a>(runner: &'a FakeRunner, path: PathBuf) -> Manager<'a> {
            Manager::new(runner, path, Duration::from_secs(2))
        }

        fn request(args: Vec<OsString>) -> CommandRequest {
            CommandRequest::new("schtasks", args, Duration::from_secs(2))
        }

        #[test]
        fn install_atomically_replaces_xml_and_registers_only_portdoc() {
            let base = temp_base("install");
            let path = base.join("Task Files").join("PortDoc.xml");
            fs::create_dir_all(path.parent().expect("definition parent"))
                .expect("create test directory");
            fs::write(&path, "old task").expect("write old task");
            let runner = FakeRunner::default();
            let manager = manager(&runner, path.clone());

            manager.install("<Task/>").expect("install task");

            assert_eq!(fs::read_to_string(&path).expect("read task"), "<Task/>");
            assert_eq!(
                runner.calls(),
                vec![request(vec![
                    "/Create".into(),
                    "/TN".into(),
                    TASK_NAME.into(),
                    "/XML".into(),
                    path.as_os_str().to_owned(),
                    "/F".into(),
                ])]
            );
            assert_eq!(
                fs::read_dir(path.parent().expect("definition parent"))
                    .expect("read directory")
                    .count(),
                1
            );
            fs::remove_dir_all(base).expect("clean test directory");
        }

        #[test]
        fn stop_keeps_the_xml_while_disable_deletes_only_portdoc() {
            let base = temp_base("lifecycle");
            let path = base.join("PortDoc.xml");
            fs::create_dir_all(&base).expect("create test directory");
            fs::write(&path, "task").expect("write task");
            let runner = FakeRunner::default();
            let manager = manager(&runner, path.clone());

            manager.start().expect("start task");
            manager.stop().expect("stop task");
            assert!(path.exists(), "stop must preserve sign-in startup");
            manager.disable().expect("disable task");

            assert!(!path.exists(), "disable must remove the task XML");
            assert_eq!(
                runner.calls(),
                vec![
                    request(vec!["/Run".into(), "/TN".into(), TASK_NAME.into()]),
                    request(vec!["/End".into(), "/TN".into(), TASK_NAME.into()]),
                    request(vec![
                        "/Delete".into(),
                        "/TN".into(),
                        TASK_NAME.into(),
                        "/F".into(),
                    ]),
                ]
            );
            fs::remove_dir_all(base).expect("clean test directory");
        }

        #[test]
        fn status_uses_query_exit_status_without_parsing_localized_output() {
            let runner = FakeRunner::with_outputs(vec![
                Ok(output(true, Some(0), "localized task XML", "")),
                Ok(output(false, Some(1), "", "localized not found")),
            ]);
            let manager = manager(&runner, temp_base("status").join("PortDoc.xml"));

            assert_eq!(
                manager.state().expect("registered state"),
                ManagerState::Stopped
            );
            assert_eq!(
                manager.state().expect("missing state"),
                ManagerState::NotConfigured
            );
            assert_eq!(
                runner.calls(),
                vec![
                    request(vec![
                        "/Query".into(),
                        "/TN".into(),
                        TASK_NAME.into(),
                        "/XML".into(),
                    ]),
                    request(vec![
                        "/Query".into(),
                        "/TN".into(),
                        TASK_NAME.into(),
                        "/XML".into(),
                    ]),
                ]
            );
        }

        #[test]
        fn failed_delete_preserves_the_definition_and_surfaces_stderr() {
            let base = temp_base("failure");
            let path = base.join("PortDoc.xml");
            fs::create_dir_all(&base).expect("create test directory");
            fs::write(&path, "task").expect("write task");
            let runner =
                FakeRunner::with_outputs(vec![Ok(output(false, Some(1), "", "Access denied"))]);
            let manager = manager(&runner, path.clone());

            let error = manager.disable().expect_err("disable must fail");

            assert!(matches!(
                error,
                BackgroundError::CommandFailed {
                    code,
                    stderr,
                    ..
                } if code == "1" && stderr == "Access denied"
            ));
            assert!(path.exists(), "failed disable must preserve the XML");
            assert_eq!(
                runner.calls(),
                vec![request(vec![
                    "/Delete".into(),
                    "/TN".into(),
                    TASK_NAME.into(),
                    "/F".into(),
                ])]
            );
            fs::remove_dir_all(base).expect("clean test directory");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn spec(executable: &str) -> BackgroundSpec {
        BackgroundSpec::new(
            PathBuf::from(executable),
            7799,
            None,
            PathBuf::from(r"C:\Users\Dev\AppData\Local\PortDoc\task.xml"),
        )
        .expect("non-zero port")
    }

    #[test]
    fn renders_a_limited_current_user_task_without_a_shell() {
        let task = render(&spec(r#"C:\Program Files\PortDoc & Tools\port"doc-β.exe"#))
            .expect("task renders");

        assert!(task.contains(
            r#"<Command>C:\Program Files\PortDoc &amp; Tools\port&quot;doc-β.exe</Command>"#
        ));
        assert!(task.contains("<Arguments>serve --port 7799 --no-open</Arguments>"));
        assert!(task.contains("<LogonType>InteractiveToken</LogonType>"));
        assert!(task.contains("<RunLevel>LeastPrivilege</RunLevel>"));
        assert!(task.contains("<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>"));
        assert!(task.contains("<Interval>PT1M</Interval>"));
        assert!(!task.contains("Environment"));
        assert!(!task.contains("cmd.exe"));
        assert!(!task.contains("powershell"));
    }

    #[test]
    fn does_not_require_a_path_environment() {
        assert!(render(&spec(r"C:\PortDoc\portdoc.exe")).is_ok());
    }
}
