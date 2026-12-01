use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use tokio::sync::RwLock;

use crate::db::now_millis;
use crate::error::{ApiError, ApiResult};
use crate::plans::{ModelPricing, PlanRecord};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct ModelRecord {
    pub id: String,
    pub display_name: String,
    pub enabled: bool,
    pub is_default: bool,
    pub fallback_model: Option<String>,
    pub max_output_tokens: i64,
    pub input_micros_per_mtok: i64,
    pub output_micros_per_mtok: i64,
    pub updated_at: i64,
}

impl ModelRecord {
    pub fn pricing(&self) -> ModelPricing {
        ModelPricing {
            input_micros_per_mtok: self.input_micros_per_mtok,
            output_micros_per_mtok: self.output_micros_per_mtok,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RuntimeSettings {
    pub registration_open: bool,
    pub maintenance_mode: bool,
    pub maintenance_message: String,
    pub usage_share: f64,
    pub admin_login_notifications: bool,
    pub admin_idle_minutes: i64,
    pub security_log_retention_days: i64,
}

impl Default for RuntimeSettings {
    fn default() -> Self {
        Self {
            registration_open: true,
            maintenance_mode: false,
            maintenance_message: "Solis is down for maintenance. Please try again shortly.".into(),
            usage_share: 0.6,
            admin_login_notifications: true,
            admin_idle_minutes: 30,
            security_log_retention_days: 90,
        }
    }
}

impl RuntimeSettings {
    pub fn validated(mut self) -> ApiResult<Self> {
        if !(0.05..=1.0).contains(&self.usage_share) {
            return Err(ApiError::Validation(
                "Usage share must be between 5% and 100%.".into(),
            ));
        }
        if !(5..=240).contains(&self.admin_idle_minutes) {
            return Err(ApiError::Validation(
                "Admin idle timeout must be between 5 and 240 minutes.".into(),
            ));
        }
        if !(7..=730).contains(&self.security_log_retention_days) {
            return Err(ApiError::Validation(
                "Security log retention must be between 7 and 730 days.".into(),
            ));
        }
        self.maintenance_message = self.maintenance_message.trim().chars().take(300).collect();
        if self.maintenance_message.is_empty() {
            self.maintenance_message = RuntimeSettings::default().maintenance_message;
        }
        Ok(self)
    }
}

const SETTINGS_KEY: &str = "runtime";

pub struct Catalog {
    plans: RwLock<Vec<PlanRecord>>,
    models: RwLock<Vec<ModelRecord>>,
    settings: RwLock<RuntimeSettings>,
}

impl Catalog {
    pub async fn load(pool: &SqlitePool, default_share: f64) -> ApiResult<Catalog> {
        let catalog = Catalog {
            plans: RwLock::new(Vec::new()),
            models: RwLock::new(Vec::new()),
            settings: RwLock::new(RuntimeSettings {
                usage_share: default_share,
                ..RuntimeSettings::default()
            }),
        };
        catalog.reload(pool).await?;
        Ok(catalog)
    }

    pub async fn reload(&self, pool: &SqlitePool) -> ApiResult<()> {
        let plans = sqlx::query_as::<_, PlanRecord>(
            "SELECT id, name, description, price_cents, billing_interval, monthly_usage_cents, trial_days, \
             enabled, sort_order, stripe_price_id, paypal_plan_id, created_at, updated_at \
             FROM plans ORDER BY sort_order, price_cents",
        )
        .fetch_all(pool)
        .await?;
        let models = sqlx::query_as::<_, ModelRecord>(
            "SELECT id, display_name, enabled, is_default, fallback_model, max_output_tokens, \
             input_micros_per_mtok, output_micros_per_mtok, updated_at FROM ai_models ORDER BY display_name",
        )
        .fetch_all(pool)
        .await?;
        let stored: Option<String> =
            sqlx::query_scalar("SELECT value FROM admin_settings WHERE key = ?")
                .bind(SETTINGS_KEY)
                .fetch_optional(pool)
                .await?;
        if let Some(raw) = stored {
            if let Ok(settings) = serde_json::from_str::<RuntimeSettings>(&raw) {
                *self.settings.write().await = settings;
            }
        }
        *self.plans.write().await = plans;
        *self.models.write().await = models;
        Ok(())
    }

    pub async fn plans(&self) -> Vec<PlanRecord> {
        self.plans.read().await.clone()
    }

    pub async fn plan(&self, id: &str) -> Option<PlanRecord> {
        self.plans
            .read()
            .await
            .iter()
            .find(|plan| plan.id == id)
            .cloned()
    }

    pub async fn plan_for_stripe_price(&self, price: &str) -> Option<PlanRecord> {
        self.plans
            .read()
            .await
            .iter()
            .find(|plan| plan.stripe_price_id.as_deref() == Some(price))
            .cloned()
    }

    pub async fn plan_for_paypal_plan(&self, paypal_plan: &str) -> Option<PlanRecord> {
        self.plans
            .read()
            .await
            .iter()
            .find(|plan| plan.paypal_plan_id.as_deref() == Some(paypal_plan))
            .cloned()
    }

    pub async fn models(&self) -> Vec<ModelRecord> {
        self.models.read().await.clone()
    }

    pub async fn model(&self, id: &str) -> Option<ModelRecord> {
        self.models
            .read()
            .await
            .iter()
            .find(|model| model.id == id)
            .cloned()
    }

    pub async fn default_model(&self) -> Option<ModelRecord> {
        let models = self.models.read().await;
        models
            .iter()
            .find(|model| model.enabled && model.is_default)
            .or_else(|| models.iter().find(|model| model.enabled))
            .cloned()
    }

    pub async fn pricing_for(&self, model: &str) -> ModelPricing {
        self.model(model)
            .await
            .map(|record| record.pricing())
            .unwrap_or(ModelPricing::OPUS)
    }

    pub async fn settings(&self) -> RuntimeSettings {
        self.settings.read().await.clone()
    }

    pub async fn save_settings(
        &self,
        pool: &SqlitePool,
        settings: RuntimeSettings,
    ) -> ApiResult<RuntimeSettings> {
        let settings = settings.validated()?;
        sqlx::query(
            "INSERT INTO admin_settings (key, value, updated_at) VALUES (?, ?, ?) \
             ON CONFLICT (key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        )
        .bind(SETTINGS_KEY)
        .bind(serde_json::to_string(&settings).map_err(ApiError::internal)?)
        .bind(now_millis())
        .execute(pool)
        .await?;
        *self.settings.write().await = settings.clone();
        Ok(settings)
    }

    pub async fn plan_names(&self) -> HashMap<String, String> {
        self.plans
            .read()
            .await
            .iter()
            .map(|plan| (plan.id.clone(), plan.name.clone()))
            .collect()
    }
}

pub async fn sync_provider_ids(
    pool: &SqlitePool,
    stripe_prices: &[(&str, Option<String>)],
    paypal_plans: &[(&str, Option<String>)],
) -> ApiResult<()> {
    for (plan, price) in stripe_prices {
        if let Some(price) = price {
            sqlx::query(
                "UPDATE plans SET stripe_price_id = ? WHERE id = ? AND stripe_price_id IS NULL",
            )
            .bind(price)
            .bind(plan)
            .execute(pool)
            .await?;
        }
    }
    for (plan, paypal_plan) in paypal_plans {
        if let Some(paypal_plan) = paypal_plan {
            sqlx::query(
                "UPDATE plans SET paypal_plan_id = ? WHERE id = ? AND paypal_plan_id IS NULL",
            )
            .bind(paypal_plan)
            .bind(plan)
            .execute(pool)
            .await?;
        }
    }
    Ok(())
}
