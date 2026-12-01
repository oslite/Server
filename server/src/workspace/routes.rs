use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::ApiResult;
use crate::ratelimit::UPLOADS_PER_USER;
use crate::state::{AuthUser, SharedState};
use crate::workspace::models::attachment::AttachmentDto;
use crate::workspace::models::conversation::{
    ConversationDetail, ConversationDto, RegenerateInput, SearchHit, SendMessageInput,
};
use crate::workspace::models::plugin::{PluginDto, PluginInput};
use crate::workspace::models::project::{ProjectDto, ProjectInput};
use crate::workspace::models::settings::{AiStatus, SettingsDto, SettingsUpdate};
use crate::workspace::models::usage::UsageSummary;
use crate::workspace::services::chat_service::PUBLIC_MODEL_ID;
use crate::workspace::services::export_service::ExportedFile;
use crate::workspace::services::{
    artifact_service, attachment_service, chat_service, conversation_service, export_service,
    plugin_service, project_service, settings_service, usage_service,
};

pub fn router(upload_bytes: u64) -> Router<SharedState> {
    Router::new()
        .route(
            "/v1/conversations",
            get(list_conversations).delete(delete_all),
        )
        .route("/v1/conversations/search", get(search))
        .route("/v1/conversations/export", get(export_all))
        .route(
            "/v1/conversations/:id",
            get(conversation).delete(delete_conversation),
        )
        .route("/v1/conversations/:id/rename", post(rename))
        .route("/v1/conversations/:id/pin", post(pin))
        .route("/v1/conversations/:id/move", post(move_conversation))
        .route("/v1/conversations/:id/export", get(export_one))
        .route("/v1/chat/send", post(send))
        .route("/v1/chat/regenerate", post(regenerate))
        .route("/v1/chat/stop", post(stop))
        .route(
            "/v1/attachments",
            post(upload).layer(DefaultBodyLimit::max(upload_bytes as usize + 64 * 1024)),
        )
        .route("/v1/attachments/:id", axum::routing::delete(discard))
        .route("/v1/projects", get(list_projects).post(create_project))
        .route(
            "/v1/projects/:id",
            axum::routing::patch(update_project).delete(delete_project),
        )
        .route("/v1/plugins", get(list_plugins).post(create_plugin))
        .route(
            "/v1/plugins/:id",
            axum::routing::patch(update_plugin).delete(delete_plugin),
        )
        .route("/v1/plugins/:id/enabled", post(set_plugin_enabled))
        .route("/v1/settings", get(settings).patch(update_settings))
        .route("/v1/artifacts", get(artifacts))
        .route("/v1/usage/summary", get(usage_summary))
        .route("/v1/models", get(models))
        .route("/v1/ai/status", get(ai_status))
}

async fn list_conversations(
    State(state): State<SharedState>,
    auth: AuthUser,
) -> ApiResult<Json<Vec<ConversationDto>>> {
    Ok(Json(
        conversation_service::list(&state, &auth.user.id).await?,
    ))
}

