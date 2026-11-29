use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Json;
use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::plans::{estimate_input_cost, TokenUsage};
use crate::state::{AuthUser, InFlightGuard, SharedState};
use crate::usage;

const API_VERSION: &str = "2023-06-01";
const DEFAULT_OUTPUT_TOKENS: u64 = 8192;
const MAX_OUTPUT_TOKENS: u64 = 16_000;
const MAX_CONCURRENT_REPLIES: u32 = 2;

pub async fn messages(
    State(state): State<SharedState>,
    auth: AuthUser,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    if state.email_enabled() && !auth.user.email_verified {
        return Err(ApiError::EmailNotVerified);
    }
    let plan = auth.user.active_plan().ok_or_else(|| {
        ApiError::PlanRequired("Subscribe to a plan to start chatting with Solis.".into())
    })?;
    let messages = body
        .get("messages")
        .filter(|value| value.as_array().is_some_and(|items| !items.is_empty()))
        .cloned()
        .ok_or_else(|| ApiError::Validation("The message is empty.".into()))?;
    let system = body.get("system").filter(|value| !value.is_null()).cloned();
    let max_tokens = body
        .get("max_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_OUTPUT_TOKENS)
        .clamp(1, MAX_OUTPUT_TOKENS);
    let characters = messages.to_string().len()
        + system
            .as_ref()
            .map(|value| value.to_string().len())
            .unwrap_or(0);

    let guard =
        InFlightGuard::acquire(&state, &auth.user.id, MAX_CONCURRENT_REPLIES).ok_or_else(|| {
            ApiError::RateLimited("Wait for your current replies to finish, then try again.".into())
        })?;
    usage::admit(&state, &auth.user.id, plan, estimate_input_cost(characters)).await?;

    let mut upstream = json!({
        "model": state.config.model,
        "max_tokens": max_tokens,
        "messages": messages,
        "stream": true,
    });
    if let Some(system) = system {
        upstream["system"] = system;
    }
    if let Some(temperature) = body.get("temperature").and_then(Value::as_f64) {
        upstream["temperature"] = json!(temperature.clamp(0.0, 1.0));
    }

    let response = state
        .http
        .post(format!("{}/messages", state.config.anthropic_base_url))
        .header("x-api-key", &state.config.anthropic_key)
        .header("anthropic-version", API_VERSION)
        .header("accept", "text/event-stream")
        .json(&upstream)
        .send()
        .await
        .map_err(|error| {
            tracing::warn!("model request failed to start: {error}");
            ApiError::Unavailable("Solis can't reply right now. Try again in a moment.".into())
        })?;

    let status = response.status();
    if !status.is_success() {
        let detail = response.text().await.unwrap_or_default();
        tracing::warn!(
            "model request failed with {status}: {}",
            detail.chars().take(500).collect::<String>()
        );
        return Err(match status {
            StatusCode::BAD_REQUEST => ApiError::Validation(
                "Solis couldn't process that message. Try a shorter message or start a new chat."
                    .into(),
            ),
            StatusCode::TOO_MANY_REQUESTS => {
                ApiError::Unavailable("Solis is busy right now. Try again in a moment.".into())
            }
            status if status.is_server_error() || status.as_u16() == 529 => {
                ApiError::Unavailable("Solis is busy right now. Try again in a moment.".into())
            }
            _ => ApiError::Upstream("Solis couldn't complete that reply. Try again.".into()),
        });
    }

    let (sender, receiver) = mpsc::channel::<Result<Bytes, std::io::Error>>(64);
    tokio::spawn(relay(
        state.clone(),
        auth.user.id.clone(),
        characters,
        response,
        sender,
        guard,
    ));
    Response::builder()
        .header(CONTENT_TYPE, "text/event-stream")
        .header(CACHE_CONTROL, "no-cache")
        .body(Body::from_stream(ReceiverStream::new(receiver)))
        .map_err(ApiError::internal)
}

async fn relay(
    state: SharedState,
    user_id: String,
    characters: usize,
    response: reqwest::Response,
    sender: mpsc::Sender<Result<Bytes, std::io::Error>>,
    guard: InFlightGuard,
) {
    let mut stream = response.bytes_stream();
    let mut tracker = UsageTracker::default();
    while let Some(chunk) = stream.next().await {
        match chunk {
            Ok(bytes) => {
                tracker.feed(&bytes);
                if sender.send(Ok(bytes)).await.is_err() {
                    break;
                }
            }
            Err(error) => {
                tracing::warn!("model stream interrupted: {error}");
                break;
            }
        }
    }
    drop(sender);
    let usage = tracker.finish(characters);
    if let Err(error) = db::record_usage(
        &state.db,
        &user_id,
        usage.total_input(),
        usage.output,
        usage.cost_micros(),
    )
    .await
    {
        tracing::error!("could not record usage for {user_id}: {error}");
    }
    drop(guard);
}

#[derive(Default)]
pub struct UsageTracker {
    pending: Vec<u8>,
    usage: TokenUsage,
    saw_start: bool,
    reported_output: Option<i64>,
    generated_chars: usize,
}

impl UsageTracker {
    pub fn feed(&mut self, bytes: &[u8]) {
        self.pending.extend_from_slice(bytes);
        while let Some(position) = self.pending.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=position).collect();
            if let Ok(line) = std::str::from_utf8(&line) {
                self.line(line.trim_end_matches(['\r', '\n']));
            }
        }
    }

    fn line(&mut self, line: &str) {
        let Some(data) = line.strip_prefix("data:") else {
            return;
        };
        let Ok(payload) = serde_json::from_str::<Value>(data.trim()) else {
            return;
        };
        let number = |pointer: &str| payload.pointer(pointer).and_then(Value::as_i64);
        match payload.get("type").and_then(Value::as_str) {
            Some("message_start") => {
                self.saw_start = true;
                self.usage.input = number("/message/usage/input_tokens").unwrap_or(0);
                self.usage.cache_write =
                    number("/message/usage/cache_creation_input_tokens").unwrap_or(0);
                self.usage.cache_read =
                    number("/message/usage/cache_read_input_tokens").unwrap_or(0);
                if let Some(output) = number("/message/usage/output_tokens") {
                    self.reported_output = Some(output);
                }
            }
            Some("message_delta") => {
                if let Some(output) = number("/usage/output_tokens") {
                    self.reported_output = Some(output);
                }
                if let Some(input) = number("/usage/input_tokens").filter(|input| *input > 0) {
                    self.usage.input = input;
                }
            }
            Some("content_block_delta") => {
                if let Some(text) = payload
                    .pointer("/delta/text")
                    .or_else(|| payload.pointer("/delta/partial_json"))
                    .and_then(Value::as_str)
                {
                    self.generated_chars += text.chars().count();
                }
            }
            _ => {}
        }
    }

    pub fn finish(mut self, request_characters: usize) -> TokenUsage {
        if !self.saw_start {
            self.usage.input = (request_characters / 4) as i64;
        }
        let estimated_output = self.generated_chars.div_ceil(4) as i64;
        self.usage.output = self.reported_output.unwrap_or(0).max(estimated_output);
        self.usage
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STREAM: &str = "event: message_start\n\
data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":1200,\"cache_read_input_tokens\":100,\"output_tokens\":1}}}\n\n\
event: content_block_delta\n\
data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello there\"}}\n\n\
event: message_delta\n\
data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":42}}\n\n\
event: message_stop\n\
data: {\"type\":\"message_stop\"}\n\n";

    #[test]
    fn reads_reported_usage_across_split_chunks() {
        let mut tracker = UsageTracker::default();
        for chunk in STREAM.as_bytes().chunks(7) {
            tracker.feed(chunk);
        }
        let usage = tracker.finish(0);
        assert_eq!(usage.input, 1200);
        assert_eq!(usage.cache_read, 100);
        assert_eq!(usage.output, 42);
        assert_eq!(usage.cost_micros(), 1200 * 5 + 100 / 2 + 42 * 25);
    }

    #[test]
    fn estimates_when_the_stream_is_cut_short() {
        let mut tracker = UsageTracker::default();
        let cut = STREAM.find("event: message_delta").unwrap();
        tracker.feed(&STREAM.as_bytes()[..cut]);
        let usage = tracker.finish(4000);
        assert_eq!(usage.input, 1200);
        assert_eq!(usage.output, 3);
    }

    #[test]
    fn falls_back_to_request_size_without_a_start_event() {
        let tracker = UsageTracker::default();
        let usage = tracker.finish(4000);
        assert_eq!(usage.input, 1000);
        assert_eq!(usage.output, 0);
    }
}
