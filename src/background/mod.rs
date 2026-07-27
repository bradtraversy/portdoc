mod command;
mod lifecycle;
mod linux;
mod macos;
mod windows;

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::PathBuf;

use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BackgroundSpec {
    pub executable: PathBuf,
    pub port: u16,
    pub path_env: Option<OsString>,
    pub definition_path: PathBuf,
}

impl BackgroundSpec {
    pub fn new(
        executable: PathBuf,
        port: u16,
        path_env: Option<OsString>,
        definition_path: PathBuf,
    ) -> Result<Self, DefinitionError> {
        if port == 0 {
            return Err(DefinitionError::InvalidPort);
        }
        Ok(Self {
            executable,
            port,
            path_env,
            definition_path,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ManagerState {
    NotConfigured,
    Stopped,
    Active,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Start,
    Stop,
    Status,
    Disable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    NotConfigured,
    Stopped,
    Running,
    Unhealthy,
    Unsupported,
    PortConflict,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BackgroundStatus {
    pub status: Status,
    pub manager_state: ManagerState,
    pub port: Option<u16>,
    pub detail: Option<String>,
}

impl BackgroundStatus {
    pub fn is_running(&self) -> bool {
        self.status == Status::Running
    }
}

impl std::fmt::Display for BackgroundStatus {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let label = match self.status {
            Status::NotConfigured => "not configured",
            Status::Stopped => "stopped",
            Status::Running => "running",
            Status::Unhealthy => "unhealthy",
            Status::Unsupported => "unsupported",
            Status::PortConflict => "port conflict",
        };
        write!(formatter, "PortDoc background service: {label}")?;
        if let Some(port) = self.port {
            write!(formatter, " on http://127.0.0.1:{port}")?;
        }
        if let Some(detail) = &self.detail {
            write!(formatter, "\n{detail}")?;
        }
        Ok(())
    }
}

pub(crate) use lifecycle::run;

#[derive(Debug, Error, PartialEq, Eq)]
pub(crate) enum DefinitionError {
    #[error("background mode requires a fixed non-zero port")]
    InvalidPort,
    #[error("background definition requires {field}")]
    MissingValue { field: &'static str },
    #[error("{field} is not valid Unicode")]
    NonUnicode { field: &'static str },
    #[error("{field} contains a character that cannot be stored safely")]
    InvalidCharacter { field: &'static str },
}

#[derive(Debug, Error)]
pub(crate) enum BackgroundError {
    #[error("background mode is not supported: {0}")]
    Unsupported(String),
    #[error(transparent)]
    Definition(#[from] DefinitionError),
    #[error(transparent)]
    Command(#[from] command::CommandError),
    #[error("{program} exited with {code}: {stderr}")]
    CommandFailed {
        program: String,
        code: String,
        stderr: String,
    },
    #[error("{manager} returned an unexpected status: {status}")]
    UnexpectedStatus {
        manager: &'static str,
        status: String,
    },
    #[error("could not {action} {path}: {source}")]
    File {
        action: &'static str,
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not determine the PortDoc configuration directory")]
    ConfigDirectory,
    #[error("could not determine the current PortDoc executable: {0}")]
    CurrentExecutable(#[source] io::Error),
    #[error("could not save background configuration to {path}: {source}")]
    SaveConfig {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("port {port} is already in use: {detail}")]
    PortConflict { port: u16, detail: String },
    #[error("PortDoc did not become healthy in background mode on port {port} in time")]
    StartTimeout { port: u16 },
    #[error("the PortDoc background service did not stop in time")]
    StopTimeout,
    #[error("the PortDoc background service was not removed in time")]
    DisableTimeout,
}

fn definition_text<'a>(value: &'a OsStr, field: &'static str) -> Result<&'a str, DefinitionError> {
    let value = value
        .to_str()
        .ok_or(DefinitionError::NonUnicode { field })?;
    if value.is_empty() {
        return Err(DefinitionError::MissingValue { field });
    }
    if value.chars().any(invalid_definition_character) {
        return Err(DefinitionError::InvalidCharacter { field });
    }
    Ok(value)
}

#[cfg(any(test, target_os = "linux", target_os = "macos"))]
fn required_path(spec: &BackgroundSpec) -> Result<&str, DefinitionError> {
    let path = spec
        .path_env
        .as_deref()
        .ok_or(DefinitionError::MissingValue { field: "PATH" })?;
    definition_text(path, "PATH")
}

fn invalid_definition_character(character: char) -> bool {
    let code = character as u32;
    character.is_control() || code & 0xffff == 0xfffe || code & 0xffff == 0xffff
}

#[cfg(any(test, target_os = "macos", target_os = "windows"))]
fn xml_escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            _ => escaped.push(character),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_spec_requires_a_fixed_port() {
        let result = BackgroundSpec::new(
            PathBuf::from("/usr/bin/portdoc"),
            0,
            Some(OsString::from("/usr/bin")),
            PathBuf::from("/tmp/portdoc.service"),
        );

        assert_eq!(result, Err(DefinitionError::InvalidPort));
    }

    #[test]
    fn every_renderer_rejects_control_characters() {
        let spec = BackgroundSpec::new(
            PathBuf::from("/opt/port\ndoc"),
            7788,
            Some(OsString::from("/usr/bin")),
            PathBuf::from("/tmp/portdoc"),
        )
        .expect("non-zero port");
        let renderers = [
            linux::render as fn(&BackgroundSpec) -> Result<String, DefinitionError>,
            macos::render,
            windows::render,
        ];

        for render in renderers {
            assert_eq!(
                render(&spec),
                Err(DefinitionError::InvalidCharacter {
                    field: "executable"
                })
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn every_renderer_rejects_non_unicode_paths() {
        use std::os::unix::ffi::OsStringExt;

        let spec = BackgroundSpec::new(
            PathBuf::from(OsString::from_vec(vec![b'/', 0xff])),
            7788,
            Some(OsString::from("/usr/bin")),
            PathBuf::from("/tmp/portdoc"),
        )
        .expect("non-zero port");
        let renderers = [
            linux::render as fn(&BackgroundSpec) -> Result<String, DefinitionError>,
            macos::render,
            windows::render,
        ];

        for render in renderers {
            assert_eq!(
                render(&spec),
                Err(DefinitionError::NonUnicode {
                    field: "executable"
                })
            );
        }
    }
}
