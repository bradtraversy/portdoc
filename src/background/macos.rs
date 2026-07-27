#[cfg(any(test, target_os = "macos"))]
use super::{BackgroundSpec, DefinitionError, definition_text, required_path, xml_escape};

#[cfg(any(test, target_os = "macos"))]
const LABEL: &str = "com.traversymedia.portdoc";

#[cfg(any(test, target_os = "macos"))]
pub(crate) fn render(spec: &BackgroundSpec) -> Result<String, DefinitionError> {
    let executable = xml_escape(definition_text(spec.executable.as_os_str(), "executable")?);
    let path = xml_escape(required_path(spec)?);
    let port = spec.port;

    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{executable}</string>
    <string>serve</string>
    <string>--port</string>
    <string>{port}</string>
    <string>--no-open</string>
  </array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>PATH</key>
    <string>{path}</string>
  </dict>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <dict>
    <key>SuccessfulExit</key>
    <false/>
  </dict>
  <key>ThrottleInterval</key>
  <integer>10</integer>
</dict>
</plist>
"#
    ))
}

#[cfg(any(target_os = "macos", all(test, unix)))]
pub(super) mod management {
    use std::ffi::OsString;
    use std::path::PathBuf;
    use std::time::Duration;

    use super::super::command::{CommandOutput, CommandRequest, CommandRunner};
    use super::super::{BackgroundError, ManagerState};
    use super::LABEL;
    use crate::atomic_file;