async fn conversation(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<ConversationDetail>> {
    Ok(Json(
        conversation_service::detail(&state, &auth.user.id, &id).await?,
    ))
}

#[derive(Deserialize)]
struct TitleInput {
    title: String,
}

async fn rename(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(id): Path<String>,
    Json(input): Json<TitleInput>,
) -> ApiResult<Json<ConversationDto>> {
    Ok(Json(
        conversation_service::rename(&state, &auth.user.id, &id, &input.title).await?,
    ))
}

#[derive(Deserialize)]
struct PinInput {
    pinned: bool,
}

async fn pin(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(id): Path<String>,
    Json(input): Json<PinInput>,
) -> ApiResult<Json<ConversationDto>> {
    Ok(Json(
        conversation_service::set_pinned(&state, &auth.user.id, &id, input.pinned).await?,
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MoveInput {
    project_id: Option<String>,
}

async fn move_conversation(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(id): Path<String>,
    Json(input): Json<MoveInput>,
) -> ApiResult<Json<ConversationDto>> {
    Ok(Json(
        conversation_service::move_to_project(
            &state,
            &auth.user.id,
            &id,
            input.project_id.as_deref(),
        )
        .await?,
    ))
}

async fn delete_conversation(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    conversation_service::delete(&state, &auth.user.id, &id).await?;
    Ok(Json(json!({ "ok": true })))
}

async fn delete_all(State(state): State<SharedState>, auth: AuthUser) -> ApiResult<Json<Value>> {
    let deleted = conversation_service::delete_all(&state, &auth.user.id).await?;
    Ok(Json(json!({ "deleted": deleted })))
}

#[derive(Deserialize)]
struct SearchQuery {
    query: Option<String>,
}

async fn search(
    State(state): State<SharedState>,
    auth: AuthUser,
    Query(query): Query<SearchQuery>,
) -> ApiResult<Json<Vec<SearchHit>>> {
    Ok(Json(
        conversation_service::search(
            &state,
            &auth.user.id,
            query.query.as_deref().unwrap_or_default(),
        )
        .await?,
    ))
}

async fn export_one(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<ExportedFile>> {
    Ok(Json(
        export_service::export_markdown(&state, &auth.user.id, &id).await?,
    ))
}

async fn export_all(
    State(state): State<SharedState>,
    auth: AuthUser,
) -> ApiResult<Json<Vec<ExportedFile>>> {
    Ok(Json(
        export_service::export_all(&state, &auth.user.id).await?,
    ))
}

async fn send(
    State(state): State<SharedState>,
    auth: AuthUser,
    Json(input): Json<SendMessageInput>,
) -> ApiResult<Response> {
    chat_service::send(&state, &auth.user, input).await
}

async fn regenerate(
    State(state): State<SharedState>,
    auth: AuthUser,
    Json(input): Json<RegenerateInput>,
) -> ApiResult<Response> {
    chat_service::regenerate(&state, &auth.user, input).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StopInput {
    conversation_id: String,
}

async fn stop(
    State(state): State<SharedState>,
    auth: AuthUser,
    Json(input): Json<StopInput>,
) -> ApiResult<Json<Value>> {
    let stopped = chat_service::stop(&state, &auth.user.id, &input.conversation_id).await?;
    Ok(Json(json!({ "stopped": stopped })))
}

const FILE_NAME_HEADER: &str = "x-file-name";

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let digits = std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or("");
            if let Ok(byte) = u8::from_str_radix(digits, 16) {
                out.push(byte);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

async fn upload(
    State(state): State<SharedState>,
    auth: AuthUser,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<AttachmentDto>> {
    state.limiter.hit(UPLOADS_PER_USER, &auth.user.id)?;
    let name = headers
        .get(FILE_NAME_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(percent_decode)
        .unwrap_or_default();
    Ok(Json(
        attachment_service::upload(&state, &auth.user.id, &name, body.to_vec()).await?,
    ))
}

async fn discard(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    attachment_service::discard(&state, &auth.user.id, &id).await?;
    Ok(Json(json!({ "ok": true })))
}

async fn list_projects(
    State(state): State<SharedState>,
    auth: AuthUser,
) -> ApiResult<Json<Vec<ProjectDto>>> {
    Ok(Json(project_service::list(&state, &auth.user.id).await?))
}

async fn create_project(
    State(state): State<SharedState>,
    auth: AuthUser,
    Json(input): Json<ProjectInput>,
) -> ApiResult<Json<ProjectDto>> {
    Ok(Json(
        project_service::create(&state, &auth.user.id, input).await?,
    ))
}

async fn update_project(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(id): Path<String>,
    Json(input): Json<ProjectInput>,
) -> ApiResult<Json<ProjectDto>> {
    Ok(Json(
        project_service::update(&state, &auth.user.id, &id, input).await?,
    ))
}

async fn delete_project(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    project_service::delete(&state, &auth.user.id, &id).await?;
    Ok(Json(json!({ "ok": true })))
}

async fn list_plugins(
    State(state): State<SharedState>,
    auth: AuthUser,
) -> ApiResult<Json<Vec<PluginDto>>> {
    Ok(Json(plugin_service::list(&state, &auth.user.id).await?))
}

async fn create_plugin(
    State(state): State<SharedState>,
    auth: AuthUser,
    Json(input): Json<PluginInput>,
) -> ApiResult<Json<PluginDto>> {
    Ok(Json(
        plugin_service::create(&state, &auth.user.id, input).await?,
    ))
}

async fn update_plugin(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(id): Path<String>,
    Json(input): Json<PluginInput>,
) -> ApiResult<Json<PluginDto>> {
    Ok(Json(
        plugin_service::update(&state, &auth.user.id, &id, input).await?,
    ))
}

#[derive(Deserialize)]
struct EnabledInput {
    enabled: bool,
}

async fn set_plugin_enabled(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(id): Path<String>,
    Json(input): Json<EnabledInput>,
) -> ApiResult<Json<PluginDto>> {
    Ok(Json(
        plugin_service::set_enabled(&state, &auth.user.id, &id, input.enabled).await?,
    ))
}

async fn delete_plugin(
    State(state): State<SharedState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    plugin_service::delete(&state, &auth.user.id, &id).await?;
    Ok(Json(json!({ "ok": true })))
}

async fn settings(
    State(state): State<SharedState>,
    auth: AuthUser,
) -> ApiResult<Json<SettingsDto>> {
    Ok(Json(settings_service::get(&state, &auth.user.id).await?))
}

async fn update_settings(
    State(state): State<SharedState>,
    auth: AuthUser,
    Json(update): Json<SettingsUpdate>,
) -> ApiResult<Json<SettingsDto>> {
    Ok(Json(
        settings_service::update(&state, &auth.user.id, update).await?,
    ))
}

async fn artifacts(State(state): State<SharedState>, auth: AuthUser) -> ApiResult<Json<Value>> {
    Ok(Json(json!(
        artifact_service::list(&state, &auth.user.id).await?
    )))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SummaryQuery {
    utc_offset_minutes: Option<i64>,
}

async fn usage_summary(
    State(state): State<SharedState>,
    auth: AuthUser,
    Query(query): Query<SummaryQuery>,
) -> ApiResult<Json<UsageSummary>> {
    Ok(Json(
        usage_service::summary(&state, &auth.user.id, query.utc_offset_minutes.unwrap_or(0))
            .await?,
    ))
}

async fn models(State(state): State<SharedState>, _auth: AuthUser) -> Json<Value> {
    let name = state
        .catalog
        .default_model()
        .await
        .map(|model| model.display_name)
        .unwrap_or_else(|| "Solis-1.0".to_string());
    Json(json!({
        "models": [{ "id": PUBLIC_MODEL_ID, "displayName": name }],
        "defaultModel": PUBLIC_MODEL_ID,
        "discovered": true,
        "discoveryError": null,
    }))
}

async fn ai_status(State(state): State<SharedState>, _auth: AuthUser) -> Json<AiStatus> {
    Json(AiStatus {
        configured: true,
        max_upload_bytes: state.config.attachments.upload_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_file_name_headers() {
        assert_eq!(percent_decode("my%20project.zip"), "my project.zip");
        assert_eq!(percent_decode("caf%C3%A9.txt"), "café.txt");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("bad%zzname"), "bad%zzname");
    }
}
