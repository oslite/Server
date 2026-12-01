use serde::Serialize;

#[derive(Debug, sqlx::FromRow)]
pub struct ArtifactSource {
    pub message_id: String,
    pub content: String,
    pub created_at: i64,
    pub conversation_id: String,
    pub conversation_title: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactDto {
    pub id: String,
    pub language: String,
    pub code: String,
    pub line_count: usize,
    pub message_id: String,
    pub conversation_id: String,
    pub conversation_title: String,
    pub created_at: i64,
}
