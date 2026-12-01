use sqlx::SqlitePool;

use crate::db::now_millis;
use crate::error::ApiResult as AppResult;
use crate::security::new_id;
use crate::workspace::models::project::ProjectDto;

const SELECT: &str = "SELECT p.id, p.name, p.description, p.instructions, \
    (SELECT COUNT(*) FROM conversations c WHERE c.project_id = p.id) AS conversation_count, \
    p.created_at, p.updated_at FROM projects p";

pub async fn list(pool: &SqlitePool, user_id: &str) -> AppResult<Vec<ProjectDto>> {
    let query = format!("{SELECT} WHERE p.user_id = ? ORDER BY p.updated_at DESC");
    Ok(sqlx::query_as(&query).bind(user_id).fetch_all(pool).await?)
}

pub async fn find(pool: &SqlitePool, user_id: &str, id: &str) -> AppResult<Option<ProjectDto>> {
    let query = format!("{SELECT} WHERE p.id = ? AND p.user_id = ?");
    Ok(sqlx::query_as(&query)
        .bind(id)
        .bind(user_id)
        .fetch_optional(pool)
        .await?)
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
        "INSERT INTO projects (id, user_id, name, description, instructions, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?)",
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
        "UPDATE projects SET name = ?, description = ?, instructions = ?, updated_at = ? \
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

pub async fn delete(pool: &SqlitePool, user_id: &str, id: &str) -> AppResult<bool> {
    let result = sqlx::query("DELETE FROM projects WHERE id = ? AND user_id = ?")
        .bind(id)
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn instructions_for(pool: &SqlitePool, id: &str) -> AppResult<Option<(String, String)>> {
    Ok(
        sqlx::query_as("SELECT name, instructions FROM projects WHERE id = ?")
            .bind(id)
            .fetch_optional(pool)
            .await?,
    )
}
