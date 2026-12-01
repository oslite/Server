ALTER TABLE users ADD COLUMN status TEXT NOT NULL DEFAULT 'active';

ALTER TABLE users ADD COLUMN disabled_reason TEXT;

ALTER TABLE users ADD COLUMN plan_status TEXT;

ALTER TABLE users ADD COLUMN last_login_at INTEGER;

ALTER TABLE users ADD COLUMN last_active_at INTEGER;

CREATE INDEX idx_users_created ON users (created_at);

CREATE INDEX idx_users_stripe_subscription ON users (stripe_subscription_id);

CREATE INDEX idx_users_paypal_subscription ON users (paypal_subscription_id);

CREATE INDEX idx_users_plan ON users (plan, plan_expires_at);

ALTER TABLE sessions ADD COLUMN ip TEXT;

ALTER TABLE sessions ADD COLUMN user_agent TEXT;

ALTER TABLE sessions ADD COLUMN device_id TEXT;

CREATE INDEX idx_sessions_expires ON sessions (expires_at);

ALTER TABLE usage_events ADD COLUMN model TEXT;

ALTER TABLE usage_events ADD COLUMN status TEXT NOT NULL DEFAULT 'ok';

ALTER TABLE usage_events ADD COLUMN duration_ms INTEGER;

ALTER TABLE usage_events ADD COLUMN first_token_ms INTEGER;

ALTER TABLE usage_events ADD COLUMN conversation_ref TEXT;

ALTER TABLE usage_events ADD COLUMN error_kind TEXT;

CREATE INDEX idx_usage_events_time ON usage_events (created_at);

CREATE INDEX idx_usage_events_model_time ON usage_events (model, created_at);

CREATE INDEX idx_usage_events_conversation ON usage_events (conversation_ref);

