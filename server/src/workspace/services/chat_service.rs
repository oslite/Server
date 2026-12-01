use std::collections::HashMap;
use std::convert::Infallible;
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::response::Response;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::sync::CancellationToken;

use crate::db::UserRow;
use crate::error::{ApiError, ApiResult};
use crate::routes::ai::{open_reply, read_text, record_rejection, OpenReply, TextOutcome};
use crate::security::new_id;
use crate::state::SharedState;
use crate::workspace::models::conversation::{
    ConversationDto, GenerationStarted, MessageDto, MessageRole, MessageStatus, RegenerateInput,
    ResponseStyle, SendMessageInput, StreamEvent,
};
use crate::workspace::prompt::{build_system_prompt, PromptContext, GLOBAL_INSTRUCTIONS};
use crate::workspace::repositories::{attachments, conversations, messages, plugins, projects};
use crate::workspace::services::{conversation_service, settings_service};
use crate::workspace::text::derive_title;
use crate::workspace::types::{fit_to_budget, ChatTurn};
use crate::workspace::validation::required_text;

pub const PUBLIC_MODEL_ID: &str = "solis-1.0";
const MAX_MESSAGE_CHARS: usize = 200_000;
const CONTEXT_CHARS: usize = 600_000;
const MIN_FILE_EXCERPT_CHARS: i64 = 20_000;
const MIN_TURN_CHARS: usize = 200_000;
const MAX_ATTACHMENTS_PER_MESSAGE: usize = 20;
const SAVE_INTERVAL: Duration = Duration::from_millis(1200);

fn frame(data: &Value) -> Bytes {
    Bytes::from(format!("data: {data}\n\n"))
}

fn started_frame(started: &GenerationStarted) -> Bytes {
    let mut value = serde_json::to_value(started).unwrap_or_else(|_| json!({}));
    value["type"] = json!("started");
    frame(&value)
}

fn event_frame(event: &StreamEvent) -> Bytes {
    frame(&serde_json::to_value(event).unwrap_or_else(|_| json!({})))
}

struct Job {
    conversation: ConversationDto,
    assistant_id: String,
    token: CancellationToken,
    sender: mpsc::Sender<Result<Bytes, Infallible>>,
}

pub async fn send(
    state: &SharedState,
    user: &UserRow,
    input: SendMessageInput,
) -> ApiResult<Response> {
    if input.attachment_ids.len() > MAX_ATTACHMENTS_PER_MESSAGE {
        return Err(ApiError::Validation(format!(
            "You can attach up to {MAX_ATTACHMENTS_PER_MESSAGE} files to a message."
        )));
    }
    let files = attachments::pending(&state.db, &user.id, &input.attachment_ids).await?;
    if files.len() != input.attachment_ids.len() {
        return Err(ApiError::Validation(
            "One of your files is no longer available. Attach it again.".into(),
        ));
    }
    let content = if files.is_empty() {
        required_text(&input.content, "Message", MAX_MESSAGE_CHARS)?
    } else {
        let trimmed = input.content.trim().to_string();
        if trimmed.chars().count() > MAX_MESSAGE_CHARS {
            return Err(ApiError::Validation("Your message is too long.".into()));
        }
        trimmed
    };
    ensure_plan(user)?;

    let (conversation, created) = match input.conversation_id.as_deref() {
        Some(id) => (
            conversation_service::require(state, &user.id, id).await?,
            false,
        ),
        None => {
            let project_id = match input.project_id.as_deref() {
                Some(project_id) => projects::find(&state.db, &user.id, project_id)
                    .await?
                    .map(|project| project.id),
                None => None,
            };
            let title_source = if content.is_empty() {
                files[0].name.clone()
            } else {
                content.clone()
            };
            let conversation = conversations::create(
                &state.db,
                &new_id(),
                &user.id,
                &derive_title(&title_source),
                project_id.as_deref(),
                PUBLIC_MODEL_ID,
            )
            .await?;
            (conversation, true)
        }
    };

    let token = match state.generations.begin(&conversation.id) {
        Ok(token) => token,
        Err(error) => {
            if created {
                conversations::delete(&state.db, &user.id, &conversation.id).await?;
            }
            return Err(error);
        }
    };

    let mut user_message = messages::insert(
        &state.db,
        &conversation.id,
        MessageRole::User,
        &content,
        None,
        MessageStatus::Complete,
    )
    .await?;
    attachments::link(&state.db, &user.id, &user_message.id, &input.attachment_ids).await?;
    user_message.attachments = files;
    let assistant = messages::insert(
        &state.db,
        &conversation.id,
        MessageRole::Assistant,
        "",
        Some(PUBLIC_MODEL_ID),
        MessageStatus::Streaming,
    )
    .await?;

    let started = Instant::now();
    let opened = open_for(
        state,
        user,
        &conversation,
        &[assistant.id.as_str()],
        input.style,
        started,
    )
    .await;
    let reply = match opened {
        Ok(reply) => reply,
        Err(error) => {
            record_rejection(state, &user.id, Some(&conversation.id), started, &error).await;
            messages::delete(&state.db, &assistant.id).await?;
            attachments::unlink(&state.db, &user_message.id).await?;
            messages::delete(&state.db, &user_message.id).await?;
            if created {
                conversations::delete(&state.db, &user.id, &conversation.id).await?;
            }
            state.generations.finish(&conversation.id);
            return Err(error);
        }
    };

    conversations::touch(&state.db, &conversation.id, PUBLIC_MODEL_ID).await?;
    let conversation = conversation_service::require(state, &user.id, &conversation.id).await?;
    Ok(stream(
        state,
        GenerationStarted {
            conversation,
            user_message: Some(user_message),
            assistant_message: assistant,
        },
        reply,
        token,
    ))
}

