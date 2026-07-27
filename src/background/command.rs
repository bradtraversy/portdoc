use std::ffi::OsString;
use std::io::{self, Read};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use thiserror::Error;

const POLL_INTERVAL: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CommandRequest {
    pub program: OsString,
    pub args: Vec<OsString>,
    pub timeout: Duration,
}

impl CommandRequest {
    pub fn new<I, S>(program: impl Into<OsString>, args: I, timeout: Duration) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        Self {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
            timeout,
        }
    }

    fn program_display(&self) -> String {
        self.program.to_string_lossy().into_owned()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CommandOutput {
    pub success: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

pub(crate) trait CommandRunner {
    fn run(&self, request: &CommandRequest) -> Result<CommandOutput, CommandError>;
}

#[derive(Debug, Default)]
pub(crate) struct SystemCommandRunner;

impl CommandRunner for SystemCommandRunner {
    fn run(&self, request: &CommandRequest) -> Result<CommandOutput, CommandError> {
        let program = request.program_display();
        let mut child = Command::new(&request.program)
            .args(&request.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|source| CommandError::Spawn {
                program: program.clone(),
                source,
            })?;

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| missing_pipe(&mut child, &program, "stdout"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| missing_pipe(&mut child, &program, "stderr"))?;

        let stdout_reader = spawn_reader(stdout, program.clone(), "stdout");
        let stderr_reader = spawn_reader(stderr, program.clone(), "stderr");
        let deadline = Instant::now() + request.timeout;

        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    let stdout = join_reader(stdout_reader, &program, "stdout")?;
                    let stderr = join_reader(stderr_reader, &program, "stderr")?;
                    return Ok(CommandOutput {
                        success: status.success(),
                        code: status.code(),
                        stdout,
                        stderr,
                    });
                }
                Ok(None) if Instant::now() >= deadline => {
                    child.kill().map_err(|source| CommandError::Terminate {
                        program: program.clone(),
                        source,
                    })?;
                    child.wait().map_err(|source| CommandError::Wait {
                        program: program.clone(),
                        source,
                    })?;
                    let stdout = join_reader(stdout_reader, &program, "stdout")?;
                    let stderr = join_reader(stderr_reader, &program, "stderr")?;
                    return Err(CommandError::Timeout {
                        program,
                        timeout: request.timeout,
                        stdout,
                        stderr,
                    });
                }
                Ok(None) => thread::sleep(POLL_INTERVAL),
                Err(source) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(CommandError::Wait { program, source });
                }
            }
        }
    }
}

fn missing_pipe(
    child: &mut std::process::Child,
    program: &str,
    stream: &'static str,
) -> CommandError {
    let _ = child.kill();
    let _ = child.wait();
    CommandError::MissingPipe {
        program: program.to_owned(),
        stream,
    }
}

fn spawn_reader<R>(
    reader: R,
    program: String,
    stream: &'static str,
) -> thread::JoinHandle<Result<String, CommandError>>
where
    R: Read + Send + 'static,
{
    thread::spawn(move || read_stream(reader, program, stream))
}

fn read_stream(
    mut reader: impl Read,
    program: String,
    stream: &'static str,
) -> Result<String, CommandError> {
    let mut bytes = Vec::new();
    reader
        .read_to_end(&mut bytes)
        .map_err(|source| CommandError::Read {
            program,
            stream,
            source,
        })?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn join_reader(
    reader: thread::JoinHandle<Result<String, CommandError>>,
    program: &str,
    stream: &'static str,
) -> Result<String, CommandError> {
    reader.join().map_err(|_| CommandError::ReaderPanicked {
        program: program.to_owned(),
        stream,
    })?
}

#[derive(Debug, Error)]
pub(crate) enum CommandError {
    #[error("could not start {program}: {source}")]
    Spawn {
        program: String,
        #[source]
        source: io::Error,
    },
    #[error("{program} did not expose its {stream} pipe")]
    MissingPipe {
        program: String,
        stream: &'static str,
    },
    #[error("could not read {stream} from {program}: {source}")]
    Read {
        program: String,
        stream: &'static str,
        #[source]
        source: io::Error,
    },
    #[error("could not wait for {program}: {source}")]
    Wait {
        program: String,
        #[source]
        source: io::Error,
    },
    #[error("could not stop timed-out command {program}: {source}")]
    Terminate {
        program: String,
        #[source]
        source: io::Error,
    },
    #[error("{program} exceeded its {timeout:?} deadline")]
    Timeout {
        program: String,
        timeout: Duration,
        stdout: String,
        stderr: String,
    },
    #[error("{stream} reader for {program} panicked")]
    ReaderPanicked {
        program: String,
        stream: &'static str,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    const PRINT_STDOUT: (&str, &[&str]) = ("printf", &["fixture stdout"]);
    #[cfg(windows)]
    const PRINT_STDOUT: (&str, &[&str]) = ("cmd", &["/C", "echo fixture stdout"]);

    #[cfg(unix)]
    const EXIT_NONZERO: (&str, &[&str]) = ("sh", &["-c", "printf 'fixture stderr' >&2; exit 7"]);
    #[cfg(windows)]
    const EXIT_NONZERO: (&str, &[&str]) = ("cmd", &["/C", "echo fixture stderr 1>&2 & exit /b 7"]);

    #[cfg(unix)]
    const HANG: (&str, &[&str]) = ("sleep", &["30"]);
    #[cfg(windows)]
    const HANG: (&str, &[&str]) = ("ping", &["-n", "31", "127.0.0.1"]);

    fn request(program: &str, args: &[&str], timeout: Duration) -> CommandRequest {
        CommandRequest::new(program, args.iter().copied(), timeout)
    }

    #[test]
    fn captures_successful_stdout() {
        let (program, args) = PRINT_STDOUT;
        let output = SystemCommandRunner
            .run(&request(program, args, Duration::from_secs(5)))
            .expect("fixture command runs");

        assert!(output.success);
        assert_eq!(output.code, Some(0));
        assert_eq!(output.stdout.trim(), "fixture stdout");
        assert!(output.stderr.is_empty());
    }

    #[test]
    fn captures_nonzero_exit_and_stderr() {
        let (program, args) = EXIT_NONZERO;
        let output = SystemCommandRunner
            .run(&request(program, args, Duration::from_secs(5)))
            .expect("nonzero exit is command output");

        assert!(!output.success);
        assert_ne!(output.code, Some(0));
        assert!(output.stderr.contains("fixture stderr"));
    }

    #[test]
    fn reports_a_missing_program() {
        let error = SystemCommandRunner
            .run(&request(
                "portdoc-command-that-does-not-exist",
                &[],
                Duration::from_secs(5),
            ))
            .expect_err("missing program must fail");

        assert!(matches!(error, CommandError::Spawn { .. }));
    }

    #[test]
    fn kills_a_command_at_its_deadline() {
        let (program, args) = HANG;
        let started = Instant::now();
        let error = SystemCommandRunner
            .run(&request(program, args, Duration::from_millis(200)))
            .expect_err("long command must time out");

        assert!(matches!(error, CommandError::Timeout { .. }));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    struct FailingReader;

    impl Read for FailingReader {
        fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("fixture read failure"))
        }
    }

    #[test]
    fn reports_stream_read_failures() {
        let error = read_stream(FailingReader, "fixture".into(), "stdout")
            .expect_err("read failure must surface");

        assert!(matches!(
            error,
            CommandError::Read {
                stream: "stdout",
                ..
            }
        ));
    }
}
