use std::time::Instant;

use axum::extract::{Path, Query, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{QueryBuilder, Sqlite, SqlitePool};

use super::audit::{self, AuditRow, Entry, AUDIT_COLUMNS};
use super::auth::list_sessions_for;
use super::rbac::{Permission, Role};
use super::session::{admin_by_id, Admin, AdminRow, AdminView, ADMIN_COLUMNS};
use super::{like_pattern, require_reason, Paging};
use crate::catalog::RuntimeSettings;
use crate::db::now_millis;
use crate::error::{ApiError, ApiResult};
use crate::security::{generate_token, hash_secret, new_id};
use crate::state::SharedState;
use crate::validation::{normalize_email, validate_display_name};

const COUNTED_TABLES: [&str; 12] = [
    "users",
    "sessions",
    "devices",
    "usage_events",
    "billing_events",
    "auth_events",
    "crypto_orders",
    "plans",
    "ai_models",
    "admins",
    "admin_sessions",
    "admin_audit",
];

pub async fn overview(
    State(state): State<SharedState>,
    Admin(admin): Admin,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ViewSystem).await?;
    let pool = &state.db;
    let ping_started = Instant::now();
    let ping_ok = sqlx::query_scalar::<_, i64>("SELECT 1")
        .fetch_one(pool)
        .await
        .is_ok();
    let ping_ms = ping_started.elapsed().as_secs_f64() * 1000.0;
    let page_count: i64 = sqlx::query_scalar("PRAGMA page_count")
        .fetch_one(pool)
        .await?;
    let page_size: i64 = sqlx::query_scalar("PRAGMA page_size")
        .fetch_one(pool)
        .await?;
    let free_pages: i64 = sqlx::query_scalar("PRAGMA freelist_count")
        .fetch_one(pool)
        .await?;
    let journal: String = sqlx::query_scalar("PRAGMA journal_mode")
        .fetch_one(pool)
        .await?;
    let version: String = sqlx::query_scalar("SELECT sqlite_version()")
        .fetch_one(pool)
        .await?;
    let check: Vec<String> = sqlx::query_scalar("PRAGMA quick_check")
        .fetch_all(pool)
        .await?;
    let mut tables = Vec::new();
    for table in COUNTED_TABLES {
        let count: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}"))
            .fetch_one(pool)
            .await?;
        tables.push(json!({ "table": table, "rows": count }));
    }
    let migrations: Vec<(i64, String, bool)> = sqlx::query_as(
        "SELECT version, description, success FROM _sqlx_migrations ORDER BY version",
    )
    .fetch_all(pool)
    .await?;
    let config = &state.config;
    Ok(Json(json!({
        "server": {
            "version": env!("CARGO_PKG_VERSION"),
            "uptimeSeconds": state.started_at.elapsed().as_secs(),
            "publicUrl": config.public_url,
            "startedAt": now_millis() - state.started_at.elapsed().as_millis() as i64,
        },
        "database": {
            "ok": ping_ok && check.first().map(String::as_str) == Some("ok"),
            "pingMs": (ping_ms * 10.0).round() / 10.0,
            "sizeBytes": page_count * page_size,
            "freeBytes": free_pages * page_size,
            "journalMode": journal,
            "sqliteVersion": version,
            "integrity": check.into_iter().take(20).collect::<Vec<_>>(),
            "tables": tables,
            "migrations": migrations.iter().map(|(version, description, success)| json!({
                "version": version, "description": description, "success": success
            })).collect::<Vec<_>>(),
        },
        "integrations": {
            "ai": true,
            "stripe": config.stripe.is_some(),
            "paypal": config.paypal.is_some(),
            "nowpayments": config.nowpayments.is_some(),
            "email": config.smtp.is_some(),
            "geolocation": false,
        },
    })))
}

pub async fn roles(
    State(state): State<SharedState>,
    Admin(admin): Admin,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ViewSystem).await?;
    Ok(Json(json!({
        "roles": Role::ALL.iter().map(|role| json!({ "id": role, "label": role.label() })).collect::<Vec<_>>(),
        "permissions": Permission::ALL.iter().map(|permission| json!({
            "id": permission,
            "label": permission.label(),
            "roles": Role::ALL.iter().filter(|role| role.allows(*permission)).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    })))
}

pub async fn settings(
    State(state): State<SharedState>,
    Admin(admin): Admin,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ViewSystem).await?;
    Ok(Json(json!({
        "settings": state.catalog.settings().await,
        "emailConfigured": state.config.smtp.is_some(),
    })))
}

#[derive(Deserialize)]
pub struct SettingsInput {
    settings: RuntimeSettings,
    reason: Option<String>,
}

pub async fn update_settings(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Json(input): Json<SettingsInput>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ManageSettings).await?;
    let reason = require_reason(input.reason.as_deref())?;
    let before = state.catalog.settings().await;
    let saved = state
        .catalog
        .save_settings(&state.db, input.settings)
        .await?;
    admin
        .audit(
            &state,
            Entry {
                action: "settings.update",
                target_type: Some("settings"),
                target_id: Some("runtime"),
                success: true,
                reason: Some(&reason),
                before: Some(json!(before)),
                after: Some(json!(saved)),
            },
        )
        .await?;
    Ok(Json(json!({ "settings": saved })))
}

