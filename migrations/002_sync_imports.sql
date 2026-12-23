-- Vistas previas de sincronización Excel pendientes de aplicar.
CREATE TABLE IF NOT EXISTS sync_imports (
    id SERIAL PRIMARY KEY,
    user_id INT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    lines JSONB NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
