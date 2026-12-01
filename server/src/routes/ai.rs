use std::time::Instant;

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

use crate::catalog::ModelRecord;
use crate::db::UserRow;
use crate::db::{self, UsageRecord};
use crate::error::{ApiError, ApiResult};
use crate::plans::{estimate_input_cost, TokenUsage};
use crate::state::{AuthUser, InFlightGuard, SharedState};
use crate::usage;

const API_VERSION: &str = "2023-06-01";
const DEFAULT_OUTPUT_TOKENS: u64 = 8192;
const MAX_CONCURRENT_REPLIES: u32 = 2;
const MAX_TURNS: usize = 1000;
const MAX_SYSTEM_CHARS: usize = 1_000_000;

fn invalid_conversation() -> ApiError {
    ApiError::Validation("That message couldn't be sent. Start a new chat and try again.".into())
}

pub fn sanitize_conversation(body: &Value) -> ApiResult<(Value, Option<Value>)> {
    let turns = body
        .get("messages")
        .and_then(Value::as_array)
        .filter(|turns| !turns.is_empty())
        .ok_or_else(|| ApiError::Validation("The message is empty.".into()))?;
    if turns.len() > MAX_TURNS {
        return Err(ApiError::Validation(
            "This chat is too long to continue. Start a new chat.".into(),
        ));
    }
    let mut clean = Vec::with_capacity(turns.len());
    for turn in turns {
        let role = turn.get("role").and_then(Value::as_str).unwrap_or_default();
        if role != "user" && role != "assistant" {
            return Err(invalid_conversation());
        }
        let content = match turn.get("content") {
            Some(Value::String(text)) => Value::String(text.clone()),
            Some(Value::Array(blocks)) => {
                let mut text_blocks = Vec::with_capacity(blocks.len());
                for block in blocks {
                    let text = block
                        .get("text")
                        .and_then(Value::as_str)
                        .filter(|_| block.get("type").and_then(Value::as_str) == Some("text"))
                        .ok_or_else(invalid_conversation)?;
                    text_blocks.push(json!({ "type": "text", "text": text }));
                }
                Value::Array(text_blocks)
            }
            _ => return Err(invalid_conversation()),
        };
        clean.push(json!({ "role": role, "content": content }));
    }
    let system = match body.get("system") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.chars().count() <= MAX_SYSTEM_CHARS => {
            Some(Value::String(text.clone()))
        }
        _ => return Err(invalid_conversation()),
    };
    Ok((Value::Array(clean), system))
}

pub async fn messages(
    State(state): State<SharedState>,
    auth: AuthUser,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let conversation_ref = body
        .get("metadata")
        .and_then(|metadata| metadata.get("conversation"))
        .and_then(Value::as_str)
        .filter(|value| valid_reference(value))
        .map(str::to_string);
    let started = Instant::now();
    match start_reply(
        &state,
        &auth.user,
        &body,
        conversation_ref.as_deref(),
        started,
    )
    .await
    {
        Ok(response) => Ok(response),
        Err(error) => {
            record_rejection(
                &state,
                &auth.user.id,
                conversation_ref.as_deref(),
                started,
                &error,
            )
            .await;
            Err(error)
        }
    }
}

pub async fn record_rejection(
    state: &SharedState,
    user_id: &str,
    conversation_ref: Option<&str>,
    started: Instant,
    error: &ApiError,
) {
    db::record_usage(
        &state.db,
        UsageRecord {
            user_id,
            model: None,
            status: "rejected",
            input_tokens: 0,
            output_tokens: 0,
            cost_micros: 0,
            duration_ms: Some(started.elapsed().as_millis() as i64),
            first_token_ms: None,
            conversation_ref,
            error_kind: Some(rejection_kind(error)),
        },
    )
    .await
    .unwrap_or_else(|record_error| tracing::warn!("could not record rejection: {record_error}"));
}