#[derive(Debug, Default, Deserialize)]
pub struct AuditFilters {
    action: Option<String>,
    admin: Option<String>,
    target: Option<String>,
    success: Option<String>,
    page: Option<i64>,
    #[serde(rename = "pageSize")]
    page_size: Option<i64>,
}

fn push_audit_filters(builder: &mut QueryBuilder<'_, Sqlite>, filters: &AuditFilters) {
    builder.push(" WHERE 1 = 1");
    if let Some(action) = filters
        .action
        .as_deref()
        .filter(|action| !action.is_empty() && action.len() < 60)
    {
        builder.push(" AND action LIKE ");
        builder.push_bind(format!("{}%", action.replace(['%', '_', '\\'], "")));
    }
    if let Some(email) = filters
        .admin
        .as_deref()
        .map(str::trim)
        .filter(|email| !email.is_empty())
    {
        builder.push(" AND admin_email LIKE ");
        builder.push_bind(like_pattern(email));
        builder.push(" ESCAPE '\\'");
    }
    if let Some(target) = filters
        .target
        .as_deref()
        .map(str::trim)
        .filter(|target| !target.is_empty())
    {
        builder.push(" AND target_id = ");
        builder.push_bind(target.to_string());
    }
    match filters.success.as_deref() {
        Some("true") => {
            builder.push(" AND success = 1");
        }
        Some("false") => {
            builder.push(" AND success = 0");
        }
        _ => {}
    }
}

pub async fn audit_log(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Query(filters): Query<AuditFilters>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ViewAudit).await?;
    let paging = Paging::new(filters.page, filters.page_size);
    let mut count = QueryBuilder::<Sqlite>::new("SELECT COUNT(*) FROM admin_audit");
    push_audit_filters(&mut count, &filters);
    let total: i64 = count.build_query_scalar().fetch_one(&state.db).await?;
    let mut list = QueryBuilder::<Sqlite>::new(format!("SELECT {AUDIT_COLUMNS} FROM admin_audit"));
    push_audit_filters(&mut list, &filters);
    list.push(" ORDER BY seq DESC LIMIT ");
    list.push_bind(paging.page_size);
    list.push(" OFFSET ");
    list.push_bind(paging.offset());
    let rows: Vec<AuditRow> = list.build_query_as().fetch_all(&state.db).await?;
    Ok(Json(paging.wrap(total, json!(rows))))
}

pub async fn verify_audit(
    State(state): State<SharedState>,
    Admin(admin): Admin,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ViewAudit).await?;
    let integrity = audit::verify(&state.db, &state.config.auth_secret).await?;
    Ok(Json(json!(integrity)))
}

async fn all_admins(pool: &SqlitePool) -> ApiResult<Vec<AdminRow>> {
    Ok(sqlx::query_as::<_, AdminRow>(&format!(
        "SELECT {ADMIN_COLUMNS} FROM admins ORDER BY created_at"
    ))
    .fetch_all(pool)
    .await?)
}

pub fn remaining_super_admins(admins: &[AdminRow], excluding: &str) -> usize {
    admins
        .iter()
        .filter(|admin| {
            admin.id != excluding && !admin.disabled && admin.role() == Role::SuperAdmin
        })
        .count()
}

pub async fn list_admins(
    State(state): State<SharedState>,
    Admin(admin): Admin,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ManageAdmins).await?;
    let admins = all_admins(&state.db).await?;
    let mut items = Vec::new();
    for row in &admins {
        let mut value = json!(AdminView::from(row));
        value["sessions"] = json!(list_sessions_for(&state, &row.id).await?);
        items.push(value);
    }
    Ok(Json(
        json!({ "admins": items, "currentId": admin.admin.id }),
    ))
}

pub async fn insert_admin(
    pool: &SqlitePool,
    email: &str,
    name: &str,
    role: Role,
) -> ApiResult<(String, String)> {
    let email = normalize_email(email)?;
    let name = validate_display_name(name)?;
    let temporary = generate_token();
    let hash = hash_secret(temporary.clone()).await?;
    let id = new_id();
    let now = now_millis();
    let result = sqlx::query(
        "INSERT INTO admins (id, email, name, role, password_hash, must_change_password, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, 1, ?, ?)",
    )
    .bind(&id)
    .bind(&email)
    .bind(&name)
    .bind(role.as_str())
    .bind(hash)
    .bind(now)
    .bind(now)
    .execute(pool)
    .await;
    match result {
        Ok(_) => Ok((id, temporary)),
        Err(error) => {
            let error = ApiError::from(error);
            if error.is_unique_violation() {
                Err(ApiError::Conflict(
                    "An administrator with that email already exists.".into(),
                ))
            } else {
                Err(error)
            }
        }
    }
}

