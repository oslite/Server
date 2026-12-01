use serde_json::json;
use sqlx::SqlitePool;

use crate::admin::auth::cli_audit;
use crate::admin::rbac::Role;
use crate::admin::system::{insert_admin, reset_credentials};
use crate::catalog::Catalog;
use crate::config::Config;
use crate::db::{self, now_millis};
use crate::events::{self, billing_kind, BillingEvent};
use crate::plans::DAY_MS;

const USAGE: &str = "Usage:
  solis-server                                      Start the server
  solis-server grant <email> <plan-id> <days>       Give a user a plan
  solis-server revoke <email>                       End a user's plan
  solis-server show <email>                         Show a user's plan
  solis-server admin create <email> <role> <name>   Create an administrator
  solis-server admin reset <email>                  Reset an administrator's password and two-factor setup
  solis-server admin list                           List administrators
  solis-server db backup                            Write a verified copy of the database
  solis-server db reset                             Show what a reset would delete
  solis-server db reset \"DELETE ALL USER DATA\"    Delete all user data (needs a backup from the last 24 hours)

Roles: super_admin, admin, support, read_only";

pub fn usage() -> &'static str {
    USAGE
}

pub async fn run(pool: &SqlitePool, config: &Config, args: &[String]) -> Result<String, String> {
    let fail = |error: crate::error::ApiError| error.to_string();
    let lookup = |email: &str| {
        let pool = pool.clone();
        let email = email.to_string();
        async move {
            db::user_by_email(&pool, &email)
                .await
                .map_err(|error| error.to_string())?
                .ok_or_else(|| format!("No account uses {email}."))
        }
    };
    let catalog = Catalog::load(pool, config.usage_share)
        .await
        .map_err(fail)?;
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["grant", email, plan, days] => {
            let Some(plan) = catalog.plan(plan).await else {
                return Err(format!(
                    "Unknown plan. Choose one of: {}.",
                    plan_ids(&catalog).await
                ));
            };
            let days: i64 = days
                .parse()
                .ok()
                .filter(|days| *days > 0 && *days <= 3650)
                .ok_or("Days must be a number between 1 and 3650.")?;
            let user = lookup(*email).await?;
            let start = match (user.active_plan(), user.plan_expires_at) {
                (Some(current), Some(expires)) if current == plan.id => expires.max(now_millis()),
                _ => now_millis(),
            };
            let expires = start + days * DAY_MS;
            db::set_plan(pool, &user.id, &plan.id, expires, "manual")
                .await
                .map_err(fail)?;
            let reference = format!("cli:{}:{}", user.id, now_millis());
            events::record_billing(
                pool,
                BillingEvent {
                    user_id: Some(&user.id),
                    provider: "manual",
                    kind: billing_kind::MANUAL_GRANT,
                    plan: Some(&plan.id),
                    reference: Some(&reference),
                    amount_cents: Some(0),
                    status: "succeeded",
                    detail: Some("command line"),
                    ..BillingEvent::default()
                },
            )
            .await;
            Ok(format!(
                "{} now has {} for {days} more day(s).",
                user.email, plan.name
            ))
        }
        ["revoke", email] => {
            let user = lookup(*email).await?;
            db::end_plan(pool, &user.id).await.map_err(fail)?;
            Ok(format!("{}'s plan has ended.", user.email))
        }
        ["show", email] => {
            let user = lookup(*email).await?;
            let plan = match user.active_plan() {
                Some(id) => catalog
                    .plan(id)
                    .await
                    .map(|plan| plan.name)
                    .unwrap_or_else(|| id.to_string()),
                None => "Free".into(),
            };
            Ok(format!(
                "{} · {} · status: {} · plan: {} · expires: {} · source: {}",
                user.email,
                user.display_name,
                user.status,
                plan,
                user.plan_expires_at
                    .map(|ms| ms.to_string())
                    .unwrap_or_else(|| "-".into()),
                user.plan_source.as_deref().unwrap_or("-"),
            ))
        }
        ["admin", "create", email, role, name @ ..] if !name.is_empty() => {
            let role = Role::parse(role)
                .ok_or("Role must be super_admin, admin, support or read_only.")?;
            let name = name.join(" ");
            let (id, temporary) = insert_admin(pool, email, &name, role).await.map_err(fail)?;
            cli_audit(
                pool,
                &config.auth_secret,
                "admin.create",
                &id,
                json!({ "email": email, "role": role }),
            )
            .await
            .map_err(fail)?;
            Ok(format!(
                "Created {} ({}).\nTemporary password: {temporary}\n\nSign in at {}/admin. You'll be asked to set up \
                 two-factor authentication and choose a new password. This password is shown only once.",
                email,
                role.label(),
                config.public_url.trim_end_matches('/'),
            ))
        }
        ["admin", "reset", email] => {
            let admin: Option<(String, String)> =
                sqlx::query_as("SELECT id, email FROM admins WHERE email = ?")
                    .bind(email.trim())
                    .fetch_optional(pool)
                    .await
                    .map_err(|error| error.to_string())?;
            let (id, email) = admin.ok_or_else(|| format!("No administrator uses {email}."))?;
            let temporary = reset_credentials(pool, &id, true, true)
                .await
                .map_err(fail)?
                .unwrap_or_default();
            sqlx::query("UPDATE admins SET disabled = 0 WHERE id = ?")
                .bind(&id)
                .execute(pool)
                .await
                .map_err(|error| error.to_string())?;
            cli_audit(
                pool,
                &config.auth_secret,
                "admin.reset",
                &id,
                json!({ "email": email, "password": true, "mfa": true }),
            )
            .await
            .map_err(fail)?;
            Ok(format!(
                "Reset {email}. Their sessions have ended and two-factor setup was cleared.\nTemporary password: {temporary}"
            ))
        }
        ["admin", "list"] => {
            let admins: Vec<(String, String, String, bool, bool)> = sqlx::query_as(
                "SELECT email, name, role, disabled, totp_secret IS NOT NULL FROM admins ORDER BY created_at",
            )
            .fetch_all(pool)
            .await
            .map_err(|error| error.to_string())?;
            if admins.is_empty() {
                return Ok("No administrators yet. Create one with: solis-server admin create <email> super_admin <name>".into());
            }
            Ok(admins
                .into_iter()
                .map(|(email, name, role, disabled, mfa)| {
                    let role = Role::parse(&role)
                        .map(Role::label)
                        .unwrap_or("Unknown role");
                    format!(
                        "{email} · {name} · {role} · {} · {}",
                        if mfa { "2FA on" } else { "2FA not set up" },
                        if disabled { "disabled" } else { "active" }
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"))
        }
        ["db", "backup"] => crate::maintenance::backup(pool, config).await,
        ["db", "reset"] => crate::maintenance::reset_preview(pool).await,
        ["db", "reset", phrase @ ..] => {
            crate::maintenance::reset(pool, config, &phrase.join(" ")).await
        }
        _ => Err(USAGE.to_string()),
    }
}

async fn plan_ids(catalog: &Catalog) -> String {
    catalog
        .plans()
        .await
        .into_iter()
        .map(|plan| plan.id)
        .collect::<Vec<_>>()
        .join(", ")
}
