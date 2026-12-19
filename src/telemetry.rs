use std::{path::PathBuf, sync::Arc};

use serde_json::Value;
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt},
    time::{interval, Duration},
};

use crate::domain::AppState;

pub(crate) fn start_reader(path: PathBuf, state: Arc<AppState>) {
    tokio::spawn(async move { tail_otel_file(path, state).await });
}

async fn tail_otel_file(path: PathBuf, state: Arc<AppState>) {
    let mut offset = 0_u64;
    let mut pending = Vec::new();
    let mut ticker = interval(Duration::from_millis(500));

    loop {
        ticker.tick().await;
        let metadata = match tokio::fs::metadata(&path).await {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                eprintln!("cannot inspect telemetry file {}: {error}", path.display());
                continue;
            }
        };
        if metadata.len() < offset {
            offset = 0;
            pending.clear();
        }

        let mut file = match tokio::fs::File::open(&path).await {
            Ok(file) => file,
            Err(error) => {
                eprintln!("cannot open telemetry file {}: {error}", path.display());
                continue;
            }
        };
        if let Err(error) = file.seek(std::io::SeekFrom::Start(offset)).await {
            eprintln!("cannot seek telemetry file {}: {error}", path.display());
            continue;
        }
        let mut bytes = Vec::new();
        if let Err(error) = file.read_to_end(&mut bytes).await {
            eprintln!("cannot read telemetry file {}: {error}", path.display());
            continue;
        }
        offset = offset.saturating_add(bytes.len() as u64);
        pending.extend(bytes);

        while let Some(newline) = pending.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = pending.drain(..=newline).collect();
            if let Err(error) = process_otel_line(&line, &state).await {
                eprintln!("ignoring invalid OpenTelemetry JSONL record: {error}");
            }
        }
    }
}

async fn process_otel_line(
    line: &[u8],
    state: &AppState,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let record: Value = serde_json::from_slice(line)?;
    if let Some(resources) = record.get("resourceSpans").and_then(Value::as_array) {
        for resource in resources {
            if let Some(scopes) = resource.get("scopeSpans").and_then(Value::as_array) {
                for scope in scopes {
                    if let Some(spans) = scope.get("spans").and_then(Value::as_array) {
                        for span in spans {
                            state.observe_span(span).await;
                        }
                    }
                }
            }
        }
    }
    if let Some(resources) = record.get("resourceMetrics").and_then(Value::as_array) {
        for resource in resources {
            if let Some(scopes) = resource.get("scopeMetrics").and_then(Value::as_array) {
                for scope in scopes {
                    if let Some(metrics) = scope.get("metrics").and_then(Value::as_array) {
                        for metric in metrics {
                            observe_metric_record(metric, state).await;
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

async fn observe_metric_record(metric: &Value, state: &AppState) {
    let Some(name) = metric.get("name").and_then(Value::as_str) else {
        return;
    };
    if !is_supported_metric(name) {
        return;
    }
    let Some(sum) = metric.get("sum") else {
        return;
    };
    let Some(points) = sum.get("dataPoints").and_then(Value::as_array) else {
        return;
    };
    let cumulative = sum.get("aggregationTemporality").and_then(Value::as_u64) == Some(2);
    for point in points {
        let series = metric_series_key(point);
        if let Some(value) = numeric_u64(point.get("asInt")) {
            state.observe_metric(name, &series, value, cumulative).await;
        } else if let Some(value) = point.get("asDouble").and_then(Value::as_f64) {
            if value.is_finite() && value >= 0.0 {
                state
                    .observe_metric(name, &series, value as u64, cumulative)
                    .await;
            }
        }
    }
}

fn is_supported_metric(name: &str) -> bool {
    matches!(
        name,
        "gen_ai.client.inference.usage.input_tokens"
            | "gen_ai.client.inference.usage.output_tokens"
            | "gen_ai.client.inference.usage.cache_read.input_tokens"
            | "gen_ai.client.inference.usage.cache_write.input_tokens"
            | "gen_ai.client.inference.usage.reasoning.output_tokens"
            | "github.copilot.code.lines_added"
            | "github.copilot.code.lines_removed"
    )
}

fn numeric_u64(value: Option<&Value>) -> Option<u64> {
    value.and_then(|value| {
        value
            .as_u64()
            .or_else(|| value.as_str().and_then(|string| string.parse().ok()))
    })
}

fn metric_series_key(point: &Value) -> String {
    let mut attributes = point
        .get("attributes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|attribute| {
            Some((
                attribute.get("key")?.as_str()?.to_owned(),
                attribute_value(attribute.get("value")?)?,
            ))
        })
        .collect::<Vec<_>>();
    attributes.sort_unstable();
    let start_time = point
        .get("startTimeUnixNano")
        .and_then(Value::as_str)
        .unwrap_or_default();
    format!("{start_time}:{attributes:?}")
}

fn attribute_value(value: &Value) -> Option<String> {
    ["stringValue", "intValue", "doubleValue", "boolValue"]
        .iter()
        .find_map(|key| value.get(key))
        .map(|value| {
            value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_owned)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::AppState;

    #[test]
    fn metric_series_key_is_stable_across_attribute_order() {
        let left: Value = serde_json::from_str(
            r#"{"startTimeUnixNano":"10","attributes":[{"key":"model","value":{"stringValue":"a"}},{"key":"agent","value":{"stringValue":"main"}}]}"#,
        )
        .unwrap();
        let right: Value = serde_json::from_str(
            r#"{"startTimeUnixNano":"10","attributes":[{"key":"agent","value":{"stringValue":"main"}},{"key":"model","value":{"stringValue":"a"}}]}"#,
        )
        .unwrap();
        assert_eq!(metric_series_key(&left), metric_series_key(&right));
    }

    #[test]
    fn otlp_integer_values_accept_strings_and_reject_invalid_values() {
        assert_eq!(numeric_u64(Some(&Value::String("1200".into()))), Some(1200));
        assert_eq!(numeric_u64(Some(&Value::from(42))), Some(42));
        assert_eq!(numeric_u64(Some(&Value::String("nope".into()))), None);
    }

    #[tokio::test]
    async fn ingests_tool_span_and_token_metric_from_jsonl() {
        let state = AppState::new(std::env::current_dir().unwrap());
        let record = br#"{"resourceSpans":[{"scopeSpans":[{"spans":[{"name":"execute_tool grep","startTimeUnixNano":"1000000","endTimeUnixNano":"3000000","attributes":[]}]}]}],"resourceMetrics":[{"scopeMetrics":[{"metrics":[{"name":"gen_ai.client.inference.usage.input_tokens","sum":{"aggregationTemporality":2,"dataPoints":[{"asInt":"17","startTimeUnixNano":"1","attributes":[]}]}}]}]}]}"#;
        process_otel_line(record, &state).await.unwrap();
        assert_eq!(state.stats.lock().await.input_tokens, 17);
        assert!(state
            .events
            .lock()
            .await
            .iter()
            .any(|event| { event.category == "search" && event.title == "execute_tool grep" }));
    }
}
