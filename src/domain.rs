use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::{SystemTime, UNIX_EPOCH},
};

use serde::Serialize;
use serde_json::Value;
use tokio::sync::{broadcast, Mutex};

const MAX_EVENTS: usize = 2_000;

#[derive(Clone, Debug, Serialize)]
pub(crate) struct ActivityEvent {
    pub(crate) id: u64,
    pub(crate) timestamp_ms: u64,
    pub(crate) category: String,
    pub(crate) title: String,
    pub(crate) detail: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub(crate) struct UsageStats {
    pub(crate) input_tokens: u64,
    pub(crate) output_tokens: u64,
    pub(crate) cached_input_tokens: u64,
    pub(crate) cache_write_tokens: u64,
    pub(crate) reasoning_tokens: u64,
    pub(crate) lines_added: u64,
    pub(crate) lines_removed: u64,
}

pub(crate) struct AppState {
    pub(crate) events: Mutex<VecDeque<ActivityEvent>>,
    pub(crate) stats: Mutex<UsageStats>,
    metric_values: Mutex<HashMap<String, u64>>,
    pub(crate) tx: broadcast::Sender<ActivityEvent>,
    next_id: AtomicU64,
    pub(crate) telemetry_seen: AtomicBool,
    pub(crate) workspace: PathBuf,
}

impl AppState {
    pub(crate) fn new(workspace: PathBuf) -> Arc<Self> {
        let (tx, _) = broadcast::channel(256);
        Arc::new(Self {
            events: Mutex::new(VecDeque::new()),
            stats: Mutex::new(UsageStats::default()),
            metric_values: Mutex::new(HashMap::new()),
            tx,
            next_id: AtomicU64::new(1),
            telemetry_seen: AtomicBool::new(false),
            workspace,
        })
    }

    pub(crate) async fn publish(&self, category: &str, title: String, detail: Option<String>) {
        let event = ActivityEvent {
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            timestamp_ms: now_ms(),
            category: category.to_owned(),
            title,
            detail,
        };
        let mut events = self.events.lock().await;
        if events.len() == MAX_EVENTS {
            events.pop_front();
        }
        events.push_back(event.clone());
        drop(events);
        let _ = self.tx.send(event);
    }

    pub(crate) async fn observe_metric(
        &self,
        name: &str,
        series: &str,
        value: u64,
        cumulative: bool,
    ) {
        let mut values = self.metric_values.lock().await;
        let current = values.entry(format!("{name}\0{series}")).or_default();
        *current = merge_metric(*current, value, cumulative);
        let prefix = format!("{name}\0");
        let total = values
            .iter()
            .filter(|(key, _)| key.starts_with(&prefix))
            .fold(0_u64, |sum, (_, value)| sum.saturating_add(*value));
        drop(values);

        let mut stats = self.stats.lock().await;
        match name {
            "gen_ai.client.inference.usage.input_tokens" => stats.input_tokens = total,
            "gen_ai.client.inference.usage.output_tokens" => stats.output_tokens = total,
            "gen_ai.client.inference.usage.cache_read.input_tokens" => {
                stats.cached_input_tokens = total
            }
            "gen_ai.client.inference.usage.cache_write.input_tokens" => {
                stats.cache_write_tokens = total
            }
            "gen_ai.client.inference.usage.reasoning.output_tokens" => {
                stats.reasoning_tokens = total
            }
            "github.copilot.code.lines_added" => stats.lines_added = total,
            "github.copilot.code.lines_removed" => stats.lines_removed = total,
            _ => return,
        }
        drop(stats);

        self.telemetry_seen.store(true, Ordering::Relaxed);
        self.publish(
            "metric",
            metric_label(name).to_owned(),
            Some(format!("{} observados: {value}", metric_unit(name))),
        )
        .await;
    }