CREATE TABLE plans (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    price_cents INTEGER NOT NULL,
    billing_interval TEXT NOT NULL DEFAULT 'month',
    monthly_usage_cents INTEGER,
    trial_days INTEGER NOT NULL DEFAULT 0,
    enabled INTEGER NOT NULL DEFAULT 1,
    sort_order INTEGER NOT NULL DEFAULT 0,
    stripe_price_id TEXT,
    paypal_plan_id TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

INSERT INTO plans (id, name, description, price_cents, sort_order, created_at, updated_at) VALUES
    ('basic', 'Basic', 'For individuals who use Solis most days.', 1999, 10, CAST(strftime('%s', 'now') AS INTEGER) * 1000, CAST(strftime('%s', 'now') AS INTEGER) * 1000),
    ('enterprise', 'Enterprise', 'Two and a half times the usage of Basic for heavy and professional work.', 4999, 20, CAST(strftime('%s', 'now') AS INTEGER) * 1000, CAST(strftime('%s', 'now') AS INTEGER) * 1000);

CREATE TABLE ai_models (
    id TEXT PRIMARY KEY NOT NULL,
    display_name TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    is_default INTEGER NOT NULL DEFAULT 0,
    fallback_model TEXT,
    max_output_tokens INTEGER NOT NULL DEFAULT 16000,
    input_micros_per_mtok INTEGER NOT NULL,
    output_micros_per_mtok INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

INSERT INTO ai_models (id, display_name, enabled, is_default, input_micros_per_mtok, output_micros_per_mtok, updated_at)
VALUES ('claude-opus-4-6', 'Solis Apex', 1, 1, 5000000, 25000000, CAST(strftime('%s', 'now') AS INTEGER) * 1000);

CREATE TABLE devices (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    device_id TEXT NOT NULL,
    label TEXT,
    first_seen_at INTEGER NOT NULL,
    last_seen_at INTEGER NOT NULL,
    last_ip TEXT,
    revoked_at INTEGER,
    UNIQUE (user_id, device_id)
);

CREATE INDEX idx_devices_device ON devices (device_id);

CREATE TABLE auth_events (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT REFERENCES users (id) ON DELETE SET NULL,
    email TEXT,
    event TEXT NOT NULL,
    success INTEGER NOT NULL,
    ip TEXT,
    user_agent TEXT,
    device_id TEXT,
    detail TEXT,
    created_at INTEGER NOT NULL
);

CREATE INDEX idx_auth_events_user ON auth_events (user_id, created_at);

CREATE INDEX idx_auth_events_ip ON auth_events (ip, created_at);

CREATE INDEX idx_auth_events_time ON auth_events (created_at);

CREATE INDEX idx_auth_events_event ON auth_events (event, created_at);

CREATE TABLE billing_events (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT REFERENCES users (id) ON DELETE SET NULL,
    provider TEXT NOT NULL,
    kind TEXT NOT NULL,
    plan TEXT,
    reference TEXT,
    amount_cents INTEGER,
    currency TEXT,
    status TEXT NOT NULL,
    detail TEXT,
    created_at INTEGER NOT NULL
);

CREATE INDEX idx_billing_events_user ON billing_events (user_id, created_at);

CREATE INDEX idx_billing_events_kind ON billing_events (kind, created_at);

CREATE INDEX idx_billing_events_reference ON billing_events (reference);

CREATE INDEX idx_billing_events_time ON billing_events (created_at);

CREATE TABLE admins (
    id TEXT PRIMARY KEY NOT NULL,
    email TEXT NOT NULL UNIQUE COLLATE NOCASE,
    name TEXT NOT NULL,
    role TEXT NOT NULL,
    password_hash TEXT NOT NULL,
    must_change_password INTEGER NOT NULL DEFAULT 1,
    totp_secret TEXT,
    totp_pending_secret TEXT,
    totp_last_step INTEGER,
    failed_logins INTEGER NOT NULL DEFAULT 0,
    locked_until INTEGER,
    disabled INTEGER NOT NULL DEFAULT 0,
    last_login_at INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE admin_recovery_codes (
    id TEXT PRIMARY KEY NOT NULL,
    admin_id TEXT NOT NULL REFERENCES admins (id) ON DELETE CASCADE,
    code_hash TEXT NOT NULL,
    used_at INTEGER
);

CREATE INDEX idx_admin_recovery_admin ON admin_recovery_codes (admin_id);

CREATE TABLE admin_sessions (
    id TEXT PRIMARY KEY NOT NULL,
    admin_id TEXT NOT NULL REFERENCES admins (id) ON DELETE CASCADE,
    token_hash TEXT NOT NULL UNIQUE,
    previous_token_hash TEXT,
    previous_valid_until INTEGER,
    csrf_token TEXT NOT NULL,
    stage TEXT NOT NULL,
    ip TEXT,
    user_agent TEXT,
    created_at INTEGER NOT NULL,
    rotated_at INTEGER NOT NULL,
    last_seen_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
);

CREATE INDEX idx_admin_sessions_admin ON admin_sessions (admin_id);

CREATE INDEX idx_admin_sessions_previous ON admin_sessions (previous_token_hash);

CREATE TABLE admin_audit (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    admin_id TEXT,
    admin_email TEXT NOT NULL,
    action TEXT NOT NULL,
    target_type TEXT,
    target_id TEXT,
    request_id TEXT NOT NULL,
    success INTEGER NOT NULL,
    reason TEXT,
    before_json TEXT,
    after_json TEXT,
    ip TEXT,
    created_at INTEGER NOT NULL,
    prev_hash TEXT NOT NULL,
    hash TEXT NOT NULL
);

CREATE INDEX idx_admin_audit_time ON admin_audit (created_at);

CREATE INDEX idx_admin_audit_target ON admin_audit (target_type, target_id);

CREATE TRIGGER admin_audit_no_update BEFORE UPDATE ON admin_audit
BEGIN
    SELECT RAISE(ABORT, 'audit entries are immutable');
END;

CREATE TRIGGER admin_audit_no_delete BEFORE DELETE ON admin_audit
BEGIN
    SELECT RAISE(ABORT, 'audit entries are immutable');
END;

CREATE TABLE admin_settings (
    key TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX idx_crypto_orders_user ON crypto_orders (user_id, created_at);
