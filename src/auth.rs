use argon2::{
    password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use axum::{
    async_trait,
    extract::FromRequestParts,
    http::request::Parts,
};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use tower_sessions::Session;

use crate::error::AppError;

pub const SESSION_USER_KEY: &str = "auth_user";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionUser {
    pub id: i32,
    pub username: String,
    pub full_name: String,
    pub email: Option<String>,
    pub role: String,
}

impl SessionUser {
    pub fn is_admin(&self) -> bool {
        self.role == "admin"
    }

    pub fn is_only_transport(&self) -> bool {
        self.role == "only_transport"
    }
}

#[async_trait]
impl<S> FromRequestParts<S> for SessionUser
where
    S: Send + Sync,
{
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let session = Session::from_request_parts(parts, state)
            .await
            .map_err(|_| AppError::Unauthorized)?;

        session
            .get::<SessionUser>(SESSION_USER_KEY)
            .await
            .map_err(|_| AppError::Unauthorized)?
            .ok_or(AppError::Unauthorized)
    }
}

pub fn hash_password(plain: &str) -> Result<String, AppError> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(plain.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| AppError::Internal(anyhow::anyhow!("Error hasheando clave: {e}")))
}

pub fn verify_password(plain: &str, hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(plain.as_bytes(), &parsed)
        .is_ok()
}

/// La migración inicial crea "admin" con un hash de relleno que no abre nada.
/// Acá se reemplaza por la clave de ADMIN_PASSWORD (solo mientras siga el relleno).
pub async fn bootstrap_admin(pool: &PgPool) -> Result<(), AppError> {
    let pending = sqlx::query_scalar::<_, i32>(
        "SELECT id FROM users WHERE username = 'admin' AND password_hash LIKE '%c2FsdHNhbHRzYWx0c2FsdA%'",
    )
    .fetch_optional(pool)
    .await?;
    let Some(id) = pending else { return Ok(()) };

    match std::env::var("ADMIN_PASSWORD") {
        Ok(password) if password.len() >= 8 => {
            sqlx::query("UPDATE users SET password_hash = $1 WHERE id = $2")
                .bind(hash_password(&password)?)
                .bind(id)
                .execute(pool)
                .await?;
            tracing::info!("Contraseña del usuario admin configurada desde ADMIN_PASSWORD");
        }
        _ => tracing::warn!("El usuario admin no tiene contraseña: definí ADMIN_PASSWORD (8 caracteres o más)"),
    }
    Ok(())
}

pub async fn authenticate(
    pool: &PgPool,
    username: &str,
    password: &str,
) -> Result<Option<SessionUser>, AppError> {
    let row = sqlx::query!(
        r#"
        SELECT id, username, full_name, email, password_hash, role
        FROM users
        WHERE username = $1 AND active = TRUE
        "#,
        username.trim()
    )
    .fetch_optional(pool)
    .await?;

    let Some(user) = row else {
        return Ok(None);
    };

    if !verify_password(password, &user.password_hash) {
        return Ok(None);
    }

    Ok(Some(SessionUser {
        id: user.id,
        username: user.username,
        full_name: user.full_name,
        email: user.email,
        role: user.role,
    }))
}