    pub(crate) async fn observe_span(&self, span: &Value) {
        let Some(name) = span.get("name").and_then(Value::as_str) else {
            return;
        };
        let name = name.trim();
        if name.is_empty() {
            return;
        }

        let tool = name
            .strip_prefix("execute_tool ")
            .or_else(|| name.strip_prefix("execute_tool:"));
        let normalized = tool.unwrap_or(name).to_ascii_lowercase();
        let category = if normalized.contains("grep")
            || normalized.contains("search")
            || normalized.contains("glob")
        {
            "search"
        } else if tool.is_some() {
            "tool"
        } else if name.starts_with("chat ") || name == "chat" {
            "model"
        } else if name == "invoke_agent" || name == "plan" {
            "agent"
        } else {
            "trace"
        };

        let mut details = Vec::new();
        if let Some(tool) = tool {
            details.push(format!("ferramenta: {tool}"));
        }
        if let Some(agent) = span_agent(span) {
            details.push(format!("agente: {agent}"));
        }
        if let Some(input) = span_tool_input(span) {
            details.push(format!("entrada: {}", truncate_chars(&input, 360)));
        }
        if let Some(duration) = span_duration_ms(span) {
            details.push(format!("duração: {duration} ms"));
        }
        self.telemetry_seen.store(true, Ordering::Relaxed);
        self.publish(
            category,
            name.to_owned(),
            (!details.is_empty()).then(|| details.join(" · ")),
        )
        .await;
    }
}

fn merge_metric(current: u64, value: u64, cumulative: bool) -> u64 {
    if cumulative {
        current.max(value)
    } else {
        current.saturating_add(value)
    }
}

fn metric_label(name: &str) -> &'static str {
    match name {
        "gen_ai.client.inference.usage.input_tokens" => "Tokens de entrada",
        "gen_ai.client.inference.usage.output_tokens" => "Tokens de saída",
        "gen_ai.client.inference.usage.cache_read.input_tokens" => "Tokens lidos do cache",
        "gen_ai.client.inference.usage.cache_write.input_tokens" => "Tokens gravados no cache",
        "gen_ai.client.inference.usage.reasoning.output_tokens" => "Tokens de raciocínio",
        "github.copilot.code.lines_added" => "Linhas adicionadas",
        "github.copilot.code.lines_removed" => "Linhas removidas",
        _ => "Métrica",
    }
}

fn metric_unit(name: &str) -> &'static str {
    if name.contains("tokens") {
        "tokens"
    } else {
        "linhas"
    }
}

fn span_agent(span: &Value) -> Option<String> {
    span.get("attributes")?
        .as_array()?
        .iter()
        .find_map(|attribute| {
            let key = attribute.get("key")?.as_str()?;
            if key.contains("agent.name") || key.contains("agent.id") {
                attribute_value(attribute.get("value")?)
            } else {
                None
            }
        })
}

fn span_tool_input(span: &Value) -> Option<String> {
    span.get("attributes")?
        .as_array()?
        .iter()
        .find_map(|attribute| {
            let key = attribute.get("key")?.as_str()?.to_ascii_lowercase();
            let tool_input =
                key.contains("tool") && (key.contains("argument") || key.contains("input"));
            if tool_input || key.contains("command") || key.contains("query") {
                attribute_value(attribute.get("value")?)
            } else {
                None
            }
        })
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

fn truncate_chars(value: &str, limit: usize) -> String {
    let mut chars = value.chars();
    let shortened = chars.by_ref().take(limit).collect::<String>();
    if chars.next().is_some() {
        format!("{shortened}…")
    } else {
        shortened
    }
}

fn span_duration_ms(span: &Value) -> Option<u64> {
    let start = span
        .get("startTimeUnixNano")?
        .as_str()?
        .parse::<u128>()
        .ok()?;
    let end = span
        .get("endTimeUnixNano")?
        .as_str()?
        .parse::<u128>()
        .ok()?;
    let duration = end.checked_sub(start)?;
    Some((duration / 1_000_000).min(u64::MAX as u128) as u64)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            duration.as_millis().min(u64::MAX as u128) as u64
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn cumulative_metric_never_decreases(current in any::<u64>(), next in any::<u64>()) {
            prop_assert!(merge_metric(current, next, true) >= current);
        }

        #[test]
        fn delta_metric_saturates_instead_of_overflowing(current in any::<u64>(), delta in any::<u64>()) {
            prop_assert_eq!(
                merge_metric(current, delta, false),
                current.saturating_add(delta)
            );
        }

        #[test]
        fn cumulative_metric_is_idempotent(value in any::<u64>()) {
            let once = merge_metric(0, value, true);
            prop_assert_eq!(merge_metric(once, value, true), once);
        }
    }

    #[tokio::test]
    async fn cumulative_metrics_sum_series_and_ignore_old_snapshots() {
        let state = AppState::new(std::env::current_dir().unwrap());
        let metric = "gen_ai.client.inference.usage.input_tokens";
        state.observe_metric(metric, "model=a", 10, true).await;
        state.observe_metric(metric, "model=a", 15, true).await;
        state.observe_metric(metric, "model=b", 4, true).await;
        state.observe_metric(metric, "model=b", 2, true).await;
        assert_eq!(state.stats.lock().await.input_tokens, 19);
    }

    #[test]
    fn tool_preview_skips_prompt_content() {
        let span: Value = serde_json::from_str(
            r#"{"attributes":[{"key":"gen_ai.tool.call.arguments","value":{"stringValue":"{\"pattern\":\"Agent\"}"}},{"key":"gen_ai.input.messages","value":{"stringValue":"private prompt"}}]}"#,
        )
        .unwrap();
        assert_eq!(
            span_tool_input(&span).as_deref(),
            Some(r#"{"pattern":"Agent"}"#)
        );
    }
}
