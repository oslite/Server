use serde::Serialize;

use crate::db::{self, now_millis, WindowRow};
use crate::error::{ApiError, ApiResult};
use crate::plans::{Limits, PlanRecord, SESSION_WINDOW_MS, WEEKLY_WINDOW_MS};
use crate::state::ServerState;

#[derive(Clone, Copy, Debug)]
pub struct Meter {
    pub used: i64,
    pub limit: i64,
    pub resets_at: Option<i64>,
}

impl Meter {
    pub fn remaining(&self) -> i64 {
        (self.limit - self.used).max(0)
    }

    pub fn exhausted(&self) -> bool {
        self.used >= self.limit
    }

    fn view(&self) -> MeterView {
        let percent = if self.limit > 0 {
            (self.used as f64 / self.limit as f64 * 100.0).clamp(0.0, 100.0)
        } else {
            100.0
        };
        MeterView {
            used_percent: (percent * 10.0).round() / 10.0,
            resets_at: self.resets_at,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MeterView {
    used_percent: f64,
    resets_at: Option<i64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageView {
    plan: String,
    session: MeterView,
    weekly: MeterView,
}

pub struct Snapshot {
    pub session: Meter,
    pub weekly: Meter,
    windows: WindowRow,
}

fn active_start(start: Option<i64>, length: i64, now: i64) -> Option<i64> {
    start.filter(|started| now < started + length)
}

pub async fn snapshot(
    state: &ServerState,
    user_id: &str,
    plan: &PlanRecord,
) -> ApiResult<Snapshot> {
    let now = now_millis();
    let limits = Limits::for_plan(plan, state.catalog.settings().await.usage_share);
    let stored = db::usage_windows(&state.db, user_id).await?;
    let session_start = active_start(stored.session_started_at, SESSION_WINDOW_MS, now);
    let weekly_start = active_start(stored.weekly_started_at, WEEKLY_WINDOW_MS, now);
    let session_used = match session_start {
        Some(start) => db::usage_since(&state.db, user_id, start).await?,
        None => 0,
    };
    let weekly_used = match weekly_start {
        Some(start) => db::usage_since(&state.db, user_id, start).await?,
        None => 0,
    };
    Ok(Snapshot {
        session: Meter {
            used: session_used,
            limit: limits.session_micros,
            resets_at: session_start.map(|start| start + SESSION_WINDOW_MS),
        },
        weekly: Meter {
            used: weekly_used,
            limit: limits.weekly_micros,
            resets_at: weekly_start.map(|start| start + WEEKLY_WINDOW_MS),
        },
        windows: WindowRow {
            session_started_at: session_start,
            weekly_started_at: weekly_start,
        },
    })
}

pub fn view(plan: &PlanRecord, snapshot: &Snapshot) -> UsageView {
    UsageView {
        plan: plan.id.clone(),
        session: snapshot.session.view(),
        weekly: snapshot.weekly.view(),
    }
}

pub fn describe_wait(resets_at: Option<i64>) -> String {
    let Some(resets_at) = resets_at else {
        return "soon".into();
    };
    let minutes = ((resets_at - now_millis()).max(0) as f64 / 60_000.0).ceil() as i64;
    let days = minutes / (60 * 24);
    let hours = (minutes % (60 * 24)) / 60;
    let mins = minutes % 60;
    if days > 0 {
        format!(
            "in {days} day{} {hours} hr",
            if days == 1 { "" } else { "s" }
        )
    } else if hours > 0 {
        format!("in {hours} hr {mins} min")
    } else {
        format!("in {} min", mins.max(1))
    }
}

pub async fn admit(
    state: &ServerState,
    user_id: &str,
    plan: &PlanRecord,
    estimated_cost: i64,
) -> ApiResult<()> {
    let snapshot = snapshot(state, user_id, plan).await?;
    if snapshot.weekly.exhausted() {
        return Err(ApiError::UsageLimit {
            message: format!(
                "You've reached your weekly usage limit. It resets {}.",
                describe_wait(snapshot.weekly.resets_at)
            ),
            resets_at: snapshot.weekly.resets_at,
        });
    }
    if snapshot.session.exhausted() {
        return Err(ApiError::UsageLimit {
            message: format!(
                "You've reached your usage limit for this session. It resets {}.",
                describe_wait(snapshot.session.resets_at)
            ),
            resets_at: snapshot.session.resets_at,
        });
    }
    let remaining = snapshot
        .session
        .remaining()
        .min(snapshot.weekly.remaining());
    if estimated_cost > remaining {
        return Err(ApiError::UsageLimit {
            message: "This message is too large for the usage you have left. Shorten it, remove some files, or start a new chat."
                .into(),
            resets_at: None,
        });
    }
    let now = now_millis();
    let windows = WindowRow {
        session_started_at: snapshot.windows.session_started_at.or(Some(now)),
        weekly_started_at: snapshot.windows.weekly_started_at.or(Some(now)),
    };
    if windows.session_started_at != snapshot.windows.session_started_at
        || windows.weekly_started_at != snapshot.windows.weekly_started_at
    {
        db::save_usage_windows(&state.db, user_id, windows).await?;
    }
    Ok(())
}
