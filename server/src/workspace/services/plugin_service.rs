use crate::error::{ApiError as AppError, ApiResult as AppResult};
use crate::state::ServerState as AppState;
use crate::workspace::models::plugin::{PluginDto, PluginInput};
use crate::workspace::repositories::plugins;
use crate::workspace::validation::{optional_text, required_text};

struct ValidPlugin {
    name: String,
    description: String,
    instructions: String,
}

fn validate(input: &PluginInput) -> AppResult<ValidPlugin> {
    Ok(ValidPlugin {
        name: required_text(&input.name, "Plugin name", 60)?,
        description: optional_text(&input.description, "Description", 300)?,
        instructions: required_text(&input.instructions, "Instructions", 8000)?,
    })
}

fn not_found() -> AppError {
    AppError::NotFound("That plugin no longer exists.".into())
}

pub async fn list(state: &AppState, user_id: &str) -> AppResult<Vec<PluginDto>> {
    plugins::list(&state.db, user_id).await
}

pub async fn create(state: &AppState, user_id: &str, input: PluginInput) -> AppResult<PluginDto> {
    let plugin = validate(&input)?;
    let id = plugins::create(
        &state.db,
        user_id,
        &plugin.name,
        &plugin.description,
        &plugin.instructions,
    )
    .await?;
    plugins::find(&state.db, user_id, &id)
        .await?
        .ok_or_else(not_found)
}

pub async fn update(
    state: &AppState,
    user_id: &str,
    id: &str,
    input: PluginInput,
) -> AppResult<PluginDto> {
    let plugin = validate(&input)?;
    if !plugins::update(
        &state.db,
        user_id,
        id,
        &plugin.name,
        &plugin.description,
        &plugin.instructions,
    )
    .await?
    {
        return Err(not_found());
    }
    plugins::find(&state.db, user_id, id)
        .await?
        .ok_or_else(not_found)
}

pub async fn set_enabled(
    state: &AppState,
    user_id: &str,
    id: &str,
    enabled: bool,
) -> AppResult<PluginDto> {
    if !plugins::set_enabled(&state.db, user_id, id, enabled).await? {
        return Err(not_found());
    }
    plugins::find(&state.db, user_id, id)
        .await?
        .ok_or_else(not_found)
}

pub async fn delete(state: &AppState, user_id: &str, id: &str) -> AppResult<()> {
    if !plugins::delete(&state.db, user_id, id).await? {
        return Err(not_found());
    }
    Ok(())
}
