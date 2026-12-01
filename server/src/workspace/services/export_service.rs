use std::collections::HashSet;

use serde::Serialize;

use crate::error::{ApiError as AppError, ApiResult as AppResult};
use crate::state::ServerState as AppState;
use crate::workspace::files::format_size;
use crate::workspace::models::conversation::{ConversationDetail, MessageRole};
use crate::workspace::services::conversation_service;
use crate::workspace::text::sanitize_filename;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportedFile {
    pub file_name: String,
    pub markdown: String,
}

pub async fn export_markdown(
    state: &AppState,
    user_id: &str,
    conversation_id: &str,
) -> AppResult<ExportedFile> {
    let detail = conversation_service::detail(state, user_id, conversation_id).await?;
    Ok(ExportedFile {
        file_name: format!("{}.md", sanitize_filename(&detail.conversation.title)),
        markdown: render_markdown(&detail),
    })
}

pub async fn export_all(state: &AppState, user_id: &str) -> AppResult<Vec<ExportedFile>> {
    let conversations = conversation_service::list(state, user_id).await?;
    if conversations.is_empty() {
        return Err(AppError::Validation(
            "There are no chats to export yet.".into(),
        ));
    }
    let mut used = HashSet::new();
    let mut files = Vec::with_capacity(conversations.len());
    for conversation in &conversations {
        let detail = conversation_service::detail(state, user_id, &conversation.id).await?;
        let base = sanitize_filename(&detail.conversation.title);
        let mut name = format!("{base}.md");
        let mut counter = 2;
        while !used.insert(name.to_lowercase()) {
            name = format!("{base} ({counter}).md");
            counter += 1;
        }
        files.push(ExportedFile {
            file_name: name,
            markdown: render_markdown(&detail),
        });
    }
    Ok(files)
}

fn render_markdown(detail: &ConversationDetail) -> String {
    let mut output = format!("# {}\n\n", detail.conversation.title);
    for message in &detail.messages {
        if message.content.trim().is_empty() && message.attachments.is_empty() {
            continue;
        }
        let speaker = if message.role == MessageRole::User.as_str() {
            "You"
        } else {
            "Solis"
        };
        output.push_str(&format!("### {speaker}\n\n"));
        for file in &message.attachments {
            output.push_str(&format!(
                "_Attached: {} ({})_\n\n",
                file.name,
                format_size(file.size)
            ));
        }
        if !message.content.trim().is_empty() {
            output.push_str(&format!("{}\n\n", message.content.trim()));
        }
    }
    output
}
