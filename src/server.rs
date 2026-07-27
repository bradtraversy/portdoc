use std::io;
use std::net::SocketAddr;

use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum RunMode {
    Foreground,
    Background,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Options {
    pub port: u16,
    pub open_browser: bool,
}

#[derive(Debug, Error)]
pub(crate) enum ServerError {
    #[error("failed to bind {addr}: {source}")]
    Bind {
        addr: SocketAddr,
        #[source]
        source: io::Error,
    },
    #[error("server error: {0}")]
    Serve(#[source] io::Error),
}

pub(crate) async fn run(app: Router, options: Options) -> Result<(), ServerError> {
    let addr = SocketAddr::from(([127, 0, 0, 1], options.port));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|source| ServerError::Bind { addr, source })?;

    let url = format!("http://{addr}");
    println!("PortDoc listening on {url}");

    if options.open_browser
        && let Err(err) = open::that_detached(&url)
    {
        eprintln!("warning: could not open browser: {err}");
    }

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .map_err(ServerError::Serve)
}

#[derive(Debug, Serialize)]
pub(crate) struct HealthResponse {
    status: &'static str,
    version: &'static str,
    pid: u32,
    run_mode: RunMode,
}

pub(crate) async fn health(run_mode: RunMode) -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
        pid: std::process::id(),
        run_mode,
    })
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut terminate) => {
                tokio::select! {
                    _ = wait_for_ctrl_c() => {}
                    _ = terminate.recv() => {}
                }
            }
            Err(err) => {
                eprintln!("warning: could not install termination handler: {err}");
                wait_for_ctrl_c().await;
            }
        }
    }

    #[cfg(not(unix))]
    wait_for_ctrl_c().await;
}

async fn wait_for_ctrl_c() {
    if let Err(err) = tokio::signal::ctrl_c().await {
        eprintln!("warning: could not install Ctrl+C handler: {err}");
        std::future::pending::<()>().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn health_reports_process_and_foreground_mode() {
        let Json(response) = health(RunMode::Foreground).await;
        let value = serde_json::to_value(response).expect("serialize health");

        assert_eq!(value["status"], "ok");
        assert_eq!(value["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(value["pid"], std::process::id());
        assert_eq!(value["run_mode"], "foreground");
    }

    #[tokio::test]
    async fn health_serializes_background_mode() {
        let Json(response) = health(RunMode::Background).await;
        let value = serde_json::to_value(response).expect("serialize health");

        assert_eq!(value["run_mode"], "background");
    }
}
