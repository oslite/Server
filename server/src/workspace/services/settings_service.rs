use crate::error::{ApiError as AppError, ApiResult as AppResult};
use crate::state::ServerState as AppState;
use crate::workspace::models::conversation::ResponseStyle;
use crate::workspace::models::preferences::{parse_json, to_json};
use crate::workspace::models::settings::{InterfacePreferences, SettingsDto, SettingsUpdate};
use crate::workspace::repositories::settings;
use crate::workspace::repositories::settings::SettingsRecord;

pub async fn get(state: &AppState, user_id: &str) -> AppResult<SettingsDto> {
    let row = settings::find(&state.db, user_id).await?;
    Ok(SettingsDto {
        preferred_model: row.as_ref().and_then(|row| row.preferred_model.clone()),
        response_style: row
            .as_ref()
            .map(|row| ResponseStyle::parse(&row.response_style))
            .unwrap_or_default(),
        notifications_enabled: row
            .as_ref()
            .map(|row| row.notifications_enabled)
            .unwrap_or(true),
        close_to_tray: false,
        interface: row
            .as_ref()
            .map(|row| InterfacePreferences::parse(&row.interface))
            .unwrap_or_default(),
        ai: row
            .as_ref()
            .map(|row| parse_json(&row.ai_preferences))
            .unwrap_or_default(),
        notifications: row
            .as_ref()
            .map(|row| parse_json(&row.notification_preferences))
            .unwrap_or_default(),
        code: row
            .as_ref()
            .map(|row| parse_json(&row.code_preferences))
            .unwrap_or_default(),
    })
}

pub async fn update(
    state: &AppState,
    user_id: &str,
    update: SettingsUpdate,
) -> AppResult<SettingsDto> {
    let current = get(state, user_id).await?;
    let preferred_model = match update.preferred_model {
        Some(model) if model.trim().is_empty() => None,
        Some(model) if model.len() > 200 => {
            return Err(AppError::Validation("That model name is too long.".into()))
        }
        Some(model) => Some(model.trim().to_string()),
        None => current.preferred_model,
    };
    let response_style = update.response_style.unwrap_or(current.response_style);
    let notifications_enabled = update
        .notifications_enabled
        .unwrap_or(current.notifications_enabled);
    let interface = update.interface.unwrap_or(current.interface);
    let ai = update.ai.unwrap_or(current.ai).sanitized();
    let notifications = update
        .notifications
        .unwrap_or(current.notifications)
        .sanitized();
    let code = update.code.unwrap_or(current.code).sanitized();

    settings::upsert(
        &state.db,
        user_id,
        SettingsRecord {
            preferred_model: preferred_model.as_deref(),
            response_style: response_style.as_str(),
            notifications_enabled,
            interface: &interface.to_json(),
            ai_preferences: &to_json(&ai),
            notification_preferences: &to_json(&notifications),
            code_preferences: &to_json(&code),
        },
    )
    .await?;

    get(state, user_id).await
}
