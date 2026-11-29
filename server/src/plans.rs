use serde::Serialize;

pub const HOUR_MS: i64 = 60 * 60 * 1000;
pub const DAY_MS: i64 = 24 * HOUR_MS;
pub const SESSION_WINDOW_MS: i64 = 5 * HOUR_MS;
pub const WEEKLY_WINDOW_MS: i64 = 7 * DAY_MS;
pub const CRYPTO_PERIOD_MS: i64 = 30 * DAY_MS;
pub const RENEWAL_GRACE_MS: i64 = DAY_MS;

const MICROS_PER_CENT: f64 = 10_000.0;
const SESSION_SHARE_OF_WEEK: f64 = 0.3;
const INPUT_MICROS_PER_TOKEN: i64 = 5;
const OUTPUT_MICROS_PER_TOKEN: i64 = 25;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Plan {
    Basic,
    Enterprise,
}

impl Plan {
    pub const ALL: [Plan; 2] = [Plan::Basic, Plan::Enterprise];

    pub fn parse(value: &str) -> Option<Plan> {
        match value.trim().to_ascii_lowercase().as_str() {
            "basic" => Some(Plan::Basic),
            "enterprise" => Some(Plan::Enterprise),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Plan::Basic => "basic",
            Plan::Enterprise => "enterprise",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Plan::Basic => "Basic",
            Plan::Enterprise => "Enterprise",
        }
    }

    pub fn price_cents(self) -> i64 {
        match self {
            Plan::Basic => 1999,
            Plan::Enterprise => 4099,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub session_micros: i64,
    pub weekly_micros: i64,
}

impl Limits {
    pub fn for_plan(plan: Plan, usage_share: f64) -> Limits {
        let monthly = plan.price_cents() as f64 * MICROS_PER_CENT * usage_share;
        let weekly = monthly * 7.0 / 30.0;
        Limits {
            session_micros: (weekly * SESSION_SHARE_OF_WEEK).round() as i64,
            weekly_micros: weekly.round() as i64,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TokenUsage {
    pub input: i64,
    pub cache_write: i64,
    pub cache_read: i64,
    pub output: i64,
}

impl TokenUsage {
    pub fn cost_micros(&self) -> i64 {
        self.input * INPUT_MICROS_PER_TOKEN
            + self.cache_write * INPUT_MICROS_PER_TOKEN * 5 / 4
            + self.cache_read * INPUT_MICROS_PER_TOKEN / 10
            + self.output * OUTPUT_MICROS_PER_TOKEN
    }

    pub fn total_input(&self) -> i64 {
        self.input + self.cache_write + self.cache_read
    }
}

pub fn estimate_input_cost(characters: usize) -> i64 {
    (characters as i64 / 4) * INPUT_MICROS_PER_TOKEN
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monthly_usage_is_sixty_percent_of_price() {
        let basic = Limits::for_plan(Plan::Basic, 0.6);
        let monthly = basic.weekly_micros as f64 * 30.0 / 7.0;
        assert!((monthly - 11_994_000.0).abs() < 10.0);
        let enterprise = Limits::for_plan(Plan::Enterprise, 0.6);
        let monthly = enterprise.weekly_micros as f64 * 30.0 / 7.0;
        assert!((monthly - 24_594_000.0).abs() < 10.0);
        assert!(basic.session_micros < basic.weekly_micros);
    }

    #[test]
    fn costs_follow_model_pricing() {
        let usage = TokenUsage {
            input: 1_000_000,
            output: 1_000_000,
            ..TokenUsage::default()
        };
        assert_eq!(usage.cost_micros(), 30_000_000);
        let cached = TokenUsage {
            cache_write: 1_000_000,
            cache_read: 1_000_000,
            ..TokenUsage::default()
        };
        assert_eq!(cached.cost_micros(), 6_250_000 + 500_000);
    }
}
