use std::path::{Path, PathBuf};

use serde_json::json;
use sqlx::SqlitePool;

use crate::admin::auth::cli_audit;
use crate::config::Config;
use crate::db::now_millis;

pub const RESET_PHRASE: &str = "DELETE ALL USER DATA";
const BACKUP_PREFIX: &str = "solis-backup-";
const BACKUP_MAX_AGE_MS: i64 = 24 * 60 * 60 * 1000;

const USER_DATA_TABLES: &[&str] = &[
    "message_attachments",
    "messages",
    "conversations",
    "projects",
    "plugins",
    "user_settings",
    "usage_events",
    "usage_windows",
    "crypto_orders",
    "devices",
    "email_codes",
    "sessions",
    "billing_events",
    "auth_events",
    "users",
];

const KEPT_TABLES: &[&str] = &[
    "plans",
    "ai_models",
    "admin_settings",
    "admins",
    "admin_recovery_codes",
    "admin_sessions",
    "admin_audit",
];

pub fn database_file(database_url: &str) -> Option<PathBuf> {
    let path = database_url
        .strip_prefix("sqlite://")
        .or_else(|| database_url.strip_prefix("sqlite:"))?;
    let path = path.split('?').next()?;
    if path.is_empty() || path == ":memory:" {
        return None;
    }
    Some(PathBuf::from(path))
}

fn backup_folder(config: &Config) -> Result<PathBuf, String> {
    let file = database_file(&config.database_url)
        .ok_or("This command only works with a file database.")?;
    Ok(file
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from(".")))
}

async fn counts(pool: &SqlitePool, tables: &[&str]) -> Result<Vec<(String, i64)>, String> {
    let mut result = Vec::new();
    for table in tables {
        let count: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}"))
            .fetch_one(pool)
            .await
            .map_err(|error| error.to_string())?;
        result.push((table.to_string(), count));
    }
    Ok(result)
}

fn describe(counts: &[(String, i64)]) -> String {
    counts
        .iter()
        .map(|(table, count)| format!("  {table:<22} {count}"))
        .collect::<Vec<_>>()
        .join("\n")
}

pub async fn backup(pool: &SqlitePool, config: &Config) -> Result<String, String> {
    let folder = backup_folder(config)?;
    let target = folder.join(format!("{BACKUP_PREFIX}{}.db", now_millis()));
    let target_text = target.to_string_lossy().to_string();
    if target_text.contains('\'') {
        return Err(
            "The database folder name contains a quote, so it can't be backed up safely.".into(),
        );
    }
    sqlx::query(&format!("VACUUM INTO '{target_text}'"))
        .execute(pool)
        .await
        .map_err(|error| format!("Backup failed: {error}"))?;

    let copy = SqlitePool::connect(&format!("sqlite://{target_text}?mode=ro"))
        .await
        .map_err(|error| {
            format!("The backup was written but couldn't be opened to check it: {error}")
        })?;
    let check: String = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_one(&copy)
        .await
        .map_err(|error| error.to_string())?;
    let original = counts(pool, USER_DATA_TABLES).await?;
    let copied = counts(&copy, USER_DATA_TABLES).await?;
    copy.close().await;
    if check != "ok" || original != copied {
        return Err(format!(
            "The backup at {target_text} failed verification. Don't reset until a backup passes."
        ));
    }
    let size = std::fs::metadata(&target)
        .map(|meta| meta.len())
        .unwrap_or(0);
    cli_audit(
        pool,
        &config.auth_secret,
        "database.backup",
        "database",
        json!({ "file": target_text, "bytes": size }),
    )
    .await
    .map_err(|error| error.to_string())?;
    Ok(format!(
        "Backup written and verified: {target_text} ({size} bytes)\nIntegrity check: ok\nRecords copied:\n{}",
        describe(&copied)
    ))
}

fn recent_backup(folder: &Path) -> Option<PathBuf> {
    let now = now_millis();
    std::fs::read_dir(folder)
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            let stamp: i64 = name
                .strip_prefix(BACKUP_PREFIX)?
                .strip_suffix(".db")?
                .parse()
                .ok()?;
            (now - stamp <= BACKUP_MAX_AGE_MS && entry.metadata().ok()?.len() > 0)
                .then(|| entry.path())
        })
        .max()
}

pub async fn reset_preview(pool: &SqlitePool) -> Result<String, String> {
    Ok(format!(
        "A reset deletes every record in these tables:\n{}\n\nThese are kept: {}.\nDatabase structure and migrations are kept.\n\nTo continue: solis-server db reset \"{RESET_PHRASE}\"",
        describe(&counts(pool, USER_DATA_TABLES).await?),
        KEPT_TABLES.join(", ")
    ))
}

pub async fn reset(pool: &SqlitePool, config: &Config, phrase: &str) -> Result<String, String> {
    if phrase != RESET_PHRASE {
        return Err(format!(
            "The confirmation phrase must be exactly: {RESET_PHRASE}"
        ));
    }
    let folder = backup_folder(config)?;
    let backup = recent_backup(&folder)
        .ok_or("No backup from the last 24 hours was found. Run `solis-server db backup` first.")?;
    let before = counts(pool, USER_DATA_TABLES).await?;
    let mut transaction = pool.begin().await.map_err(|error| error.to_string())?;
    for table in USER_DATA_TABLES {
        sqlx::query(&format!("DELETE FROM {table}"))
            .execute(&mut *transaction)
            .await
            .map_err(|error| format!("Reset stopped at {table}; nothing was deleted: {error}"))?;
    }
    transaction
        .commit()
        .await
        .map_err(|error| error.to_string())?;
    sqlx::query("VACUUM")
        .execute(pool)
        .await
        .map_err(|error| error.to_string())?;
    cli_audit(
        pool,
        &config.auth_secret,
        "database.reset",
        "database",
        json!({ "backup": backup.to_string_lossy(), "deleted": before.iter().map(|(table, count)| json!({ "table": table, "rows": count })).collect::<Vec<_>>() }),
    )
    .await
    .map_err(|error| error.to_string())?;
    Ok(format!(
        "Reset complete. Deleted:\n{}\n\nBackup kept at {}.\nRestart the service in Railway so no old sessions remain in memory.",
        describe(&before),
        backup.to_string_lossy()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_database_file() {
        assert_eq!(
            database_file("sqlite:///data/solis.db?mode=rwc"),
            Some(PathBuf::from("/data/solis.db"))
        );
        assert_eq!(
            database_file("sqlite:solis.db"),
            Some(PathBuf::from("solis.db"))
        );
        assert_eq!(database_file("sqlite::memory:"), None);
    }

    #[test]
    fn reset_order_deletes_children_first() {
        let position = |name: &str| {
            USER_DATA_TABLES
                .iter()
                .position(|table| *table == name)
                .unwrap()
        };
        assert!(position("messages") < position("conversations"));
        assert!(position("conversations") < position("projects"));
        assert!(position("sessions") < position("users"));
        assert_eq!(USER_DATA_TABLES.last(), Some(&"users"));
    }
}
