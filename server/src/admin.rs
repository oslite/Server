use sqlx::SqlitePool;

use crate::db::{self, now_millis};
use crate::plans::{Plan, DAY_MS};

const USAGE: &str = "Usage:
  solis-server                         Start the server
  solis-server grant <email> <basic|enterprise> <days>
  solis-server revoke <email>
  solis-server show <email>";

pub fn usage() -> &'static str {
    USAGE
}

pub async fn run(pool: &SqlitePool, args: &[String]) -> Result<String, String> {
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
    match args {
        [command, email, plan, days] if command == "grant" => {
            let plan = Plan::parse(plan).ok_or("Plan must be basic or enterprise.")?;
            let days: i64 = days
                .parse()
                .ok()
                .filter(|days| *days > 0 && *days <= 3650)
                .ok_or("Days must be a number between 1 and 3650.")?;
            let user = lookup(email).await?;
            let start = match (user.active_plan(), user.plan_expires_at) {
                (Some(current), Some(expires)) if current == plan => expires.max(now_millis()),
                _ => now_millis(),
            };
            let expires = start + days * DAY_MS;
            db::set_plan(pool, &user.id, plan, expires, "manual")
                .await
                .map_err(|error| error.to_string())?;
            Ok(format!(
                "{} now has {} for {days} more day(s).",
                user.email,
                plan.name()
            ))
        }
        [command, email] if command == "revoke" => {
            let user = lookup(email).await?;
            db::end_plan(pool, &user.id)
                .await
                .map_err(|error| error.to_string())?;
            Ok(format!("{}'s plan has ended.", user.email))
        }
        [command, email] if command == "show" => {
            let user = lookup(email).await?;
            Ok(format!(
                "{} · {} · plan: {} · expires: {} · source: {}",
                user.email,
                user.display_name,
                user.active_plan().map(Plan::name).unwrap_or("Free"),
                user.plan_expires_at
                    .map(|ms| ms.to_string())
                    .unwrap_or_else(|| "-".into()),
                user.plan_source.as_deref().unwrap_or("-"),
            ))
        }
        _ => Err(USAGE.to_string()),
    }
}
