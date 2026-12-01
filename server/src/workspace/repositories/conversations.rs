use sqlx::SqlitePool;

use crate::db::now_millis;
use crate::error::ApiResult as AppResult;
use crate::workspace::models::artifact::ArtifactSource;
use crate::workspace::models::conversation::ConversationDto;

const COLUMNS: &str = "id, title, project_id, model, \
    (SELECT m.status FROM messages m WHERE m.conversation_id = conversations.id \
     ORDER BY m.seq DESC LIMIT 1) AS last_status, pinned_at, created_at, updated_at";

pub async fn list(pool: &SqlitePool, user_id: &str) -> AppResult<Vec<ConversationDto>> {
    let query = format!(
        "SELECT {COLUMNS} FROM conversations WHERE user_id = ? \
         ORDER BY pinned_at IS NULL, pinned_at DESC, updated_at DESC"
    );
    Ok(sqlx::query_as(&query).bind(user_id).fetch_all(pool).await?)
}

pub async fn find(
    pool: &SqlitePool,
    user_id: &str,
    id: &str,
) -> AppResult<Option<ConversationDto>> {
    let query = format!("SELECT {COLUMNS} FROM conversations WHERE id = ? AND user_id = ?");
    Ok(sqlx::query_as(&query)
        .bind(id)
        .bind(user_id)
        .fetch_optional(pool)
        .await?)
}

pub async fn create(
    pool: &SqlitePool,
    id: &str,
    user_id: &str,
    title: &str,
    project_id: Option<&str>,
    model: &str,
) -> AppResult<ConversationDto> {
    let now = now_millis();
    let conversation = ConversationDto {
        id: id.to_string(),
        title: title.to_string(),
        project_id: project_id.map(str::to_string),
        model: Some(model.to_string()),
        last_status: None,
        pinned_at: None,
        created_at: now,
        updated_at: now,
    };
    sqlx::query(
        "INSERT INTO conversations (id, user_id, project_id, title, model, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&conversation.id)
    .bind(user_id)
    .bind(&conversation.project_id)
    .bind(&conversation.title)
    .bind(&conversation.model)
    .bind(now)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(conversation)
}

pub async fn rename(pool: &SqlitePool, user_id: &str, id: &str, title: &str) -> AppResult<bool> {
    let result = sqlx::query("UPDATE conversations SET title = ? WHERE id = ? AND user_id = ?")
        .bind(title)
        .bind(id)
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn set_pinned(
    pool: &SqlitePool,
    user_id: &str,
    id: &str,
    pinned_at: Option<i64>,
) -> AppResult<bool> {
    let result = sqlx::query("UPDATE conversations SET pinned_at = ? WHERE id = ? AND user_id = ?")
        .bind(pinned_at)
        .bind(id)
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn set_project(
    pool: &SqlitePool,
    user_id: &str,
    id: &str,
    project_id: Option<&str>,
) -> AppResult<bool> {
    let result =
        sqlx::query("UPDATE conversations SET project_id = ? WHERE id = ? AND user_id = ?")
            .bind(project_id)
            .bind(id)
            .bind(user_id)
            .execute(pool)
            .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn touch(pool: &SqlitePool, id: &str, model: &str) -> AppResult<()> {
    sqlx::query("UPDATE conversations SET updated_at = ?, model = ? WHERE id = ?")
        .bind(now_millis())
        .bind(model)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn delete(pool: &SqlitePool, user_id: &str, id: &str) -> AppResult<bool> {
    let result = sqlx::query("DELETE FROM conversations WHERE id = ? AND user_id = ?")
        .bind(id)
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn delete_all(pool: &SqlitePool, user_id: &str) -> AppResult<u64> {
    let result = sqlx::query("DELETE FROM conversations WHERE user_id = ?")
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected())
}

#[derive(sqlx::FromRow)]
pub struct SearchRow {
    pub id: String,
    pub title: String,
    pub updated_at: i64,
    pub matched_content: Option<String>,
}

pub async fn search(
    pool: &SqlitePool,
    user_id: &str,
    pattern: &str,
    limit: i64,
) -> AppResult<Vec<SearchRow>> {
    Ok(sqlx::query_as(
        "SELECT c.id, c.title, c.updated_at, \
           (SELECT m.content FROM messages m WHERE m.conversation_id = c.id \
              AND m.content LIKE ? ESCAPE '\\' ORDER BY m.seq LIMIT 1) AS matched_content \
         FROM conversations c \
         WHERE c.user_id = ? AND (c.title LIKE ? ESCAPE '\\' OR EXISTS ( \
           SELECT 1 FROM messages m WHERE m.conversation_id = c.id AND m.content LIKE ? ESCAPE '\\')) \
         ORDER BY c.updated_at DESC LIMIT ?",
    )
    .bind(pattern)
    .bind(user_id)
    .bind(pattern)
    .bind(pattern)
    .bind(limit)
    .fetch_all(pool)
    .await?)
}

pub async fn artifact_sources(
    pool: &SqlitePool,
    user_id: &str,
    limit: i64,
) -> AppResult<Vec<ArtifactSource>> {
    Ok(sqlx::query_as(
        "SELECT m.id AS message_id, m.content, m.created_at, c.id AS conversation_id, \
           c.title AS conversation_title \
         FROM messages m JOIN conversations c ON c.id = m.conversation_id \
         WHERE c.user_id = ? AND m.role = 'assistant' AND m.status <> 'streaming' \
           AND instr(m.content, '```') > 0 \
         ORDER BY m.created_at DESC LIMIT ?",
    )
    .bind(user_id)
    .bind(limit)
    .fetch_all(pool)
    .await?)
}
