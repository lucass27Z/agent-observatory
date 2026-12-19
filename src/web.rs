use std::{convert::Infallible, sync::Arc};

use axum::{
    extract::State,
    http::StatusCode,
    response::{
        sse::{Event as SseEvent, KeepAlive, Sse},
        Html,
    },
    routing::get,
    Json, Router,
};
use futures_util::Stream;
use serde::Serialize;
use tokio::{
    process::Command,
    sync::broadcast,
    time::{timeout, Duration},
};

use crate::domain::{ActivityEvent, AppState, UsageStats};

const MAX_DIFF_BYTES: usize = 100_000;

pub(crate) fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/api/events", get(list_events))
        .route("/api/stats", get(get_stats))
        .route("/api/status", get(get_status))
        .route("/api/diff", get(get_diff))
        .route("/api/stream", get(event_stream))
        .with_state(state)
}

async fn index() -> Html<&'static str> {
    Html(include_str!("../static/index.html"))
}

async fn list_events(State(state): State<Arc<AppState>>) -> Json<Vec<ActivityEvent>> {
    Json(state.events.lock().await.iter().cloned().collect())
}

async fn get_stats(State(state): State<Arc<AppState>>) -> Json<UsageStats> {
    Json(state.stats.lock().await.clone())
}

#[derive(Serialize)]
struct Status {
    telemetry_seen: bool,
    workspace: String,
}

async fn get_status(State(state): State<Arc<AppState>>) -> Json<Status> {
    Json(Status {
        telemetry_seen: state
            .telemetry_seen
            .load(std::sync::atomic::Ordering::Relaxed),
        workspace: state.workspace.display().to_string(),
    })
}

#[derive(Serialize)]
struct DiffResponse {
    diff: String,
    truncated: bool,
}

async fn get_diff(
    State(state): State<Arc<AppState>>,
) -> Result<Json<DiffResponse>, (StatusCode, String)> {
    let output = timeout(
        Duration::from_secs(3),
        Command::new("git")
            .args([
                "diff",
                "--no-ext-diff",
                "--no-color",
                "--unified=3",
                "HEAD",
                "--",
            ])
            .current_dir(&state.workspace)
            .output(),
    )
    .await
    .map_err(|_| (StatusCode::GATEWAY_TIMEOUT, "git diff timed out".to_owned()))?
    .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err((
            StatusCode::BAD_REQUEST,
            if message.is_empty() {
                "git diff failed".into()
            } else {
                message
            },
        ));
    }
    let truncated = output.stdout.len() > MAX_DIFF_BYTES;
    Ok(Json(DiffResponse {
        diff: String::from_utf8_lossy(&output.stdout[..output.stdout.len().min(MAX_DIFF_BYTES)])
            .into_owned(),
        truncated,
    }))
}

async fn event_stream(
    State(state): State<Arc<AppState>>,
) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>> {
    let mut rx = state.tx.subscribe();
    let stream = async_stream::stream! {
        loop {
            match rx.recv().await {
                Ok(event) => match serde_json::to_string(&event) {
                    Ok(json) => yield Ok(SseEvent::default().data(json)),
                    Err(error) => eprintln!("failed to serialize dashboard event: {error}"),
                },
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    yield Ok(SseEvent::default().event("refresh").data(
                        format!("missed {skipped} events; refresh event list")
                    ));
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    };
    Sse::new(stream).keep_alive(KeepAlive::default())
}