pub async fn regenerate(
    state: &SharedState,
    user: &UserRow,
    input: RegenerateInput,
) -> ApiResult<Response> {
    ensure_plan(user)?;
    let conversation =
        conversation_service::require(state, &user.id, &input.conversation_id).await?;
    let previous = messages::last(&state.db, &conversation.id).await?;
    let replaced = previous
        .as_ref()
        .filter(|message| message.role == MessageRole::Assistant.as_str())
        .map(|message| message.id.clone());
    let prompt_exists = match &replaced {
        Some(_) => true,
        None => previous
            .as_ref()
            .is_some_and(|message| message.role == MessageRole::User.as_str()),
    };
    if !prompt_exists {
        return Err(ApiError::Validation(
            "There is no message to respond to.".into(),
        ));
    }
    let token = state.generations.begin(&conversation.id)?;
    let assistant = messages::insert(
        &state.db,
        &conversation.id,
        MessageRole::Assistant,
        "",
        Some(PUBLIC_MODEL_ID),
        MessageStatus::Streaming,
    )
    .await?;
    let mut excluded = vec![assistant.id.as_str()];
    if let Some(id) = replaced.as_deref() {
        excluded.push(id);
    }
    let started = Instant::now();
    let reply = match open_for(state, user, &conversation, &excluded, input.style, started).await {
        Ok(reply) => reply,
        Err(error) => {
            record_rejection(state, &user.id, Some(&conversation.id), started, &error).await;
            messages::delete(&state.db, &assistant.id).await?;
            state.generations.finish(&conversation.id);
            return Err(error);
        }
    };
    if let Some(id) = replaced {
        messages::delete(&state.db, &id).await?;
    }
    conversations::touch(&state.db, &conversation.id, PUBLIC_MODEL_ID).await?;
    let conversation = conversation_service::require(state, &user.id, &conversation.id).await?;
    Ok(stream(
        state,
        GenerationStarted {
            conversation,
            user_message: None,
            assistant_message: assistant,
        },
        reply,
        token,
    ))
}

pub async fn stop(state: &SharedState, user_id: &str, conversation_id: &str) -> ApiResult<bool> {
    conversation_service::require(state, user_id, conversation_id).await?;
    Ok(state.generations.cancel(conversation_id))
}

fn ensure_plan(user: &UserRow) -> ApiResult<()> {
    if user.active_plan().is_none() {
        return Err(ApiError::PlanRequired(
            "Subscribe to a plan to start chatting with Solis.".into(),
        ));
    }
    Ok(())
}

async fn open_for(
    state: &SharedState,
    user: &UserRow,
    conversation: &ConversationDto,
    excluded: &[&str],
    style: ResponseStyle,
    started: Instant,
) -> ApiResult<OpenReply> {
    let body = build_request(state, &user.id, conversation, excluded, style).await?;
    open_reply(state, user, &body, Some(&conversation.id), started).await
}

async fn build_request(
    state: &SharedState,
    user_id: &str,
    conversation: &ConversationDto,
    excluded: &[&str],
    style: ResponseStyle,
) -> ApiResult<Value> {
    let history = messages::list(&state.db, &conversation.id).await?;
    let mut files = file_sections(state, &conversation.id).await?;
    let turns: Vec<ChatTurn> = history
        .into_iter()
        .filter(|message| !excluded.contains(&message.id.as_str()))
        .map(|message| {
            let sections = files.remove(&message.id).unwrap_or_default();
            let content = [message.content.clone()]
                .into_iter()
                .chain(sections)
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n");
            (message, content)
        })
        .filter(|(message, content)| {
            message.status != MessageStatus::Error.as_str() || !content.is_empty()
        })
        .map(|(message, content)| ChatTurn {
            role: if message.role == MessageRole::User.as_str() {
                MessageRole::User
            } else {
                MessageRole::Assistant
            },
            content,
        })
        .collect();
    let project = match conversation.project_id.as_deref() {
        Some(project_id) => projects::instructions_for(&state.db, project_id).await?,
        None => None,
    };
    let enabled_plugins = plugins::enabled(&state.db, user_id).await?;
    let preferences = settings_service::get(state, user_id).await?;
    let system = build_system_prompt(PromptContext {
        style,
        project: project
            .as_ref()
            .map(|(name, instructions)| (name.as_str(), instructions.as_str())),
        plugins: &enabled_plugins,
        ai: &preferences.ai,
        code: &preferences.code,
    });
    let platform_chars = GLOBAL_INSTRUCTIONS.chars().count();
    let budget = CONTEXT_CHARS
        .saturating_sub(system.chars().count() + platform_chars)
        .max(MIN_TURN_CHARS);
    let turns = fit_to_budget(turns, budget);
    if turns.is_empty() {
        return Err(ApiError::Validation(
            "There is no message to respond to.".into(),
        ));
    }
    Ok(json!({
        "system": system,
        "messages": turns
            .into_iter()
            .map(|turn| json!({ "role": turn.role.as_str(), "content": turn.content }))
            .collect::<Vec<_>>(),
    }))
}