pub async fn reset_credentials(
    pool: &SqlitePool,
    admin_id: &str,
    password: bool,
    mfa: bool,
) -> ApiResult<Option<String>> {
    let now = now_millis();
    let mut temporary = None;
    let mut transaction = pool.begin().await?;
    if password {
        let fresh = generate_token();
        sqlx::query("UPDATE admins SET password_hash = ?, must_change_password = 1, failed_logins = 0, locked_until = NULL, updated_at = ? WHERE id = ?")
            .bind(hash_secret(fresh.clone()).await?)
            .bind(now)
            .bind(admin_id)
            .execute(&mut *transaction)
            .await?;
        temporary = Some(fresh);
    }
    if mfa {
        sqlx::query("UPDATE admins SET totp_secret = NULL, totp_pending_secret = NULL, totp_last_step = NULL, failed_logins = 0, locked_until = NULL, updated_at = ? WHERE id = ?")
            .bind(now)
            .bind(admin_id)
            .execute(&mut *transaction)
            .await?;
        sqlx::query("DELETE FROM admin_recovery_codes WHERE admin_id = ?")
            .bind(admin_id)
            .execute(&mut *transaction)
            .await?;
    }
    sqlx::query("DELETE FROM admin_sessions WHERE admin_id = ?")
        .bind(admin_id)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(temporary)
}

#[derive(Deserialize)]
pub struct CreateAdminInput {
    email: String,
    name: String,
    role: String,
    reason: Option<String>,
}

pub async fn create_admin(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Json(input): Json<CreateAdminInput>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ManageAdmins).await?;
    let reason = require_reason(input.reason.as_deref())?;
    let role =
        Role::parse(&input.role).ok_or_else(|| ApiError::Validation("Choose a role.".into()))?;
    let (id, temporary) = insert_admin(&state.db, &input.email, &input.name, role).await?;
    let created = admin_by_id(&state, &id)
        .await?
        .ok_or_else(|| ApiError::internal("admin vanished"))?;
    admin
        .audit(
            &state,
            Entry {
                action: "admin.create",
                target_type: Some("admin"),
                target_id: Some(&id),
                success: true,
                reason: Some(&reason),
                after: Some(json!({ "email": created.email, "name": created.name, "role": role })),
                ..Entry::default()
            },
        )
        .await?;
    Ok(Json(
        json!({ "admin": AdminView::from(&created), "temporaryPassword": temporary }),
    ))
}

#[derive(Deserialize)]
pub struct UpdateAdminInput {
    name: Option<String>,
    role: Option<String>,
    disabled: Option<bool>,
    reason: Option<String>,
}

pub async fn update_admin(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Path(id): Path<String>,
    Json(input): Json<UpdateAdminInput>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ManageAdmins).await?;
    let reason = require_reason(input.reason.as_deref())?;
    let admins = all_admins(&state.db).await?;
    let target = admins
        .iter()
        .find(|row| row.id == id)
        .cloned()
        .ok_or_else(|| ApiError::NotFound("That administrator doesn't exist.".into()))?;
    let role = match input.role.as_deref() {
        Some(role) => {
            Role::parse(role).ok_or_else(|| ApiError::Validation("Choose a role.".into()))?
        }
        None => target.role(),
    };
    let disabled = input.disabled.unwrap_or(target.disabled);
    let name = match input.name.as_deref() {
        Some(name) => validate_display_name(name)?,
        None => target.name.clone(),
    };
    let demoting = role != target.role() || disabled != target.disabled;
    if target.id == admin.admin.id && demoting {
        return Err(ApiError::Conflict(
            "You can't change your own role or disable yourself.".into(),
        ));
    }
    let stays_super = role == Role::SuperAdmin && !disabled;
    if target.role() == Role::SuperAdmin
        && !target.disabled
        && !stays_super
        && remaining_super_admins(&admins, &target.id) == 0
    {
        return Err(ApiError::Conflict(
            "At least one active Super Administrator must remain.".into(),
        ));
    }
    sqlx::query("UPDATE admins SET name = ?, role = ?, disabled = ?, updated_at = ? WHERE id = ?")
        .bind(&name)
        .bind(role.as_str())
        .bind(disabled)
        .bind(now_millis())
        .bind(&target.id)
        .execute(&state.db)
        .await?;
    if demoting {
        sqlx::query("DELETE FROM admin_sessions WHERE admin_id = ?")
            .bind(&target.id)
            .execute(&state.db)
            .await?;
    }
    admin
        .audit(
            &state,
            Entry {
                action: "admin.update",
                target_type: Some("admin"),
                target_id: Some(&target.id),
                success: true,
                reason: Some(&reason),
                before: Some(json!({ "name": target.name, "role": target.role(), "disabled": target.disabled })),
                after: Some(json!({ "name": name, "role": role, "disabled": disabled })),
            },
        )
        .await?;
    let updated = admin_by_id(&state, &target.id)
        .await?
        .ok_or_else(|| ApiError::internal("admin vanished"))?;
    Ok(Json(json!({ "admin": AdminView::from(&updated) })))
}

