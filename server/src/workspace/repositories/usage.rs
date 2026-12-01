use sqlx::SqlitePool;

use crate::error::ApiResult as AppResult;

#[derive(Debug, sqlx::FromRow)]
pub struct MessageTotals {
    pub sent: i64,
    pub responses: i64,
    pub failed: i64,
    pub characters: i64,
    pub first_activity: Option<i64>,
}

pub async fn conversation_count(pool: &SqlitePool, user_id: &str) -> AppResult<i64> {
    Ok(
        sqlx::query_scalar("SELECT COUNT(*) FROM conversations WHERE user_id = ?")
            .bind(user_id)
            .fetch_one(pool)
            .await?,
    )
}

pub async fn message_totals(pool: &SqlitePool, user_id: &str) -> AppResult<MessageTotals> {
    Ok(sqlx::query_as(
        "SELECT \
           COALESCE(SUM(CASE WHEN m.role = 'user' THEN 1 ELSE 0 END), 0) AS sent, \
           COALESCE(SUM(CASE WHEN m.role = 'assistant' AND m.status IN ('complete', 'stopped') THEN 1 ELSE 0 END), 0) AS responses, \
           COALESCE(SUM(CASE WHEN m.role = 'assistant' AND m.status = 'error' THEN 1 ELSE 0 END), 0) AS failed, \
           COALESCE(SUM(CASE WHEN m.role = 'assistant' THEN LENGTH(m.content) ELSE 0 END), 0) AS characters, \
           MIN(m.created_at) AS first_activity \
         FROM messages m JOIN conversations c ON c.id = m.conversation_id \
         WHERE c.user_id = ?",
    )
    .bind(user_id)
    .fetch_one(pool)
    .await?)
}

pub async fn responses_by_model(
    pool: &SqlitePool,
    user_id: &str,
    limit: i64,
) -> AppResult<Vec<(String, i64)>> {
    Ok(sqlx::query_as(
        "SELECT m.model, COUNT(*) AS responses \
         FROM messages m JOIN conversations c ON c.id = m.conversation_id \
         WHERE c.user_id = ? AND m.role = 'assistant' AND m.model IS NOT NULL \
         GROUP BY m.model ORDER BY responses DESC, m.model ASC LIMIT ?",
    )
    .bind(user_id)
    .bind(limit)
    .fetch_all(pool)
    .await?)
}

pub async fn messages_per_day(
    pool: &SqlitePool,
    user_id: &str,
    offset_ms: i64,
    since: i64,
) -> AppResult<Vec<(i64, i64)>> {
    Ok(sqlx::query_as(
        "SELECT (m.created_at + ?) / 86400000 AS day, COUNT(*) AS messages \
         FROM messages m JOIN conversations c ON c.id = m.conversation_id \
         WHERE c.user_id = ? AND m.role = 'user' AND m.created_at >= ? \
         GROUP BY day ORDER BY day ASC",
    )
    .bind(offset_ms)
    .bind(user_id)
    .bind(since)
    .fetch_all(pool)
    .await?)
}
