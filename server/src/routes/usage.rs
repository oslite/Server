use axum::extract::State;
use axum::Json;
use serde_json::{json, Value};

use crate::error::ApiResult;
use crate::state::{AuthUser, SharedState};
use crate::usage;

pub async fn current(State(state): State<SharedState>, auth: AuthUser) -> ApiResult<Json<Value>> {
    let plan = match auth.user.active_plan() {
        Some(id) => state.catalog.plan(id).await,
        None => None,
    };
    let Some(plan) = plan else {
        return Ok(Json(
            json!({ "plan": "free", "session": null, "weekly": null }),
        ));
    };
    let snapshot = usage::snapshot(&state, &auth.user.id, &plan).await?;
    Ok(Json(
        serde_json::to_value(usage::view(&plan, &snapshot)).unwrap_or_default(),
    ))
}