pub fn valid_reference(value: &str) -> bool {
    (8..=64).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

fn rejection_kind(error: &ApiError) -> &'static str {
    match error {
        ApiError::PlanRequired(_) => "plan_required",
        ApiError::UsageLimit { .. } => "usage_limit",
        ApiError::RateLimited(_) => "concurrency_limit",
        ApiError::EmailNotVerified => "email_not_verified",
        ApiError::Validation(_) => "invalid_request",
        ApiError::Unavailable(_) => "provider_unavailable",
        ApiError::Upstream(_) => "provider_error",
        _ => "other",
    }
}

async fn send_upstream(
    state: &SharedState,
    upstream: &Value,
) -> Result<reqwest::Response, ApiError> {
    state
        .http
        .post(format!("{}/messages", state.config.anthropic_base_url))
        .header("x-api-key", &state.config.anthropic_key)
        .header("anthropic-version", API_VERSION)
        .header("accept", "text/event-stream")
        .json(upstream)
        .send()
        .await
        .map_err(|error| {
            tracing::warn!("model request failed to start: {error}");
            ApiError::Unavailable("Solis can't reply right now. Try again in a moment.".into())
        })
}

fn retryable(status: StatusCode) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() || status.as_u16() == 529
}

pub struct OpenReply {
    response: reqwest::Response,
    context: RelayContext,
    guard: InFlightGuard,
}

pub async fn open_reply(
    state: &SharedState,
    user: &UserRow,
    body: &Value,
    conversation_ref: Option<&str>,
    started: Instant,
) -> ApiResult<OpenReply> {
    let settings = state.catalog.settings().await;
    if settings.maintenance_mode {
        return Err(ApiError::Unavailable(settings.maintenance_message));
    }
    if state.email_enabled() && !user.email_verified {
        return Err(ApiError::EmailNotVerified);
    }
    let plan_id = user.active_plan().ok_or_else(|| {
        ApiError::PlanRequired("Subscribe to a plan to start chatting with Solis.".into())
    })?;
    let plan = state
        .catalog
        .plan(plan_id)
        .await
        .ok_or_else(|| ApiError::internal(format!("unknown plan {plan_id}")))?;
    let model = state.catalog.default_model().await.ok_or_else(|| {
        ApiError::Unavailable("Solis can't reply right now. Try again in a moment.".into())
    })?;
    let (messages, system) = sanitize_conversation(body)?;
    let system = crate::workspace::prompt::with_global_instructions(
        system.and_then(|value| value.as_str().map(str::to_string)),
        crate::workspace::prompt::GLOBAL_INSTRUCTIONS,
    )
    .map(Value::String);
    let max_tokens = body
        .get("max_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_OUTPUT_TOKENS)
        .clamp(1, model.max_output_tokens.max(1) as u64);
    let characters = messages.to_string().len()
        + system
            .as_ref()
            .map(|value| value.to_string().len())
            .unwrap_or(0);

    let guard =
        InFlightGuard::acquire(state, &user.id, MAX_CONCURRENT_REPLIES).ok_or_else(|| {
            ApiError::RateLimited("Wait for your current replies to finish, then try again.".into())
        })?;
    usage::admit(
        state,
        &user.id,
        &plan,
        estimate_input_cost(characters, model.pricing()),
    )
    .await?;

    let mut upstream = json!({
        "model": &model.id,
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

    let mut used_model = model.clone();
    let mut response = send_upstream(state, &upstream).await?;
    if retryable(response.status()) {
        if let Some(fallback) = match model.fallback_model.as_deref() {
            Some(id) => state
                .catalog
                .model(id)
                .await
                .filter(|candidate| candidate.enabled),
            None => None,
        } {
            tracing::warn!(
                "{} returned {}, retrying with {}",
                model.id,
                response.status(),
                fallback.id
            );
            upstream["model"] = json!(&fallback.id);
            upstream["max_tokens"] =
                json!(max_tokens.min(fallback.max_output_tokens.max(1) as u64));
            response = send_upstream(state, &upstream).await?;
            used_model = fallback;
        }
    }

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
            status if retryable(status) => {
                ApiError::Unavailable("Solis is busy right now. Try again in a moment.".into())
            }
            _ => ApiError::Upstream("Solis couldn't complete that reply. Try again.".into()),
        });
    }

    Ok(OpenReply {
        response,
        context: RelayContext {
            user_id: user.id.clone(),
            model: used_model,
            conversation_ref: conversation_ref.map(str::to_string),
            characters,
            started,
        },
        guard,
    })
}

