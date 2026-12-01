use sqlx::SqlitePool;

use crate::db::now_millis;
use crate::error::ApiResult as AppResult;
use crate::security::new_id;
use crate::workspace::models::plugin::PluginDto;

const COLUMNS: &str = "id, name, description, instructions, enabled, created_at, updated_at";

pub async fn list(pool: &SqlitePool, user_id: &str) -> AppResult<Vec<PluginDto>> {
    let query = format!("SELECT {COLUMNS} FROM plugins WHERE user_id = ? ORDER BY created_at ASC");
    Ok(sqlx::query_as(&query).bind(user_id).fetch_all(pool).await?)
}

pub async fn find(pool: &SqlitePool, user_id: &str, id: &str) -> AppResult<Option<PluginDto>> {
    let query = format!("SELECT {COLUMNS} FROM plugins WHERE id = ? AND user_id = ?");
    Ok(sqlx::query_as(&query)
        .bind(id)
        .bind(user_id)
        .fetch_optional(pool)
        .await?)
}

pub async fn enabled(pool: &SqlitePool, user_id: &str) -> AppResult<Vec<PluginDto>> {
    let query = format!(
        "SELECT {COLUMNS} FROM plugins WHERE user_id = ? AND enabled = 1 ORDER BY created_at ASC"
    );
    Ok(sqlx::query_as(&query).bind(user_id).fetch_all(pool).await?)
}

pub async fn create(
    pool: &SqlitePool,
    user_id: &str,
    name: &str,
    description: &str,
    instructions: &str,
) -> AppResult<String> {
    let id = new_id();
    let now = now_millis();
    sqlx::query(
        "INSERT INTO plugins (id, user_id, name, description, instructions, enabled, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, 1, ?, ?)",
    )
    .bind(&id)
    .bind(user_id)
    .bind(name)
    .bind(description)
    .bind(instructions)
    .bind(now)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(id)
}

pub async fn update(
    pool: &SqlitePool,
    user_id: &str,
    id: &str,
    name: &str,
    description: &str,
    instructions: &str,
) -> AppResult<bool> {
    let result = sqlx::query(
        "UPDATE plugins SET name = ?, description = ?, instructions = ?, updated_at = ? \
         WHERE id = ? AND user_id = ?",
    )
    .bind(name)
    .bind(description)
    .bind(instructions)
    .bind(now_millis())
    .bind(id)
    .bind(user_id)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn set_enabled(
    pool: &SqlitePool,
    user_id: &str,
    id: &str,
    enabled: bool,
) -> AppResult<bool> {
    let result =
        sqlx::query("UPDATE plugins SET enabled = ?, updated_at = ? WHERE id = ? AND user_id = ?")
            .bind(enabled)
            .bind(now_millis())
            .bind(id)
            .bind(user_id)
            .execute(pool)
            .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn delete(pool: &SqlitePool, user_id: &str, id: &str) -> AppResult<bool> {
    let result = sqlx::query("DELETE FROM plugins WHERE id = ? AND user_id = ?")
        .bind(id)
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}
