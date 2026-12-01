use std::collections::HashMap;

use crate::db::now_millis;
use crate::error::ApiResult as AppResult;
use crate::plans::DAY_MS;
use crate::state::ServerState as AppState;
use crate::workspace::models::usage::{DailyUsage, ModelUsage, UsageSummary};
use crate::workspace::repositories::usage;

const ACTIVITY_DAYS: i64 = 14;
const MODEL_LIMIT: i64 = 6;
const MAX_OFFSET_MINUTES: i64 = 14 * 60;

pub async fn summary(
    state: &AppState,
    user_id: &str,
    utc_offset_minutes: i64,
) -> AppResult<UsageSummary> {
    let offset_ms = utc_offset_minutes.clamp(-MAX_OFFSET_MINUTES, MAX_OFFSET_MINUTES) * 60_000;
    let today = (now_millis() + offset_ms).div_euclid(DAY_MS);
    let first_day = today - (ACTIVITY_DAYS - 1);
    let since = first_day * DAY_MS - offset_ms;

    let conversations = usage::conversation_count(&state.db, user_id).await?;
    let totals = usage::message_totals(&state.db, user_id).await?;
    let models = usage::responses_by_model(&state.db, user_id, MODEL_LIMIT).await?;
    let counts: HashMap<i64, i64> = usage::messages_per_day(&state.db, user_id, offset_ms, since)
        .await?
        .into_iter()
        .collect();

    Ok(UsageSummary {
        conversations,
        messages_sent: totals.sent,
        responses: totals.responses,
        failed_responses: totals.failed,
        characters_generated: totals.characters,
        first_activity: totals.first_activity,
        models: models
            .into_iter()
            .map(|(model, responses)| ModelUsage { model, responses })
            .collect(),
        daily: (first_day..=today)
            .map(|day| DailyUsage {
                day_start: day * DAY_MS - offset_ms,
                messages: counts.get(&day).copied().unwrap_or(0),
            })
            .collect(),
    })
}