async fn start_reply(
    state: &SharedState,
    user: &UserRow,
    body: &Value,
    conversation_ref: Option<&str>,
    started: Instant,
) -> ApiResult<Response> {
    let reply = open_reply(state, user, body, conversation_ref, started).await?;
    let (sender, receiver) = mpsc::channel::<Result<Bytes, std::io::Error>>(64);
    tokio::spawn(relay(
        state.clone(),
        reply.context,
        reply.response,
        sender,
        reply.guard,
    ));
    Response::builder()
        .header(CONTENT_TYPE, "text/event-stream")
        .header(CACHE_CONTROL, "no-cache")
        .body(Body::from_stream(ReceiverStream::new(receiver)))
        .map_err(ApiError::internal)
}

struct RelayContext {
    user_id: String,
    model: ModelRecord,
    conversation_ref: Option<String>,
    characters: usize,
    started: Instant,
}

async fn relay(
    state: SharedState,
    context: RelayContext,
    response: reqwest::Response,
    sender: mpsc::Sender<Result<Bytes, std::io::Error>>,
    guard: InFlightGuard,
) {
    let mut stream = response.bytes_stream();
    let mut tracker = UsageTracker::default();
    let mut first_token_ms = None;
    let mut outcome = "ok";
    let mut error_kind = None;
    while let Some(chunk) = stream.next().await {
        match chunk {
            Ok(bytes) => {
                if first_token_ms.is_none() {
                    first_token_ms = Some(context.started.elapsed().as_millis() as i64);
                }
                tracker.feed(&bytes);
                if sender.send(Ok(bytes)).await.is_err() {
                    outcome = "cancelled";
                    break;
                }
            }
            Err(error) => {
                tracing::warn!("model stream interrupted: {error}");
                outcome = "error";
                error_kind = Some("stream_interrupted");
                break;
            }
        }
    }
    drop(sender);
    if tracker.saw_error {
        outcome = "error";
        error_kind = Some("provider_stream_error");
    }
    record_reply(
        &state,
        &context,
        tracker,
        outcome,
        error_kind,
        first_token_ms,
    )
    .await;
    drop(guard);
}

pub enum TextOutcome {
    Completed(String),
    Cancelled(String),
    Failed(String, String),
}

pub async fn read_text(
    state: &SharedState,
    reply: OpenReply,
    cancel: &tokio_util::sync::CancellationToken,
    mut on_text: impl FnMut(String),
) -> TextOutcome {
    let OpenReply {
        response,
        context,
        guard,
    } = reply;
    let mut stream = response.bytes_stream();
    let mut tracker = UsageTracker::default();
    let mut first_token_ms = None;
    let mut text = String::new();
    let mut outcome = "ok";
    let mut error_kind = None;
    loop {
        let chunk = tokio::select! {
            _ = cancel.cancelled() => {
                outcome = "cancelled";
                break;
            }
            chunk = stream.next() => chunk,
        };
        match chunk {
            Some(Ok(bytes)) => {
                if first_token_ms.is_none() {
                    first_token_ms = Some(context.started.elapsed().as_millis() as i64);
                }
                tracker.feed(&bytes);
                let fresh = tracker.take_text();
                if !fresh.is_empty() {
                    text.push_str(&fresh);
                    on_text(fresh);
                }
            }
            Some(Err(error)) => {
                tracing::warn!("model stream interrupted: {error}");
                outcome = "error";
                error_kind = Some("stream_interrupted");
                break;
            }
            None => break,
        }
    }
    if tracker.saw_error {
        outcome = "error";
        error_kind = Some("provider_stream_error");
    }
    let saw_error = tracker.saw_error;
    record_reply(
        state,
        &context,
        tracker,
        outcome,
        error_kind,
        first_token_ms,
    )
    .await;
    drop(guard);
    match outcome {
        "cancelled" => TextOutcome::Cancelled(text),
        "error" => TextOutcome::Failed(
            text,
            if saw_error {
                "Solis ran into a problem while replying. Try again.".into()
            } else {
                "The connection to Solis was interrupted. Try again.".into()
            },
        ),
        _ if text.trim().is_empty() => {
            TextOutcome::Failed(text, "Solis returned an empty reply. Try again.".into())
        }
        _ => TextOutcome::Completed(text),
    }
}

