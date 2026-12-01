use serde::{Deserialize, Serialize};

use super::attachment::AttachmentDto;

#[derive(Clone, Debug, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct ConversationDto {
    pub id: String,
    pub title: String,
    pub project_id: Option<String>,
    pub model: Option<String>,
    pub last_status: Option<String>,
    pub pinned_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageRole {
    User,
    Assistant,
}

impl MessageRole {
    pub fn as_str(self) -> &'static str {
        match self {
            MessageRole::User => "user",
            MessageRole::Assistant => "assistant",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageStatus {
    Complete,
    Streaming,
    Stopped,
    Error,
}

impl MessageStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            MessageStatus::Complete => "complete",
            MessageStatus::Streaming => "streaming",
            MessageStatus::Stopped => "stopped",
            MessageStatus::Error => "error",
        }
    }
}

#[derive(Clone, Debug, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct MessageDto {
    pub id: String,
    pub conversation_id: String,
    pub role: String,
    pub content: String,
    pub model: Option<String>,
    pub status: String,
    pub error: Option<String>,
    pub created_at: i64,
    #[sqlx(skip)]
    pub attachments: Vec<AttachmentDto>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationDetail {
    pub conversation: ConversationDto,
    pub messages: Vec<MessageDto>,
    pub generating: bool,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    pub conversation_id: String,
    pub title: String,
    pub snippet: String,
    pub updated_at: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResponseStyle {
    #[default]
    Auto,
    Concise,
    Detailed,
    Creative,
}

impl ResponseStyle {
    pub fn as_str(self) -> &'static str {
        match self {
            ResponseStyle::Auto => "auto",
            ResponseStyle::Concise => "concise",
            ResponseStyle::Detailed => "detailed",
            ResponseStyle::Creative => "creative",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "concise" => ResponseStyle::Concise,
            "detailed" => ResponseStyle::Detailed,
            "creative" => ResponseStyle::Creative,
            _ => ResponseStyle::Auto,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendMessageInput {
    pub conversation_id: Option<String>,
    pub project_id: Option<String>,
    pub content: String,
    pub model: String,
    pub style: ResponseStyle,
    #[serde(default)]
    pub attachment_ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegenerateInput {
    pub conversation_id: String,
    pub model: String,
    pub style: ResponseStyle,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerationStarted {
    pub conversation: ConversationDto,
    pub user_message: Option<MessageDto>,
    pub assistant_message: MessageDto,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum StreamEvent {
    Delta { text: String },
    Completed { message: MessageDto },
    Stopped { message: MessageDto },
    Failed { message: MessageDto, error: String },
}
