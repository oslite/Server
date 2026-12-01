use serde::Serialize;

#[derive(Clone, Debug, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentDto {
    pub id: String,
    pub name: String,
    pub size: i64,
    pub language: String,
}

#[derive(Debug, sqlx::FromRow)]
pub struct MessageAttachment {
    pub message_id: String,
    pub id: String,
    pub name: String,
    pub size: i64,
    pub language: String,
}

#[derive(Debug, sqlx::FromRow)]
pub struct AttachmentExcerpt {
    pub message_id: String,
    pub name: String,
    pub chars: i64,
    pub excerpt: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RejectedFile {
    pub name: String,
    pub reason: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachResult {
    pub attachments: Vec<AttachmentDto>,
    pub rejected: Vec<RejectedFile>,
}