async fn record_reply(
    state: &SharedState,
    context: &RelayContext,
    tracker: UsageTracker,
    outcome: &str,
    error_kind: Option<&str>,
    first_token_ms: Option<i64>,
) {
    let usage = tracker.finish(context.characters);
    let recorded = db::record_usage(
        &state.db,
        UsageRecord {
            user_id: &context.user_id,
            model: Some(&context.model.id),
            status: outcome,
            input_tokens: usage.total_input(),
            output_tokens: usage.output,
            cost_micros: usage.cost_micros(context.model.pricing()),
            duration_ms: Some(context.started.elapsed().as_millis() as i64),
            first_token_ms,
            conversation_ref: context.conversation_ref.as_deref(),
            error_kind,
        },
    )
    .await;
    if let Err(error) = recorded {
        tracing::error!("could not record usage for {}: {error}", context.user_id);
    }
}

#[derive(Default)]
pub struct UsageTracker {
    pending: Vec<u8>,
    usage: TokenUsage,
    saw_start: bool,
    saw_error: bool,
    reported_output: Option<i64>,
    generated_chars: usize,
    fresh_text: String,
}

impl UsageTracker {
    pub fn take_text(&mut self) -> String {
        std::mem::take(&mut self.fresh_text)
    }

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
            Some("error") => {
                self.saw_error = true;
            }
            Some("content_block_delta") => {
                if let Some(text) = payload
                    .pointer("/delta/text")
                    .or_else(|| payload.pointer("/delta/partial_json"))
                    .and_then(Value::as_str)
                {
                    self.generated_chars += text.chars().count();
                    if payload.pointer("/delta/type").and_then(Value::as_str) == Some("text_delta")
                    {
                        self.fresh_text.push_str(text);
                    }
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
    use crate::plans::ModelPricing;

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
        assert_eq!(
            usage.cost_micros(ModelPricing::OPUS),
            1200 * 5 + 100 / 2 + 42 * 25
        );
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
    fn keeps_only_plain_conversation_fields() {
        let body = json!({
            "model": "anything",
            "system": "Be brief.",
            "messages": [
                { "role": "user", "content": "Hi", "extra": true },
                { "role": "assistant", "content": [{ "type": "text", "text": "Hello" }] }
            ],
            "tools": [{ "name": "x" }]
        });
        let (messages, system) = sanitize_conversation(&body).unwrap();
        assert_eq!(
            messages,
            json!([
                { "role": "user", "content": "Hi" },
                { "role": "assistant", "content": [{ "type": "text", "text": "Hello" }] }
            ])
        );
        assert_eq!(system, Some(json!("Be brief.")));
    }

    #[test]
    fn rejects_unexpected_roles_and_blocks() {
        assert!(sanitize_conversation(&json!({ "messages": [] })).is_err());
        assert!(sanitize_conversation(
            &json!({ "messages": [{ "role": "system", "content": "x" }] })
        )
        .is_err());
        assert!(sanitize_conversation(&json!({
            "messages": [{ "role": "user", "content": [{ "type": "image", "source": {} }] }]
        }))
        .is_err());
    }

    #[test]
    fn falls_back_to_request_size_without_a_start_event() {
        let tracker = UsageTracker::default();
        let usage = tracker.finish(4000);
        assert_eq!(usage.input, 1000);
        assert_eq!(usage.output, 0);
    }
}
