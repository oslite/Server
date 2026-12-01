use std::sync::OnceLock;

use serde::Serialize;
use serde_json::Value;
use sqlx::SqlitePool;

use crate::db::now_millis;
use crate::error::ApiResult;
use crate::security::{hmac_sha256_hex, new_id};

const GENESIS: &str = "genesis";
const SEPARATOR: char = '\u{1f}';

static APPEND_LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();

pub struct Actor<'a> {
    pub admin_id: Option<&'a str>,
    pub email: &'a str,
    pub ip: &'a str,
    pub request_id: &'a str,
}

#[derive(Default)]
pub struct Entry<'a> {
    pub action: &'a str,
    pub target_type: Option<&'a str>,
    pub target_id: Option<&'a str>,
    pub success: bool,
    pub reason: Option<&'a str>,
    pub before: Option<Value>,
    pub after: Option<Value>,
}

#[derive(Clone, Debug, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct AuditRow {
    pub seq: i64,
    pub id: String,
    pub admin_id: Option<String>,
    pub admin_email: String,
    pub action: String,
    pub target_type: Option<String>,
    pub target_id: Option<String>,
    pub request_id: String,
    pub success: bool,
    pub reason: Option<String>,
    pub before_json: Option<String>,
    pub after_json: Option<String>,
    pub ip: Option<String>,
    pub created_at: i64,
    pub prev_hash: String,
    pub hash: String,
}

pub const AUDIT_COLUMNS: &str =
    "seq, id, admin_id, admin_email, action, target_type, target_id, request_id, success, \
     reason, before_json, after_json, ip, created_at, prev_hash, hash";

fn audit_key(auth_secret: &str) -> Vec<u8> {
    hex::decode(hmac_sha256_hex(
        auth_secret.as_bytes(),
        b"solis/admin-audit/v1",
    ))
    .expect("hex")
}

#[allow(clippy::too_many_arguments)]
fn digest(
    key: &[u8],
    prev_hash: &str,
    id: &str,
    admin_id: Option<&str>,
    admin_email: &str,
    action: &str,
    target_type: Option<&str>,
    target_id: Option<&str>,
    request_id: &str,
    success: bool,
    reason: Option<&str>,
    before_json: Option<&str>,
    after_json: Option<&str>,
    ip: Option<&str>,
    created_at: i64,
) -> String {
    let fields = [
        prev_hash,
        id,
        admin_id.unwrap_or(""),
        admin_email,
        action,
        target_type.unwrap_or(""),
        target_id.unwrap_or(""),
        request_id,
        if success { "1" } else { "0" },
        reason.unwrap_or(""),
        before_json.unwrap_or(""),
        after_json.unwrap_or(""),
        ip.unwrap_or(""),
        &created_at.to_string(),
    ];
    let mut message = String::new();
    for field in fields {
        message.push_str(&field.len().to_string());
        message.push(SEPARATOR);
        message.push_str(field);
        message.push(SEPARATOR);
    }
    hmac_sha256_hex(key, message.as_bytes())
}

fn row_digest(key: &[u8], row: &AuditRow) -> String {
    digest(
        key,
        &row.prev_hash,
        &row.id,
        row.admin_id.as_deref(),
        &row.admin_email,
        &row.action,
        row.target_type.as_deref(),
        row.target_id.as_deref(),
        &row.request_id,
        row.success,
        row.reason.as_deref(),
        row.before_json.as_deref(),
        row.after_json.as_deref(),
        row.ip.as_deref(),
        row.created_at,
    )
}

