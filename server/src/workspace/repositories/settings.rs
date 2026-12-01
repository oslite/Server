use sqlx::SqlitePool;

use crate::db::now_millis;
use crate::error::ApiResult as AppResult;

#[derive(Debug, sqlx::FromRow)]
pub struct UserSettingsRow {
    pub preferred_model: Option<String>,
    pub response_style: String,
    pub notifications_enabled: bool,
    pub interface: String,
    pub ai_preferences: String,
    pub notification_preferences: String,
    pub code_preferences: String,
}

pub struct SettingsRecord<'a> {
    pub preferred_model: Option<&'a str>,
    pub response_style: &'a str,
    pub notifications_enabled: bool,
    pub interface: &'a str,
    pub ai_preferences: &'a str,
    pub notification_preferences: &'a str,
    pub code_preferences: &'a str,
}

pub async fn find(pool: &SqlitePool, user_id: &str) -> AppResult<Option<UserSettingsRow>> {
    Ok(sqlx::query_as(
        "SELECT preferred_model, response_style, notifications_enabled, interface, ai_preferences, \
         notification_preferences, code_preferences FROM user_settings WHERE user_id = ?",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await?)
}

pub async fn upsert(pool: &SqlitePool, user_id: &str, record: SettingsRecord<'_>) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO user_settings (user_id, preferred_model, response_style, notifications_enabled, interface, \
           ai_preferences, notification_preferences, code_preferences, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT (user_id) DO UPDATE SET preferred_model = excluded.preferred_model, \
           response_style = excluded.response_style, \
           notifications_enabled = excluded.notifications_enabled, \
           interface = excluded.interface, \
           ai_preferences = excluded.ai_preferences, \
           notification_preferences = excluded.notification_preferences, \
           code_preferences = excluded.code_preferences, \
           updated_at = excluded.updated_at",
    )
    .bind(user_id)
    .bind(record.preferred_model)
    .bind(record.response_style)
    .bind(record.notifications_enabled)
    .bind(record.interface)
    .bind(record.ai_preferences)
    .bind(record.notification_preferences)
    .bind(record.code_preferences)
    .bind(now_millis())
    .execute(pool)
    .await?;
    Ok(())
}