#[derive(Deserialize)]
pub struct ReasonInput {
    reason: Option<String>,
}

async fn other_admin(state: &SharedState, admin: &Admin, id: &str) -> ApiResult<AdminRow> {
    if id == admin.0.admin.id {
        return Err(ApiError::Conflict(
            "Use your own account settings to change your password or two-factor setup.".into(),
        ));
    }
    admin_by_id(state, id)
        .await?
        .ok_or_else(|| ApiError::NotFound("That administrator doesn't exist.".into()))
}

pub async fn reset_admin_password(
    State(state): State<SharedState>,
    admin: Admin,
    Path(id): Path<String>,
    Json(input): Json<ReasonInput>,
) -> ApiResult<Json<Value>> {
    admin.0.require(&state, Permission::ManageAdmins).await?;
    let reason = require_reason(input.reason.as_deref())?;
    let target = other_admin(&state, &admin, &id).await?;
    let temporary = reset_credentials(&state.db, &target.id, true, false).await?;
    admin
        .0
        .audit(
            &state,
            Entry {
                action: "admin.password_reset",
                target_type: Some("admin"),
                target_id: Some(&target.id),
                success: true,
                reason: Some(&reason),
                ..Entry::default()
            },
        )
        .await?;
    Ok(Json(json!({ "temporaryPassword": temporary })))
}

pub async fn reset_admin_mfa(
    State(state): State<SharedState>,
    admin: Admin,
    Path(id): Path<String>,
    Json(input): Json<ReasonInput>,
) -> ApiResult<Json<Value>> {
    admin.0.require(&state, Permission::ManageAdmins).await?;
    let reason = require_reason(input.reason.as_deref())?;
    let target = other_admin(&state, &admin, &id).await?;
    let temporary = reset_credentials(&state.db, &target.id, true, true).await?;
    admin
        .0
        .audit(
            &state,
            Entry {
                action: "admin.mfa_reset",
                target_type: Some("admin"),
                target_id: Some(&target.id),
                success: true,
                reason: Some(&reason),
                after: Some(json!({ "passwordReset": true })),
                ..Entry::default()
            },
        )
        .await?;
    Ok(Json(json!({ "temporaryPassword": temporary })))
}

pub async fn revoke_admin_sessions(
    State(state): State<SharedState>,
    Admin(admin): Admin,
    Path(id): Path<String>,
    Json(input): Json<ReasonInput>,
) -> ApiResult<Json<Value>> {
    admin.require(&state, Permission::ManageAdmins).await?;
    let reason = require_reason(input.reason.as_deref())?;
    let target = admin_by_id(&state, &id)
        .await?
        .ok_or_else(|| ApiError::NotFound("That administrator doesn't exist.".into()))?;
    sqlx::query("DELETE FROM admin_sessions WHERE admin_id = ? AND id != ?")
        .bind(&target.id)
        .bind(&admin.session_id)
        .execute(&state.db)
        .await?;
    admin
        .audit(
            &state,
            Entry {
                action: "admin.sessions_revoked",
                target_type: Some("admin"),
                target_id: Some(&target.id),
                success: true,
                reason: Some(&reason),
                ..Entry::default()
            },
        )
        .await?;
    Ok(Json(json!({ "ok": true })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, role: Role, disabled: bool) -> AdminRow {
        AdminRow {
            id: id.into(),
            email: format!("{id}@example.com"),
            name: id.into(),
            role: role.as_str().into(),
            password_hash: String::new(),
            must_change_password: false,
            totp_secret: None,
            totp_pending_secret: None,
            totp_last_step: None,
            failed_logins: 0,
            locked_until: None,
            disabled,
            last_login_at: None,
            created_at: 0,
        }
    }

    #[test]
    fn counts_other_active_super_admins() {
        let admins = vec![
            row("a", Role::SuperAdmin, false),
            row("b", Role::SuperAdmin, true),
            row("c", Role::Admin, false),
        ];
        assert_eq!(remaining_super_admins(&admins, "a"), 0);
        assert_eq!(remaining_super_admins(&admins, "c"), 1);
    }
}