async fn file_sections(
    state: &SharedState,
    conversation_id: &str,
) -> ApiResult<HashMap<String, Vec<String>>> {
    let largest = attachments::largest_group(&state.db, conversation_id).await?;
    if largest == 0 {
        return Ok(HashMap::new());
    }
    let per_file = (CONTEXT_CHARS as i64 / largest).max(MIN_FILE_EXCERPT_CHARS);
    let mut sections: HashMap<String, Vec<String>> = HashMap::new();
    for file in attachments::excerpts(&state.db, conversation_id, per_file).await? {
        let mut section = format!("<file name=\"{}\">\n{}\n</file>", file.name, file.excerpt);
        if file.chars > per_file {
            section.push_str(&format!(
                "\n[Only the first {} of {} characters of {} are included because the file is very large.]",
                per_file, file.chars, file.name
            ));
        }
        sections.entry(file.message_id).or_default().push(section);
    }
    Ok(sections)
}

fn stream(
    state: &SharedState,
    started: GenerationStarted,
    reply: OpenReply,
    token: CancellationToken,
) -> Response {
    let (sender, receiver) = mpsc::channel::<Result<Bytes, Infallible>>(256);
    let _ = sender.try_send(Ok(started_frame(&started)));
    let job = Job {
        conversation: started.conversation.clone(),
        assistant_id: started.assistant_message.id.clone(),
        token,
        sender,
    };
    tokio::spawn(generate(state.clone(), job, reply));
    Response::builder()
        .header(CONTENT_TYPE, "text/event-stream")
        .header(CACHE_CONTROL, "no-cache, no-store")
        .header("x-accel-buffering", "no")
        .body(Body::from_stream(ReceiverStream::new(receiver)))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

async fn generate(state: SharedState, job: Job, reply: OpenReply) {
    let mut partial = String::new();
    let mut last_save = Instant::now();
    let outcome = read_text(&state, reply, &job.token, |text| {
        partial.push_str(&text);
        let _ = job
            .sender
            .try_send(Ok(event_frame(&StreamEvent::Delta { text })));
        if last_save.elapsed() >= SAVE_INTERVAL {
            last_save = Instant::now();
            let pool = state.db.clone();
            let id = job.assistant_id.clone();
            let snapshot = partial.clone();
            tokio::spawn(async move {
                if let Err(error) = messages::save_progress(&pool, &id, &snapshot).await {
                    tracing::warn!("could not save streaming progress: {error}");
                }
            });
        }
    })
    .await;

    let (content, status, error) = match outcome {
        TextOutcome::Completed(content) => (content, MessageStatus::Complete, None),
        TextOutcome::Cancelled(content) => (content, MessageStatus::Stopped, None),
        TextOutcome::Failed(content, error) => (content, MessageStatus::Error, Some(error)),
    };
    if let Err(save_error) = messages::finalize(
        &state.db,
        &job.assistant_id,
        &content,
        status,
        error.as_deref(),
    )
    .await
    {
        tracing::error!("could not save the reply: {save_error}");
    }
    state.generations.finish(&job.conversation.id);

    let message = messages::find(&state.db, &job.assistant_id)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| MessageDto {
            id: job.assistant_id.clone(),
            conversation_id: job.conversation.id.clone(),
            role: MessageRole::Assistant.as_str().to_string(),
            content: content.clone(),
            model: Some(PUBLIC_MODEL_ID.to_string()),
            status: status.as_str().to_string(),
            error: error.clone(),
            created_at: crate::db::now_millis(),
            attachments: Vec::new(),
        });
    let event = match status {
        MessageStatus::Complete => StreamEvent::Completed { message },
        MessageStatus::Stopped => StreamEvent::Stopped { message },
        _ => StreamEvent::Failed {
            message,
            error: error.unwrap_or_else(|| "The reply failed.".into()),
        },
    };
    let _ = job.sender.send(Ok(event_frame(&event))).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_server_sent_events() {
        let event = StreamEvent::Delta { text: "Hi".into() };
        let text = String::from_utf8(event_frame(&event).to_vec()).unwrap();
        assert_eq!(text, "data: {\"type\":\"delta\",\"text\":\"Hi\"}\n\n");
    }
}
