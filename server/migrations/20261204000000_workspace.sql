CREATE TABLE projects (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    instructions TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX idx_projects_user ON projects (user_id, updated_at DESC);

CREATE TABLE conversations (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    project_id TEXT REFERENCES projects (id) ON DELETE SET NULL,
    title TEXT NOT NULL,
    model TEXT,
    pinned_at INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX idx_conversations_user ON conversations (user_id, updated_at DESC);

CREATE INDEX idx_conversations_project ON conversations (project_id);

CREATE INDEX idx_conversations_pinned ON conversations (user_id, pinned_at);

CREATE TABLE messages (
    id TEXT PRIMARY KEY NOT NULL,
    conversation_id TEXT NOT NULL REFERENCES conversations (id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('user', 'assistant')),
    content TEXT NOT NULL,
    model TEXT,
    status TEXT NOT NULL CHECK (status IN ('complete', 'streaming', 'stopped', 'error')),
    error TEXT,
    created_at INTEGER NOT NULL,
    UNIQUE (conversation_id, seq)
);

CREATE INDEX idx_messages_conversation ON messages (conversation_id, seq);

CREATE TABLE message_attachments (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    message_id TEXT REFERENCES messages (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    size INTEGER NOT NULL,
    language TEXT NOT NULL,
    content TEXT NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE INDEX idx_message_attachments_message ON message_attachments (message_id);

CREATE INDEX idx_message_attachments_pending ON message_attachments (user_id, message_id);

CREATE TABLE plugins (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    instructions TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX idx_plugins_user ON plugins (user_id);

CREATE TABLE user_settings (
    user_id TEXT PRIMARY KEY NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    preferred_model TEXT,
    response_style TEXT NOT NULL DEFAULT 'auto',
    notifications_enabled INTEGER NOT NULL DEFAULT 1,
    interface TEXT NOT NULL DEFAULT '{}',
    ai_preferences TEXT NOT NULL DEFAULT '{}',
    notification_preferences TEXT NOT NULL DEFAULT '{}',
    code_preferences TEXT NOT NULL DEFAULT '{}',
    updated_at INTEGER NOT NULL
);

UPDATE ai_models SET display_name = 'Solis-1.0' WHERE id = 'claude-opus-4-6' AND display_name = 'Solis Apex';

ALTER TABLE users ADD COLUMN avatar TEXT;
