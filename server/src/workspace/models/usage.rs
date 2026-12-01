use serde::Serialize;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsage {
    pub model: String,
    pub responses: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyUsage {
    pub day_start: i64,
    pub messages: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSummary {
    pub conversations: i64,
    pub messages_sent: i64,
    pub responses: i64,
    pub failed_responses: i64,
    pub characters_generated: i64,
    pub first_activity: Option<i64>,
    pub models: Vec<ModelUsage>,
    pub daily: Vec<DailyUsage>,
}
