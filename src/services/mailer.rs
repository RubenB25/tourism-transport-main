use lettre::{
    message::{header::ContentType, Mailbox},
    transport::smtp::authentication::Credentials,
    AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
};
use sqlx::PgPool;

use crate::{config::AppConfig, error::AppError};

pub async fn send_composed_email(
    pool: &PgPool,
    cfg: &AppConfig,
    user_id: i32,
    entity_type: &str,
    entity_id: i32,
    to_email: &str,
    subject: &str,
    header_html: &str,
    body_html: &str,
    signature_html: &str,
) -> Result<(), AppError> {
    let full_html = format!("{header_html}\n{body_html}\n{signature_html}");

    let smtp_host = cfg
        .smtp_host
        .as_deref()
        .ok_or_else(|| AppError::Validation("El servidor SMTP no está configurado en .env".into()))?;
    let smtp_user = cfg
        .smtp_user
        .as_deref()
        .ok_or_else(|| AppError::Validation("Falta SMTP_USER en .env".into()))?;
    let smtp_pass = cfg
        .smtp_pass
        .as_deref()
        .ok_or_else(|| AppError::Validation("Falta SMTP_PASS en .env".into()))?;

    let from_mailbox: Mailbox = cfg
        .smtp_from
        .parse()
        .map_err(|_| AppError::Validation("Dirección SMTP_FROM inválida".into()))?;
    let to_mailbox: Mailbox = to_email
        .trim()
        .parse()
        .map_err(|_| AppError::Validation(format!("Email destinatario inválido: {to_email}")))?;

    let email = Message::builder()
        .from(from_mailbox)
        .to(to_mailbox)
        .subject(subject)
        .header(ContentType::TEXT_HTML)
        .body(full_html.clone())
        .map_err(|e| AppError::External(format!("Error armando correo: {e}")))?;

    let creds = Credentials::new(smtp_user.to_string(), smtp_pass.to_string());
    let mailer = AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(smtp_host)
        .map_err(|e| AppError::External(format!("Error conectando relay SMTP: {e}")))?
        .port(cfg.smtp_port)
        .credentials(creds)
        .build();

    mailer
        .send(email)
        .await
        .map_err(|e| AppError::External(format!("Error enviando correo: {e}")))?;

    sqlx::query!(
        r#"
        INSERT INTO message_logs (entity_type, entity_id, recipient_email, subject, body_html, sent_by)
        VALUES ($1, $2, $3, $4, $5, $6)
        "#,
        entity_type,
        entity_id,
        to_email.trim(),
        subject,
        full_html,
        user_id
    )
    .execute(pool)
    .await?;

    Ok(())
}
