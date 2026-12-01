use crate::error::{ApiError as AppError, ApiResult as AppResult};
use crate::state::ServerState as AppState;
use crate::workspace::models::project::{ProjectDto, ProjectInput};
use crate::workspace::repositories::projects;
use crate::workspace::validation::{optional_text, required_text};

struct ValidProject {
    name: String,
    description: String,
    instructions: String,
}

fn validate(input: &ProjectInput) -> AppResult<ValidProject> {
    Ok(ValidProject {
        name: required_text(&input.name, "Project name", 80)?,
        description: optional_text(&input.description, "Description", 500)?,
        instructions: optional_text(&input.instructions, "Instructions", 8000)?,
    })
}

fn not_found() -> AppError {
    AppError::NotFound("That project no longer exists.".into())
}

pub async fn list(state: &AppState, user_id: &str) -> AppResult<Vec<ProjectDto>> {
    projects::list(&state.db, user_id).await
}

pub async fn create(state: &AppState, user_id: &str, input: ProjectInput) -> AppResult<ProjectDto> {
    let project = validate(&input)?;
    let id = projects::create(
        &state.db,
        user_id,
        &project.name,
        &project.description,
        &project.instructions,
    )
    .await?;
    projects::find(&state.db, user_id, &id)
        .await?
        .ok_or_else(not_found)
}

pub async fn update(
    state: &AppState,
    user_id: &str,
    id: &str,
    input: ProjectInput,
) -> AppResult<ProjectDto> {
    let project = validate(&input)?;
    let updated = projects::update(
        &state.db,
        user_id,
        id,
        &project.name,
        &project.description,
        &project.instructions,
    )
    .await?;
    if !updated {
        return Err(not_found());
    }
    projects::find(&state.db, user_id, id)
        .await?
        .ok_or_else(not_found)
}

pub async fn delete(state: &AppState, user_id: &str, id: &str) -> AppResult<()> {
    if !projects::delete(&state.db, user_id, id).await? {
        return Err(not_found());
    }
    Ok(())
}
