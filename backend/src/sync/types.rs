//! Sync API types and errors.

use axum::{Json, http::StatusCode, response::IntoResponse};
use serde::Serialize;

use crate::api_error::{self, ApiErrorBody};
use crate::db_row::InvalidIdError;
use crate::imap::ImapError;
use crate::smtp::SmtpError;
use crate::sync::jmap_client::JmapError;

// ── API types ───────────────────────────────────────────────────────

/// Response for sync status endpoint.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatus {
    pub active_accounts: i64,
    pub syncing: bool,
}

/// Response for a sync operation.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncResponse {
    pub account_id: String,
    pub status: String,
    pub folders_synced: usize,
    pub messages_synced: usize,
    pub messages_updated: usize,
    pub messages_deleted: usize,
}

/// HTTP 202 body when a sync job is enqueued.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnqueuedSync {
    pub job_id: String,
    pub status: String,
}

/// Error type for sync operations.
#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error("account not found")]
    AccountNotFound,
    #[error("message not found")]
    MessageNotFound,
    #[error("account not active or sync disabled")]
    AccountDisabled,
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("imap error: {0}")]
    Imap(#[from] ImapError),
    #[error("jmap error: {0}")]
    Jmap(#[from] JmapError),
    #[error("smtp error: {0}")]
    Smtp(#[from] SmtpError),
    #[error("crypto error: {0}")]
    Crypto(String),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("internal error: {0}")]
    Internal(String),
    #[error("protocol error: {0}")]
    Protocol(String),
}

impl From<InvalidIdError> for SyncError {
    fn from(_: InvalidIdError) -> Self {
        Self::InvalidInput("invalid id".into())
    }
}

impl IntoResponse for SyncError {
    fn into_response(self) -> axum::response::Response {
        // 5xx/upstream variants carry hostnames, SQL detail, and protocol
        // chatter: log the full error server-side, answer "internal error".
        // 4xx variants are deliberate API surface and stay descriptive.
        let (status, message, code) = match &self {
            SyncError::AccountNotFound | SyncError::MessageNotFound => {
                (StatusCode::NOT_FOUND, self.to_string(), Some("not_found"))
            }
            SyncError::AccountDisabled | SyncError::InvalidInput(_) => (
                StatusCode::BAD_REQUEST,
                self.to_string(),
                Some("bad_request"),
            ),
            // Includes errors from credential storage and decoding.
            SyncError::Crypto(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal error".to_string(),
                Some("internal_error"),
            ),
            SyncError::Internal(msg) => {
                tracing::error!(error = %msg, "sync request failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal error".to_string(),
                    Some("internal_error"),
                )
            }
            // A read-only JMAP account (e.g. a scoped API token) is
            // actionable user information — surface it, don't mask it.
            SyncError::Jmap(jmap_err) if jmap_err.is_read_only() => (
                StatusCode::FORBIDDEN,
                "mail account is read-only; check the token's access level".to_string(),
                Some("account_read_only"),
            ),
            masked @ (SyncError::Database(_)
            | SyncError::Imap(_)
            | SyncError::Jmap(_)
            | SyncError::Smtp(_)
            | SyncError::Protocol(_)) => {
                tracing::error!(error = %masked, "sync request failed");
                let status = if matches!(masked, SyncError::Database(_)) {
                    StatusCode::INTERNAL_SERVER_ERROR
                } else {
                    StatusCode::BAD_GATEWAY
                };
                (
                    status,
                    "internal error".to_string(),
                    api_error::code_for_status(status),
                )
            }
        };
        (status, Json(ApiErrorBody::new(message, code))).into_response()
    }
}

/// Full `error: cause1: cause2: …` chain for operator logs. thiserror's
/// `Display` renders only the outermost layer — e.g. `ImapError::Imap` wraps
/// async-imap errors whose own Display is a bare "IMAP error", hiding the
/// actual protocol/IO cause. Server-side logs must use this; user-facing
/// storage keeps the coarse [`crate::jobs`]-side sanitization.
pub(crate) fn error_chain(err: &dyn std::error::Error) -> String {
    let mut chain = err.to_string();
    let mut source = err.source();
    while let Some(cause) = source {
        chain.push_str(": ");
        chain.push_str(&cause.to_string());
        source = cause.source();
    }
    chain
}
