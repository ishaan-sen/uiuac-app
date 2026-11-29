CREATE TABLE IF NOT EXISTS users (
    username TEXT PRIMARY KEY, 
    password_hash TEXT NOT NULL,
    is_admin INTEGER NOT NULL DEFAULT 0,
    created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE TABLE IF NOT EXISTS snippets (
    uuid TEXT PRIMARY KEY CHECK (length(uuid) = 36),
    owner TEXT REFERENCES users(username) ON DELETE CASCADE,
    is_public INTEGER NOT NULL,
    created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
    accessed_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
    title TEXT NOT NULL,
    content TEXT
);

CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY NOT NULL DEFAULT (lower(hex(randomblob(16)))),
    cookie TEXT UNIQUE NOT NULL CHECK(length(cookie) = 32),
    user TEXT REFERENCES users(username) ON DELETE CASCADE,
    created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
    accessed_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE VIEW IF NOT EXISTS active_sessions AS
SELECT * FROM sessions
WHERE accessed_at >= datetime('now', '-10 minutes');

DROP TRIGGER IF EXISTS delete_old_sessions;
CREATE TRIGGER delete_old_sessions
AFTER INSERT ON sessions
BEGIN
    DELETE FROM sessions
    WHERE accessed_at < datetime('now', '-10 minutes');
END;