pub async fn append(
    pool: &SqlitePool,
    auth_secret: &str,
    actor: &Actor<'_>,
    entry: Entry<'_>,
) -> ApiResult<()> {
    let _guard = APPEND_LOCK
        .get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await;
    let key = audit_key(auth_secret);
    let mut transaction = pool.begin().await?;
    let prev_hash: String =
        sqlx::query_scalar("SELECT hash FROM admin_audit ORDER BY seq DESC LIMIT 1")
            .fetch_optional(&mut *transaction)
            .await?
            .unwrap_or_else(|| GENESIS.to_string());
    let id = new_id();
    let created_at = now_millis();
    let before_json = entry.before.map(|value| value.to_string());
    let after_json = entry.after.map(|value| value.to_string());
    let reason = entry
        .reason
        .map(|reason| reason.trim().chars().take(500).collect::<String>());
    let hash = digest(
        &key,
        &prev_hash,
        &id,
        actor.admin_id,
        actor.email,
        entry.action,
        entry.target_type,
        entry.target_id,
        actor.request_id,
        entry.success,
        reason.as_deref(),
        before_json.as_deref(),
        after_json.as_deref(),
        Some(actor.ip),
        created_at,
    );
    sqlx::query(
        "INSERT INTO admin_audit (id, admin_id, admin_email, action, target_type, target_id, request_id, success, reason, \
         before_json, after_json, ip, created_at, prev_hash, hash) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(actor.admin_id)
    .bind(actor.email)
    .bind(entry.action)
    .bind(entry.target_type)
    .bind(entry.target_id)
    .bind(actor.request_id)
    .bind(entry.success)
    .bind(reason.as_deref())
    .bind(before_json.as_deref())
    .bind(after_json.as_deref())
    .bind(actor.ip)
    .bind(created_at)
    .bind(&prev_hash)
    .bind(&hash)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Integrity {
    pub entries: i64,
    pub intact: bool,
    pub first_broken_seq: Option<i64>,
    pub problem: Option<String>,
    pub head_hash: Option<String>,
    pub checked_at: i64,
}

pub fn verify_rows(auth_secret: &str, rows: &[AuditRow]) -> Integrity {
    let key = audit_key(auth_secret);
    let mut expected_prev = GENESIS.to_string();
    for row in rows {
        if row.prev_hash != expected_prev {
            return broken(
                rows,
                row.seq,
                "An entry is missing or out of order before this point.",
            );
        }
        if row_digest(&key, row) != row.hash {
            return broken(
                rows,
                row.seq,
                "This entry was altered after it was written.",
            );
        }
        expected_prev = row.hash.clone();
    }
    Integrity {
        entries: rows.len() as i64,
        intact: true,
        first_broken_seq: None,
        problem: None,
        head_hash: rows.last().map(|row| row.hash.clone()),
        checked_at: now_millis(),
    }
}

fn broken(rows: &[AuditRow], seq: i64, problem: &str) -> Integrity {
    Integrity {
        entries: rows.len() as i64,
        intact: false,
        first_broken_seq: Some(seq),
        problem: Some(problem.to_string()),
        head_hash: rows.last().map(|row| row.hash.clone()),
        checked_at: now_millis(),
    }
}

pub async fn verify(pool: &SqlitePool, auth_secret: &str) -> ApiResult<Integrity> {
    let rows = sqlx::query_as::<_, AuditRow>(&format!(
        "SELECT {AUDIT_COLUMNS} FROM admin_audit ORDER BY seq"
    ))
    .fetch_all(pool)
    .await?;
    Ok(verify_rows(auth_secret, &rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chain(secret: &str, count: usize) -> Vec<AuditRow> {
        let key = audit_key(secret);
        let mut rows = Vec::new();
        let mut prev = GENESIS.to_string();
        for index in 0..count {
            let mut row = AuditRow {
                seq: index as i64 + 1,
                id: format!("id-{index}"),
                admin_id: Some("a1".into()),
                admin_email: "ops@example.com".into(),
                action: "user.disable".into(),
                target_type: Some("user".into()),
                target_id: Some(format!("u{index}")),
                request_id: format!("r{index}"),
                success: true,
                reason: Some("abuse".into()),
                before_json: Some("{\"status\":\"active\"}".into()),
                after_json: Some("{\"status\":\"disabled\"}".into()),
                ip: Some("203.0.113.9".into()),
                created_at: 1_700_000_000_000 + index as i64,
                prev_hash: prev.clone(),
                hash: String::new(),
            };
            row.hash = row_digest(&key, &row);
            prev = row.hash.clone();
            rows.push(row);
        }
        rows
    }

    #[test]
    fn intact_chain_verifies() {
        let rows = chain("s", 5);
        let result = verify_rows("s", &rows);
        assert!(result.intact);
        assert_eq!(result.entries, 5);
    }

    #[test]
    fn detects_edits_deletions_and_wrong_keys() {
        let mut edited = chain("s", 5);
        edited[2].reason = Some("nothing to see".into());
        let result = verify_rows("s", &edited);
        assert!(!result.intact);
        assert_eq!(result.first_broken_seq, Some(3));

        let mut removed = chain("s", 5);
        removed.remove(1);
        assert_eq!(verify_rows("s", &removed).first_broken_seq, Some(3));

        assert!(!verify_rows("other", &chain("s", 2)).intact);
    }

    #[test]
    fn field_boundaries_cannot_be_shifted() {
        let key = audit_key("s");
        let one = digest(
            &key, "p", "i", None, "a", "b", None, None, "r", true, None, None, None, None, 1,
        );
        let two = digest(
            &key, "p", "i", None, "ab", "", None, None, "r", true, None, None, None, None, 1,
        );
        assert_ne!(one, two);
    }
}
