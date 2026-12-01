use sqlx::SqlitePool;

use crate::db::now_millis;
use crate::error::ApiResult as AppResult;
use crate::security::new_id;
use crate::workspace::models::attachment::{AttachmentDto, AttachmentExcerpt, MessageAttachment};

pub async fn insert_pending(
    pool: &SqlitePool,
    user_id: &str,
    name: &str,
    size: i64,
    language: &str,
    content: &str,
) -> AppResult<AttachmentDto> {
    let id = new_id();
    sqlx::query(
        "INSERT INTO message_attachments (id, user_id, message_id, name, size, language, content, created_at) \
         VALUES (?, ?, NULL, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(user_id)
    .bind(name)
    .bind(size)
    .bind(language)
    .bind(content)
    .bind(now_millis())
    .execute(pool)
    .await?;
    Ok(AttachmentDto {
        id,
        name: name.to_string(),
        size,
        language: language.to_string(),
    })
}

pub async fn discard_pending(pool: &SqlitePool, user_id: &str, id: &str) -> AppResult<bool> {
    let result = sqlx::query(
        "DELETE FROM message_attachments WHERE id = ? AND user_id = ? AND message_id IS NULL",
    )
    .bind(id)
    .bind(user_id)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn pending(
    pool: &SqlitePool,
    user_id: &str,
    ids: &[String],
) -> AppResult<Vec<AttachmentDto>> {
    let mut found = Vec::with_capacity(ids.len());
    for id in ids {
        let row: Option<AttachmentDto> = sqlx::query_as(
            "SELECT id, name, size, language FROM message_attachments \
             WHERE id = ? AND user_id = ? AND message_id IS NULL",
        )
        .bind(id)
        .bind(user_id)
        .fetch_optional(pool)
        .await?;
        if let Some(row) = row {
            found.push(row);
        }
    }
    Ok(found)
}

pub async fn link(
    pool: &SqlitePool,
    user_id: &str,
    message_id: &str,
    ids: &[String],
) -> AppResult<()> {
    for id in ids {
        sqlx::query(
            "UPDATE message_attachments SET message_id = ? \
             WHERE id = ? AND user_id = ? AND message_id IS NULL",
        )
        .bind(message_id)
        .bind(id)
        .bind(user_id)
        .execute(pool)
        .await?;
    }
    Ok(())
}

pub async fn unlink(pool: &SqlitePool, message_id: &str) -> AppResult<()> {
    sqlx::query("UPDATE message_attachments SET message_id = NULL WHERE message_id = ?")
        .bind(message_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn for_conversation(
    pool: &SqlitePool,
    conversation_id: &str,
) -> AppResult<Vec<MessageAttachment>> {
    Ok(sqlx::query_as(
        "SELECT a.message_id, a.id, a.name, a.size, a.language \
         FROM message_attachments a JOIN messages m ON m.id = a.message_id \
         WHERE m.conversation_id = ? ORDER BY a.created_at ASC",
    )
    .bind(conversation_id)
    .fetch_all(pool)
    .await?)
}

pub async fn excerpts(
    pool: &SqlitePool,
    conversation_id: &str,
    max_chars: i64,
) -> AppResult<Vec<AttachmentExcerpt>> {
    Ok(sqlx::query_as(
        "SELECT a.message_id, a.name, LENGTH(a.content) AS chars, SUBSTR(a.content, 1, ?) AS excerpt \
         FROM message_attachments a JOIN messages m ON m.id = a.message_id \
         WHERE m.conversation_id = ? ORDER BY a.created_at ASC",
    )
    .bind(max_chars)
    .bind(conversation_id)
    .fetch_all(pool)
    .await?)
}

pub async fn largest_group(pool: &SqlitePool, conversation_id: &str) -> AppResult<i64> {
    Ok(sqlx::query_scalar(
        "SELECT COALESCE(MAX(total), 0) FROM ( \
           SELECT COUNT(*) AS total FROM message_attachments a JOIN messages m ON m.id = a.message_id \
           WHERE m.conversation_id = ? GROUP BY a.message_id)",
    )
    .bind(conversation_id)
    .fetch_one(pool)
    .await?)
}

pub async fn purge_stale_pending(pool: &SqlitePool, older_than: i64) -> AppResult<u64> {
    let result =
        sqlx::query("DELETE FROM message_attachments WHERE message_id IS NULL AND created_at < ?")
            .bind(older_than)
            .execute(pool)
            .await?;
    Ok(result.rows_affected())
}
