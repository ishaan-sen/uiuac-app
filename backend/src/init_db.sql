CREATE TABLE IF NOT EXISTS users (
    username TEXT PRIMARY KEY, 
    password_hash BLOB PRIMARY KEY NOT NULL CHECK(length(password_hash) = 32),
    is_admin INTEGER NOT NULL,
);

CREATE TABLE IF NOT EXISTS snippets (
    uuid TEXT PRIMARY KEY CHECK (length(uuid) = 36),
    owner TEXT REFERENCES users(username),
    is_public INTEGER NOT NULL,
    created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
    accessed_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
    content TEXT,
);

CREATE TABLE IF NOT EXISTS sessions (
    cookie TEXT PRIMARY KEY CHECK(length(cookie) = 36),
    user TEXT REFERENCES users(username),
    created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
    accessed_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
);
