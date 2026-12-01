use std::collections::HashMap;

use crate::db::now_millis;
use crate::error::{ApiError as AppError, ApiResult as AppResult};
use crate::state::ServerState as AppState;
use crate::workspace::models::attachment::AttachmentDto;
use crate::workspace::models::conversation::{ConversationDetail, ConversationDto, SearchHit};
use crate::workspace::repositories::{attachments, conversations, messages, projects};
use crate::workspace::text::{escape_like, snippet_around, truncate_chars};
use crate::workspace::validation::required_text;

pub async fn list(state: &AppState, user_id: &str) -> AppResult<Vec<ConversationDto>> {
    conversations::list(&state.db, user_id).await
}

pub async fn require(state: &AppState, user_id: &str, id: &str) -> AppResult<ConversationDto> {
    conversations::find(&state.db, user_id, id)
        .await?
        .ok_or_else(|| AppError::NotFound("That conversation no longer exists.".into()))
}

pub async fn detail(state: &AppState, user_id: &str, id: &str) -> AppResult<ConversationDetail> {
    let conversation = require(state, user_id, id).await?;
    let mut messages = messages::list(&state.db, &conversation.id).await?;
    let mut files: HashMap<String, Vec<AttachmentDto>> = HashMap::new();
    for file in attachments::for_conversation(&state.db, &conversation.id).await? {
        files
            .entry(file.message_id)
            .or_default()
            .push(AttachmentDto {
                id: file.id,
                name: file.name,
                size: file.size,
                language: file.language,
            });
    }
    for message in &mut messages {
        if let Some(list) = files.remove(&message.id) {
            message.attachments = list;
        }
    }
    Ok(ConversationDetail {
        generating: state.generations.is_active(&conversation.id),
        conversation,
        messages,
    })
}

pub async fn rename(
    state: &AppState,
    user_id: &str,
    id: &str,
    title: &str,
) -> AppResult<ConversationDto> {
    let title = required_text(title, "Title", 120)?;
    if !conversations::rename(&state.db, user_id, id, &title).await? {
        return Err(AppError::NotFound(
            "That conversation no longer exists.".into(),
        ));
    }
    require(state, user_id, id).await
}

pub async fn set_pinned(
    state: &AppState,
    user_id: &str,
    id: &str,
    pinned: bool,
) -> AppResult<ConversationDto> {
    let pinned_at = pinned.then(now_millis);
    if !conversations::set_pinned(&state.db, user_id, id, pinned_at).await? {
        return Err(AppError::NotFound(
            "That conversation no longer exists.".into(),
        ));
    }
    require(state, user_id, id).await
}

pub async fn move_to_project(
    state: &AppState,
    user_id: &str,
    id: &str,
    project_id: Option<&str>,
) -> AppResult<ConversationDto> {
    if let Some(project_id) = project_id {
        if projects::find(&state.db, user_id, project_id)
            .await?
            .is_none()
        {
            return Err(AppError::NotFound("That project no longer exists.".into()));
        }
    }
    if !conversations::set_project(&state.db, user_id, id, project_id).await? {
        return Err(AppError::NotFound(
            "That conversation no longer exists.".into(),
        ));
    }
    require(state, user_id, id).await
}

pub async fn delete(state: &AppState, user_id: &str, id: &str) -> AppResult<()> {
    require(state, user_id, id).await?;
    state.generations.cancel(id);
    state.generations.finish(id);
    conversations::delete(&state.db, user_id, id).await?;
    Ok(())
}

pub async fn delete_all(state: &AppState, user_id: &str) -> AppResult<u64> {
    for conversation in conversations::list(&state.db, user_id).await? {
        state.generations.cancel(&conversation.id);
        state.generations.finish(&conversation.id);
    }
    conversations::delete_all(&state.db, user_id).await
}

pub async fn search(state: &AppState, user_id: &str, query: &str) -> AppResult<Vec<SearchHit>> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let query = truncate_chars(query, 100);
    let rows = conversations::search(&state.db, user_id, &escape_like(&query), 30).await?;
    Ok(rows
        .into_iter()
        .map(|row| SearchHit {
            snippet: row
                .matched_content
                .as_deref()
                .map(|content| snippet_around(content, &query, 60))
                .unwrap_or_default(),
            conversation_id: row.id,
            title: row.title,
            updated_at: row.updated_at,
        })
        .collect())
}
