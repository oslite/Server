use serde::{Deserialize, Serialize};

pub const HOUR_MS: i64 = 60 * 60 * 1000;
pub const DAY_MS: i64 = 24 * HOUR_MS;
pub const SESSION_WINDOW_MS: i64 = 5 * HOUR_MS;
pub const WEEKLY_WINDOW_MS: i64 = 7 * DAY_MS;
pub const CRYPTO_PERIOD_MS: i64 = 30 * DAY_MS;
pub const RENEWAL_GRACE_MS: i64 = DAY_MS;

const MICROS_PER_CENT: i64 = 10_000;
const SESSION_SHARE_OF_WEEK: f64 = 0.3;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct PlanRecord {
    pub id: String,
    pub name: String,
    pub description: String,
    pub price_cents: i64,
    pub billing_interval: String,
    pub monthly_usage_cents: Option<i64>,
    pub trial_days: i64,
    pub enabled: bool,
    pub sort_order: i64,
    pub stripe_price_id: Option<String>,
    pub paypal_plan_id: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl PlanRecord {
    pub fn monthly_usage_micros(&self, usage_share: f64) -> i64 {
        match self.monthly_usage_cents {
            Some(cents) => cents * MICROS_PER_CENT,
            None => (self.price_cents as f64 * MICROS_PER_CENT as f64 * usage_share).round() as i64,
        }
    }

    pub fn monthly_price_cents(&self) -> i64 {
        match self.billing_interval.as_str() {
            "year" => self.price_cents / 12,
            _ => self.price_cents,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub session_micros: i64,
    pub weekly_micros: i64,
}

impl Limits {
    pub fn for_plan(plan: &PlanRecord, usage_share: f64) -> Limits {
        let weekly = plan.monthly_usage_micros(usage_share) as f64 * 7.0 / 30.0;
        Limits {
            session_micros: (weekly * SESSION_SHARE_OF_WEEK).round() as i64,
            weekly_micros: weekly.round() as i64,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelPricing {
    pub input_micros_per_mtok: i64,
    pub output_micros_per_mtok: i64,
}

impl ModelPricing {
    pub const OPUS: ModelPricing = ModelPricing {
        input_micros_per_mtok: 5_000_000,
        output_micros_per_mtok: 25_000_000,
    };
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TokenUsage {
    pub input: i64,
    pub cache_write: i64,
    pub cache_read: i64,
    pub output: i64,
}

impl TokenUsage {
    pub fn cost_micros(&self, pricing: ModelPricing) -> i64 {
        let input = pricing.input_micros_per_mtok as i128;
        let output = pricing.output_micros_per_mtok as i128;
        let total = self.input as i128 * input
            + self.cache_write as i128 * input * 5 / 4
            + self.cache_read as i128 * input / 10
            + self.output as i128 * output;
        (total / 1_000_000) as i64
    }

    pub fn total_input(&self) -> i64 {
        self.input + self.cache_write + self.cache_read
    }
}

pub fn estimate_input_cost(characters: usize, pricing: ModelPricing) -> i64 {
    TokenUsage {
        input: (characters / 4) as i64,
        ..TokenUsage::default()
    }
    .cost_micros(pricing)
}

pub fn valid_plan_id(id: &str) -> bool {
    (2..=32).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && id != "free"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(price_cents: i64) -> PlanRecord {
        PlanRecord {
            id: "basic".into(),
            name: "Basic".into(),
            description: String::new(),
            price_cents,
            billing_interval: "month".into(),
            monthly_usage_cents: None,
            trial_days: 0,
            enabled: true,
            sort_order: 0,
            stripe_price_id: None,
            paypal_plan_id: None,
            created_at: 0,
            updated_at: 0,
        }
    }

    #[test]
    fn monthly_usage_is_the_configured_share_of_price() {
        let basic = Limits::for_plan(&plan(1999), 0.6);
        let monthly = basic.weekly_micros as f64 * 30.0 / 7.0;
        assert!((monthly - 11_994_000.0).abs() < 10.0);
        assert!(basic.session_micros < basic.weekly_micros);
        let fixed = PlanRecord {
            monthly_usage_cents: Some(1000),
            ..plan(1999)
        };
        assert_eq!(fixed.monthly_usage_micros(0.6), 10_000_000);
    }

    #[test]
    fn costs_follow_model_pricing() {
        let usage = TokenUsage {
            input: 1_000_000,
            output: 1_000_000,
            ..TokenUsage::default()
        };
        assert_eq!(usage.cost_micros(ModelPricing::OPUS), 30_000_000);
        let cached = TokenUsage {
            cache_write: 1_000_000,
            cache_read: 1_000_000,
            ..TokenUsage::default()
        };
        assert_eq!(cached.cost_micros(ModelPricing::OPUS), 6_250_000 + 500_000);
        let small = TokenUsage {
            input: 1200,
            cache_read: 100,
            output: 42,
            ..TokenUsage::default()
        };
        assert_eq!(
            small.cost_micros(ModelPricing::OPUS),
            1200 * 5 + 100 / 2 + 42 * 25
        );
    }

    #[test]
    fn validates_plan_ids() {
        assert!(valid_plan_id("pro-annual"));
        assert!(!valid_plan_id("Pro"));
        assert!(!valid_plan_id("free"));
        assert!(!valid_plan_id("x"));
    }
}
