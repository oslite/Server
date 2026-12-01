use sqlx::SqlitePool;

use crate::db::now_millis;
use crate::error::ApiResult as AppResult;
use crate::security::new_id;
use crate::workspace::models::conversation::{MessageDto, MessageRole, MessageStatus};

const COLUMNS: &str = "id, conversation_id, role, content, model, status, error, created_at";

pub async fn list(pool: &SqlitePool, conversation_id: &str) -> AppResult<Vec<MessageDto>> {
    let query =
        format!("SELECT {COLUMNS} FROM messages WHERE conversation_id = ? ORDER BY seq ASC");
    Ok(sqlx::query_as(&query)
        .bind(conversation_id)
        .fetch_all(pool)
        .await?)
}

pub async fn find(pool: &SqlitePool, id: &str) -> AppResult<Option<MessageDto>> {
    let query = format!("SELECT {COLUMNS} FROM messages WHERE id = ?");
    Ok(sqlx::query_as(&query).bind(id).fetch_optional(pool).await?)
}

pub async fn last(pool: &SqlitePool, conversation_id: &str) -> AppResult<Option<MessageDto>> {
    let query = format!(
        "SELECT {COLUMNS} FROM messages WHERE conversation_id = ? ORDER BY seq DESC LIMIT 1"
    );
    Ok(sqlx::query_as(&query)
        .bind(conversation_id)
        .fetch_optional(pool)
        .await?)
}

pub async fn insert(
    pool: &SqlitePool,
    conversation_id: &str,
    role: MessageRole,
    content: &str,
    model: Option<&str>,
    status: MessageStatus,
) -> AppResult<MessageDto> {
    let message = MessageDto {
        id: new_id(),
        conversation_id: conversation_id.to_string(),
        role: role.as_str().to_string(),
        content: content.to_string(),
        model: model.map(str::to_string),
        status: status.as_str().to_string(),
        error: None,
        created_at: now_millis(),
        attachments: Vec::new(),
    };
    sqlx::query(
        "INSERT INTO messages (id, conversation_id, seq, role, content, model, status, created_at) \
         VALUES (?, ?, (SELECT COALESCE(MAX(seq), 0) + 1 FROM messages WHERE conversation_id = ?), \
         ?, ?, ?, ?, ?)",
    )
    .bind(&message.id)
    .bind(conversation_id)
    .bind(conversation_id)
    .bind(&message.role)
    .bind(&message.content)
    .bind(&message.model)
    .bind(&message.status)
    .bind(message.created_at)
    .execute(pool)
    .await?;
    Ok(message)
}

pub async fn save_progress(pool: &SqlitePool, id: &str, content: &str) -> AppResult<()> {
    sqlx::query("UPDATE messages SET content = ? WHERE id = ? AND status = 'streaming'")
        .bind(content)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn finalize(
    pool: &SqlitePool,
    id: &str,
    content: &str,
    status: MessageStatus,
    error: Option<&str>,
) -> AppResult<()> {
    sqlx::query("UPDATE messages SET content = ?, status = ?, error = ? WHERE id = ?")
        .bind(content)
        .bind(status.as_str())
        .bind(error)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn delete(pool: &SqlitePool, id: &str) -> AppResult<()> {
    sqlx::query("DELETE FROM messages WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn mark_interrupted(pool: &SqlitePool) -> AppResult<u64> {
    let result = sqlx::query("UPDATE messages SET status = 'stopped' WHERE status = 'streaming'")
        .execute(pool)
        .await?;
    Ok(result.rows_affected())
}
