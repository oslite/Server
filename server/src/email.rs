use lettre::message::header::ContentType;
use lettre::message::Mailbox;
use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};

use crate::config::{SmtpConfig, SmtpSecurity};
use crate::error::{ApiError, ApiResult};

#[derive(Clone, Copy)]
pub enum EmailKind {
    Verification,
    PasswordReset,
}

pub async fn send_code(
    smtp: &SmtpConfig,
    to: &str,
    name: &str,
    code: &str,
    kind: EmailKind,
) -> ApiResult<()> {
    let (subject, intro) = match kind {
        EmailKind::Verification => (
            "Verify your Solis account",
            "Use this code to verify your email address in Solis:",
        ),
        EmailKind::PasswordReset => (
            "Reset your Solis password",
            "Use this code to reset your Solis password:",
        ),
    };
    let body = format!(
        "Hi {name},\n\n{intro}\n\n    {code}\n\nThe code expires in 15 minutes. \
         If you didn't request this, you can safely ignore this email.\n\n— Solis"
    );
    deliver(smtp, to, subject, body).await
}

pub async fn send_notice(
    smtp: &SmtpConfig,
    to: &str,
    subject: &str,
    body: String,
) -> ApiResult<()> {
    deliver(smtp, to, subject, body).await
}

async fn deliver(smtp: &SmtpConfig, to: &str, subject: &str, body: String) -> ApiResult<()> {
    let from: Mailbox = smtp.from.parse().map_err(ApiError::internal)?;
    let recipient: Mailbox = to
        .parse()
        .map_err(|_| ApiError::Validation("That email address isn't valid.".into()))?;
    let message = Message::builder()
        .from(from)
        .to(recipient)
        .subject(subject)
        .header(ContentType::TEXT_PLAIN)
        .body(body)
        .map_err(ApiError::internal)?;
    let builder = match smtp.security {
        SmtpSecurity::Tls => AsyncSmtpTransport::<Tokio1Executor>::relay(&smtp.host),
        SmtpSecurity::StartTls => AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&smtp.host),
    }
    .map_err(ApiError::internal)?;
    let transport = builder
        .port(smtp.port)
        .credentials(Credentials::new(
            smtp.username.clone(),
            smtp.password.clone(),
        ))
        .build();
    transport.send(message).await.map(|_| ()).map_err(|error| {
        tracing::warn!("email delivery failed: {error}");
        ApiError::Unavailable("We couldn't send the email right now. Try again shortly.".into())
    })
}