    pub(crate) struct Manager<'a> {
        runner: &'a dyn CommandRunner,
        definition_path: PathBuf,
        domain: OsString,
        service_target: OsString,
        timeout: Duration,
    }

    impl<'a> Manager<'a> {
        #[cfg(target_os = "macos")]
        pub fn current(
            runner: &'a dyn CommandRunner,
            definition_path: PathBuf,
            timeout: Duration,
        ) -> Self {
            let uid = unsafe { libc::geteuid() };
            Self::new(runner, definition_path, uid, timeout)
        }

        fn new(
            runner: &'a dyn CommandRunner,
            definition_path: PathBuf,
            uid: u32,
            timeout: Duration,
        ) -> Self {
            Self {
                runner,
                definition_path,
                domain: format!("gui/{uid}").into(),
                service_target: format!("gui/{uid}/{LABEL}").into(),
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
                "bootstrap".into(),
                self.domain.clone(),
                self.definition_path.as_os_str().to_owned(),
            ])?;
            Ok(())
        }

        pub fn start(&self) -> Result<(), BackgroundError> {
            self.run_checked(self.service_args("kickstart"))?;
            Ok(())
        }

        pub fn state(&self) -> Result<ManagerState, BackgroundError> {
            if !self.definition_path.is_file() {
                return Ok(ManagerState::NotConfigured);
            }
            let output = self.run(self.service_args("print"))?;
            if !output.success {
                return Ok(ManagerState::Stopped);
            }
            match printed_state(&output.stdout) {
                Some("running" | "spawn scheduled") => Ok(ManagerState::Active),
                Some("waiting" | "exited" | "stopped") | None => Ok(ManagerState::Active),
                Some(status) => Err(BackgroundError::UnexpectedStatus {
                    manager: "launchd",
                    status: status.to_owned(),
                }),
            }
        }

        pub fn stop(&self) -> Result<(), BackgroundError> {
            let args = self.service_args("bootout");
            let output = self.run(args.clone())?;
            if output.success || self.state()? == ManagerState::Stopped {
                Ok(())
            } else {
                Err(command_failure(&args, output))
            }
        }

        pub fn disable(&self) -> Result<(), BackgroundError> {
            atomic_file::remove(&self.definition_path).map_err(|source| BackgroundError::File {
                action: "remove definition",
                path: self.definition_path.clone(),
                source,
            })
        }

        fn service_args(&self, command: &str) -> Vec<OsString> {
            vec![command.into(), self.service_target.clone()]
        }

        fn run(&self, args: Vec<OsString>) -> Result<CommandOutput, BackgroundError> {
            let request = CommandRequest::new("launchctl", args, self.timeout);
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

    fn printed_state(output: &str) -> Option<&str> {
        output
            .lines()
            .map(str::trim)
            .find_map(|line| line.strip_prefix("state = "))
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
            program: format!("launchctl {args}"),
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

        const UID: u32 = 501;
        const DOMAIN: &str = "gui/501";
        const TARGET: &str = "gui/501/com.traversymedia.portdoc";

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
            std::env::temp_dir().join(format!("portdoc-launchd-test-{tag}-{}", std::process::id()))
        }

        fn manager<'a>(runner: &'a FakeRunner, path: PathBuf) -> Manager<'a> {
            Manager::new(runner, path, UID, Duration::from_secs(2))
        }

        fn request(args: Vec<OsString>) -> CommandRequest {
            CommandRequest::new("launchctl", args, Duration::from_secs(2))
        }

        fn spec(path: PathBuf) -> BackgroundSpec {
            BackgroundSpec::new(
                PathBuf::from("/Applications/PortDoc/portdoc"),
                7788,
                Some(OsString::from("/usr/local/bin:/usr/bin:/bin")),
                path,
            )
            .expect("valid spec")
        }

        #[test]
        fn install_atomically_replaces_the_plist_and_bootstraps_the_gui_domain() {
            let base = temp_base("install");
            let path = base
                .join("Launch Agents")
                .join("com.traversymedia.portdoc.plist");
            fs::create_dir_all(path.parent().expect("definition parent"))
                .expect("create test directory");
            fs::write(&path, "old plist").expect("write old plist");
            let definition = render(&spec(path.clone())).expect("render plist");
            let runner = FakeRunner::default();
            let manager = manager(&runner, path.clone());

            manager.install(&definition).expect("install agent");

            assert_eq!(fs::read_to_string(&path).expect("read plist"), definition);
            assert_eq!(
                runner.calls(),
                vec![request(vec![
                    "bootstrap".into(),
                    DOMAIN.into(),
                    path.as_os_str().to_owned(),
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
        fn stop_keeps_the_plist_while_disable_removes_it() {
            let base = temp_base("lifecycle");
            let path = base.join("com.traversymedia.portdoc.plist");
            fs::create_dir_all(&base).expect("create test directory");
            fs::write(&path, "plist").expect("write plist");
            let runner = FakeRunner::default();
            let manager = manager(&runner, path.clone());

            manager.start().expect("start agent");
            manager.stop().expect("stop agent");
            assert!(path.exists(), "stop must preserve sign-in startup");
            manager.disable().expect("disable agent");

            assert!(!path.exists(), "disable must remove the plist");
            assert_eq!(
                runner.calls(),
                vec![
                    request(vec!["kickstart".into(), TARGET.into()]),
                    request(vec!["bootout".into(), TARGET.into()]),
                ]
            );
            fs::remove_dir_all(base).expect("clean test directory");
        }

        #[test]
        fn status_maps_registered_and_unregistered_agents() {
            let base = temp_base("status");
            let path = base.join("com.traversymedia.portdoc.plist");
            fs::create_dir_all(&base).expect("create test directory");
            fs::write(&path, "plist").expect("write plist");
            let runner = FakeRunner::with_outputs(vec![
                Ok(output(true, Some(0), "state = running\n", "")),
                Ok(output(true, Some(0), "state = exited\n", "")),
                Ok(output(false, Some(113), "", "Could not find service")),
            ]);
            let manager = manager(&runner, path.clone());

            assert_eq!(
                manager.state().expect("running state"),
                ManagerState::Active
            );
            assert_eq!(manager.state().expect("exited state"), ManagerState::Active);
            assert_eq!(
                manager.state().expect("unregistered state"),
                ManagerState::Stopped
            );

            fs::remove_file(&path).expect("remove plist");
            assert_eq!(
                manager.state().expect("missing state"),
                ManagerState::NotConfigured
            );
            assert_eq!(
                runner.calls(),
                vec![
                    request(vec!["print".into(), TARGET.into()]),
                    request(vec!["print".into(), TARGET.into()]),
                    request(vec!["print".into(), TARGET.into()]),
                ]
            );
            fs::remove_dir_all(base).expect("clean test directory");
        }

        #[test]
        fn bootstrap_failure_surfaces_stderr_and_keeps_the_definition() {
            let base = temp_base("failure");
            let path = base.join("com.traversymedia.portdoc.plist");
            let runner =
                FakeRunner::with_outputs(vec![Ok(output(false, Some(5), "", "Bootstrap failed"))]);
            let manager = manager(&runner, path.clone());

            let error = manager.install("<plist/>").expect_err("install must fail");

            assert!(matches!(
                error,
                BackgroundError::CommandFailed {
                    code,
                    stderr,
                    ..
                } if code == "5" && stderr == "Bootstrap failed"
            ));
            assert_eq!(
                fs::read_to_string(&path).expect("definition remains"),
                "<plist/>"
            );
            assert_eq!(
                runner.calls(),
                vec![request(vec![
                    "bootstrap".into(),
                    DOMAIN.into(),
                    path.as_os_str().to_owned(),
                ])]
            );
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
            PathBuf::from("/Users/dev/Library/LaunchAgents/com.traversymedia.portdoc.plist"),
        )
        .expect("non-zero port")
    }

    #[test]
    fn renders_tokenized_arguments_and_escaped_xml() {
        let plist = render(&spec(
            r#"/Applications/Port & "Doc" <β>/portdoc"#,
            Some(r#"/opt/A&B:/Users/"Dev" <tools>/bin"#),
        ))
        .expect("plist renders");

        assert!(plist.contains(
            "<string>/Applications/Port &amp; &quot;Doc&quot; &lt;β&gt;/portdoc</string>"
        ));
        assert!(
            plist
                .contains("<string>/opt/A&amp;B:/Users/&quot;Dev&quot; &lt;tools&gt;/bin</string>")
        );
        assert!(plist.contains("<string>serve</string>"));
        assert!(plist.contains("<string>7799</string>"));
        assert!(plist.contains("<key>RunAtLoad</key>"));
        assert!(plist.contains("<key>SuccessfulExit</key>"));
        assert!(!plist.contains("/bin/sh"));
    }

    #[test]
    fn rejects_a_missing_or_empty_path() {
        assert_eq!(
            render(&spec("/Applications/PortDoc/portdoc", None)),
            Err(DefinitionError::MissingValue { field: "PATH" })
        );
        assert_eq!(
            render(&spec("/Applications/PortDoc/portdoc", Some(""))),
            Err(DefinitionError::MissingValue { field: "PATH" })
        );
    }
}
