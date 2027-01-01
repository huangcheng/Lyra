//! Mail account management.
//!
//! Provides CRUD operations for multiple mail accounts per user,
//! encrypted credential storage, and automatic server configuration
//! probing (Thunderbird/Apple Mail style).
//!
//! See `docs/specs/2026-08-20-lyra-sync-and-protocols-spec.md`.

#![allow(clippy::doc_markdown)]

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post},
};
use chrono::{DateTime, Utc};
use sea_orm::sea_query::{Expr, Order, Query as Sq, SelectStatement};
use sea_orm::{
    ColumnTrait, Condition, ConnectionTrait, EntityTrait, QueryFilter, QueryResult, Value,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::api_error::ApiErrorBody;
use crate::auth::{AuthState, AuthUser};
use crate::crypto;
use crate::db_row::{IdParam, InvalidIdError, id_param};
use crate::entities::mail_account;
use crate::storage::DbPool;

/// Routes for account management.
pub fn routes() -> Router<AuthState> {
    Router::new()
        .route("/api/v1/accounts", get(list_accounts).post(create_account))
        .route(
            "/api/v1/accounts/{id}",
            get(get_account).put(update_account).delete(delete_account),
        )
        .route(
            "/api/v1/accounts/{id}/sync-errors",
            get(list_account_sync_errors),
        )
        .route("/api/v1/accounts/probe", post(probe_server_config))
        .route("/api/v1/accounts/test-connection", post(test_connection))
}

/// A mail account as returned by the API.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: String,
    pub display_name: String,
    pub email_address: String,
    pub protocol: String,
    pub imap_host: Option<String>,
    pub imap_port: Option<i32>,
    pub imap_security: Option<String>,
    pub smtp_host: Option<String>,
    pub smtp_port: Option<i32>,
    pub smtp_security: Option<String>,
    pub carddav_url: Option<String>,
    pub caldav_url: Option<String>,
    /// Compose signature (plain text or simple HTML), prepended on reply/forward.
    pub signature: Option<String>,
    /// `password` (HTTP Basic) or `bearer` (API token).
    pub auth_type: Option<String>,
    pub jmap_base_url: Option<String>,
    /// True when an encrypted PIM / app password is stored (never the secret).
    pub has_pim_credential: bool,
    pub is_active: bool,
    pub sync_enabled: bool,
    pub last_sync_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// Request to create a new mail account.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateAccountRequest {
    pub display_name: String,
    pub email_address: String,
    pub protocol: Option<String>,
    pub auth_type: Option<String>,
    pub password: String,
    pub imap_host: Option<String>,
    pub imap_port: Option<i32>,
    pub imap_security: Option<String>,
    pub smtp_host: Option<String>,
    pub smtp_port: Option<i32>,
    pub smtp_security: Option<String>,
    /// Base URL for JMAP discovery (`https://host` or `…/.well-known/jmap`).
    /// When omitted and `protocol` is `jmap`, derived as `https://{email-domain}`.
    pub jmap_base_url: Option<String>,
}

/// Request to update an existing mail account.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateAccountRequest {
    pub display_name: Option<String>,
    pub email_address: Option<String>,
    pub password: Option<String>,
    pub imap_host: Option<String>,
    pub imap_port: Option<i32>,
    pub imap_security: Option<String>,
    pub smtp_host: Option<String>,
    pub smtp_port: Option<i32>,
    pub smtp_security: Option<String>,
    pub carddav_url: Option<String>,
    pub caldav_url: Option<String>,
    pub signature: Option<String>,
    /// `password` (HTTP Basic) or `bearer` (API token) — repairable after
    /// creation so a mis-defaulted account need not be deleted.
    pub auth_type: Option<String>,
    pub jmap_base_url: Option<String>,
    pub is_active: Option<bool>,
    pub sync_enabled: Option<bool>,
    /// Write-only CardDAV/CalDAV app password (encrypted as `pim_credential`).
    pub pim_password: Option<String>,
    /// When true, clear the stored PIM credential.
    pub clear_pim_password: Option<bool>,
}

/// Request to probe server configuration.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeRequest {
    pub email_address: String,
    pub domain: Option<String>,
}

/// Server configuration probe result.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeResult {
    pub found: bool,
    pub source: Option<String>,
    pub protocol: String,
    /// The domain answers `/.well-known/jmap` (RFC 8620 discovery) — the
    /// account can be added as JMAP. Detection needs no credentials.
    pub jmap_supported: bool,
    /// Suggested auth: `"oauth2"` for Microsoft Outlook/365, otherwise omitted
    /// (password form). Frontend uses this to switch away from app-password UX.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth_method: Option<String>,
    pub imap_host: Option<String>,
    pub imap_port: Option<i32>,
    pub imap_security: Option<String>,
    pub smtp_host: Option<String>,
    pub smtp_port: Option<i32>,
    pub smtp_security: Option<String>,
}

/// Error type for account operations.
#[derive(Debug, thiserror::Error)]
pub enum AccountError {
    #[error("account not found")]
    NotFound,
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("encryption error: {0}")]
    Crypto(#[from] crypto::CryptoError),
    #[error("invalid input: {0}")]
    InvalidInput(String),
}

impl From<InvalidIdError> for AccountError {
    fn from(_: InvalidIdError) -> Self {
        Self::NotFound
    }
}

impl IntoResponse for AccountError {
    fn into_response(self) -> axum::response::Response {
        let (status, message, code) = match self {
            AccountError::NotFound => (StatusCode::NOT_FOUND, self.to_string(), Some("not_found")),
            AccountError::Database(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal error".into(),
                Some("internal_error"),
            ),
            AccountError::Crypto(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "encryption error".into(),
                Some("internal_error"),
            ),
            AccountError::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg, Some("bad_request")),
        };
        (status, Json(ApiErrorBody::new(message, code))).into_response()
    }
}

// ── SeaORM plumbing (entity queries on `db.orm()`) ──────────────────
//
// Entity PKs are `Uuid`, but SQLite rows carry legacy TEXT ids (tests use
// `"user-1"` etc.), so ids bind as strings on SQLite and native UUIDs on
// Postgres — the same split `db_row::id_param` makes — and read back through
// dialect-tolerant decoders below. Timestamps mirror that split: SQLite text
// is returned verbatim, Postgres `TIMESTAMPTZ` becomes RFC3339.

/// Unwrap the driver error SeaORM wraps so [`AccountError::Database`] keeps
/// reporting the underlying `sqlx::Error`; non-driver SeaORM errors become
/// `sqlx::Error::Protocol` with the original message.
fn orm_err(err: sea_orm::DbErr) -> AccountError {
    use sea_orm::RuntimeErr;
    let sqlx_err = match err {
        sea_orm::DbErr::Exec(RuntimeErr::SqlxError(e))
        | sea_orm::DbErr::Query(RuntimeErr::SqlxError(e))
        | sea_orm::DbErr::Conn(RuntimeErr::SqlxError(e)) => std::sync::Arc::try_unwrap(e)
            .unwrap_or_else(|shared| sqlx::Error::Protocol(shared.to_string())),
        other => sqlx::Error::Protocol(other.to_string()),
    };
    AccountError::from(sqlx_err)
}

/// Dialect-aware bind for a UUID-column id: TEXT on SQLite, native UUID on
/// Postgres. An unparseable id maps to [`AccountError::NotFound`] exactly as
/// `InvalidIdError` did through the macro layer.
fn id_value(db: &DbPool, id: &str) -> Result<Value, AccountError> {
    Ok(match id_param(db, id)? {
        IdParam::Text(s) => Value::String(Some(s)),
        IdParam::Uuid(u) => Value::Uuid(Some(u)),
    })
}

/// Nullable id column decode: `String` on SQLite, native UUID on Postgres.
fn row_opt_id(row: &QueryResult, col: &str) -> Result<Option<String>, AccountError> {
    if let Ok(text) = row.try_get::<Option<String>>("", col) {
        return Ok(text);
    }
    row.try_get::<Option<uuid::Uuid>>("", col)
        .map(|opt| opt.map(|u| u.to_string()))
        .map_err(orm_err)
}

fn row_id(row: &QueryResult, col: &str) -> Result<String, AccountError> {
    row_opt_id(row, col)?.ok_or_else(|| {
        AccountError::Database(sqlx::Error::Protocol(format!("missing column {col}")))
    })
}
fn row_opt_ts(row: &QueryResult, col: &str) -> Result<Option<String>, AccountError> {
    if let Ok(text) = row.try_get::<Option<String>>("", col) {
        return Ok(text.map(crate::db_row::normalize_ts_text));
    }
    row.try_get::<Option<DateTime<Utc>>>("", col)
        .map(|opt| opt.map(|t| t.to_rfc3339()))
        .map_err(orm_err)
}

fn row_ts(row: &QueryResult, col: &str) -> Result<String, AccountError> {
    Ok(row_opt_ts(row, col)?.unwrap_or_default())
}

/// The shared `mail_account` projection (old `ACCOUNT_SELECT` columns),
/// sourced from entity Columns so it cannot drift from the schema.
fn add_account_columns(query: &mut SelectStatement) {
    query.columns([
        mail_account::Column::Id,
        mail_account::Column::DisplayName,
        mail_account::Column::EmailAddress,
        mail_account::Column::Protocol,
        mail_account::Column::ImapHost,
        mail_account::Column::ImapPort,
        mail_account::Column::ImapSecurity,
        mail_account::Column::SmtpHost,
        mail_account::Column::SmtpPort,
        mail_account::Column::SmtpSecurity,
        mail_account::Column::CarddavUrl,
        mail_account::Column::CaldavUrl,
        mail_account::Column::Signature,
        mail_account::Column::AuthType,
        mail_account::Column::JmapBaseUrl,
        mail_account::Column::PimCredential,
        mail_account::Column::IsActive,
        mail_account::Column::SyncEnabled,
        mail_account::Column::LastSyncAt,
        mail_account::Column::CreatedAt,
        mail_account::Column::UpdatedAt,
    ]);
}

fn account_from_row(row: &QueryResult) -> Result<Account, AccountError> {
    Ok(Account {
        id: row_id(row, "id")?,
        display_name: row
            .try_get::<Option<String>>("", "display_name")
            .map_err(orm_err)?
            .unwrap_or_default(),
        email_address: row.try_get("", "email_address").map_err(orm_err)?,
        protocol: row.try_get("", "protocol").map_err(orm_err)?,
        imap_host: row.try_get("", "imap_host").map_err(orm_err)?,
        imap_port: row.try_get("", "imap_port").map_err(orm_err)?,
        imap_security: row.try_get("", "imap_security").map_err(orm_err)?,
        smtp_host: row.try_get("", "smtp_host").map_err(orm_err)?,
        smtp_port: row.try_get("", "smtp_port").map_err(orm_err)?,
        smtp_security: row.try_get("", "smtp_security").map_err(orm_err)?,
        carddav_url: row.try_get("", "carddav_url").map_err(orm_err)?,
        signature: row.try_get("", "signature").map_err(orm_err)?,
        auth_type: row.try_get("", "auth_type").map_err(orm_err)?,
        jmap_base_url: row.try_get("", "jmap_base_url").map_err(orm_err)?,
        caldav_url: row.try_get("", "caldav_url").map_err(orm_err)?,
        has_pim_credential: row
            .try_get::<Option<String>>("", "pim_credential")
            .ok()
            .flatten()
            .as_ref()
            .is_some_and(|s| !s.is_empty()),
        is_active: row.try_get("", "is_active").map_err(orm_err)?,
        sync_enabled: row.try_get("", "sync_enabled").map_err(orm_err)?,
        last_sync_at: row_opt_ts(row, "last_sync_at")?,
        created_at: row_ts(row, "created_at")?,
        updated_at: row_ts(row, "updated_at")?,
    })
}

/// Fetch one account scoped to `(id, user_id)`; absence means not found.
async fn find_account(db: &DbPool, id: Value, user: Value) -> Result<Account, AccountError> {
    let conn = db.orm();
    let mut stmt = Sq::select();
    add_account_columns(&mut stmt);
    stmt.from(mail_account::Entity)
        .and_where(mail_account::Column::Id.eq(id))
        .and_where(mail_account::Column::UserId.eq(user));
    let row = conn.query_one(&stmt).await.map_err(orm_err)?;
    match row {
        Some(r) => account_from_row(&r),
        None => Err(AccountError::NotFound),
    }
}

/// List all mail accounts for the authenticated user.
async fn list_accounts(
    State(state): State<AuthState>,
    AuthUser(user_id): AuthUser,
) -> Result<Json<Vec<Account>>, AccountError> {
    let db = state.db();
    let conn = db.orm();
    let user = id_value(db, &user_id)?;
    let mut stmt = Sq::select();
    add_account_columns(&mut stmt);
    stmt.from(mail_account::Entity)
        .and_where(mail_account::Column::UserId.eq(user))
        .order_by(mail_account::Column::CreatedAt, Order::Desc);

    let rows = conn.query_all(&stmt).await.map_err(orm_err)?;
    let accounts = rows
        .iter()
        .map(account_from_row)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Json(accounts))
}

/// Get a specific mail account by ID.
async fn get_account(
    State(state): State<AuthState>,
    Path(id): Path<String>,
    AuthUser(user_id): AuthUser,
) -> Result<Json<Account>, AccountError> {
    let db = state.db();
    let account = find_account(db, id_value(db, &id)?, id_value(db, &user_id)?).await?;
    Ok(Json(account))
}

#[derive(Debug, Deserialize)]
struct SyncErrorsQuery {
    limit: Option<u64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SyncErrorsResponse {
    items: Vec<crate::jobs::SyncErrorLogItem>,
}

/// GET /api/v1/accounts/{id}/sync-errors — recent failed sync jobs (operator detail).
async fn list_account_sync_errors(
    State(state): State<AuthState>,
    Path(id): Path<String>,
    Query(query): Query<SyncErrorsQuery>,
    AuthUser(user_id): AuthUser,
) -> Result<Json<SyncErrorsResponse>, AccountError> {
    let db = state.db();
    // Ownership check (404 if missing / not this user's).
    let _ = find_account(db, id_value(db, &id)?, id_value(db, &user_id)?).await?;
    let items = crate::jobs::list_sync_account_errors(db, &id, &user_id, query.limit.unwrap_or(20))
        .await
        .map_err(AccountError::Database)?;
    Ok(Json(SyncErrorsResponse { items }))
}

/// Create a new mail account.
#[allow(clippy::too_many_lines)]
async fn create_account(
    State(state): State<AuthState>,
    AuthUser(user_id): AuthUser,
    Json(body): Json<CreateAccountRequest>,
) -> Result<(StatusCode, Json<Account>), AccountError> {
    let db = state.db();

    // Validate email format (basic check)
    if !body.email_address.contains('@') {
        return Err(AccountError::InvalidInput("invalid email address".into()));
    }

    // Security modes are allowlisted: only tls / starttls (plaintext removed).
    let imap_security = body
        .imap_security
        .as_deref()
        .map(|s| crate::netsec::normalize_security_mode(s).map(str::to_string))
        .transpose()
        .map_err(AccountError::InvalidInput)?;
    let smtp_security = body
        .smtp_security
        .as_deref()
        .map(|s| crate::netsec::normalize_security_mode(s).map(str::to_string))
        .transpose()
        .map_err(AccountError::InvalidInput)?;

    // Get user's DEK for encryption
    let dek = AuthState::get_user_dek(state.db(), &user_id).await?;

    // Encrypt the password
    let encrypted = crypto::encrypt(&dek, body.password.as_bytes())?;
    let credential_json = serde_json::to_string(&encrypted)
        .map_err(|e| AccountError::InvalidInput(format!("credential serialization failed: {e}")))?;

    let id = Uuid::new_v7(uuid::Timestamp::now(uuid::NoContext)).to_string();
    let protocol = body.protocol.unwrap_or_else(|| "imap".into());
    let receive_protocol = if protocol == "jmap" {
        "jmap".to_string()
    } else {
        "imap".to_string()
    };
    let jmap_base_url = resolve_jmap_base_url(
        &protocol,
        body.jmap_base_url.as_deref(),
        &body.email_address,
    );
    let auth_type = body.auth_type.unwrap_or_else(|| "password".into());
    let send_protocol = choose_send_protocol(
        &protocol,
        jmap_base_url.as_deref(),
        &body.email_address,
        &body.password,
        &auth_type,
    )
    .await;
    let id_bind = id_value(db, &id)?;
    let user_bind = id_value(db, &user_id)?;

    // Column-level insert (not an ActiveModel): the entity PK is `Uuid`,
    // while SQLite rows carry legacy TEXT ids that only a raw value can
    // express. `created_at` / `updated_at` keep the table defaults, as before.
    let mut insert = Sq::insert();
    insert
        .into_table(mail_account::Entity)
        .columns([
            mail_account::Column::Id,
            mail_account::Column::UserId,
            mail_account::Column::DisplayName,
            mail_account::Column::EmailAddress,
            mail_account::Column::Protocol,
            mail_account::Column::AuthType,
            mail_account::Column::Credential,
            mail_account::Column::ImapHost,
            mail_account::Column::ImapPort,
            mail_account::Column::ImapSecurity,
            mail_account::Column::SmtpHost,
            mail_account::Column::SmtpPort,
            mail_account::Column::SmtpSecurity,
            mail_account::Column::JmapBaseUrl,
            mail_account::Column::IsActive,
            mail_account::Column::SyncEnabled,
            mail_account::Column::ReceiveProtocol,
            mail_account::Column::SendProtocol,
        ])
        .values_panic([
            Expr::val(id_bind),
            Expr::val(user_bind),
            Expr::val(body.display_name.as_str()),
            Expr::val(body.email_address.as_str()),
            Expr::val(protocol.as_str()),
            Expr::val(auth_type.as_str()),
            Expr::val(credential_json.as_str()),
            Expr::val(body.imap_host.clone()),
            Expr::val(body.imap_port),
            Expr::val(imap_security.clone()),
            Expr::val(body.smtp_host.clone()),
            Expr::val(body.smtp_port),
            Expr::val(smtp_security.clone()),
            Expr::val(jmap_base_url.clone()),
            Expr::val(true),
            Expr::val(true),
            Expr::val(receive_protocol.as_str()),
            Expr::val(send_protocol.as_str()),
        ]);
    db.orm().execute(&insert).await.map_err(orm_err)?;

    let now = chrono::Utc::now().to_rfc3339();
    if let Err(error) = crate::jobs::enqueue(
        db,
        &crate::jobs::JobPayload::SyncAccount {
            account_id: id.clone(),
            user_id: user_id.clone(),
        },
        &now,
    )
    .await
    {
        tracing::warn!(%error, account_id = %id, "failed to enqueue sync after create");
    }

    // Thunderbird-style: discover CardDAV/CalDAV while adding the account.
    // Best-effort — mail create must not fail if the provider has no DAV.
    let (carddav_url, caldav_url) = match crate::pim_dav::try_auto_discover_pim(
        db,
        &id,
        &body.email_address,
        &body.password,
        &auth_type,
    )
    .await
    {
        Some((c, l)) => (Some(c), Some(l)),
        None => (None, None),
    };

    Ok((
        StatusCode::CREATED,
        Json(Account {
            id,
            display_name: body.display_name,
            email_address: body.email_address,
            protocol,
            imap_host: body.imap_host,
            imap_port: body.imap_port,
            imap_security,
            smtp_host: body.smtp_host,
            smtp_port: body.smtp_port,
            smtp_security,
            carddav_url,
            caldav_url,
            signature: None,
            auth_type: Some(auth_type),
            jmap_base_url: jmap_base_url.clone(),
            has_pim_credential: false,
            is_active: true,
            sync_enabled: true,
            last_sync_at: None,
            created_at: now.clone(),
            updated_at: now,
        }),
    ))
}

/// Update an existing mail account.
#[allow(clippy::too_many_lines)]
async fn update_account(
    State(state): State<AuthState>,
    Path(id): Path<String>,
    AuthUser(user_id): AuthUser,
    Json(body): Json<UpdateAccountRequest>,
) -> Result<Json<Account>, AccountError> {
    let db = state.db();
    let conn = db.orm();

    let id_bind = id_value(db, &id)?;
    let user_bind = id_value(db, &user_id)?;

    // Verify account exists and belongs to user
    let mut probe = Sq::select();
    probe
        .column(mail_account::Column::Id)
        .from(mail_account::Entity)
        .and_where(mail_account::Column::Id.eq(id_bind.clone()))
        .and_where(mail_account::Column::UserId.eq(user_bind.clone()));
    if conn.query_one(&probe).await.map_err(orm_err)?.is_none() {
        return Err(AccountError::NotFound);
    }

    if let Some(email) = &body.email_address
        && !email.contains('@')
    {
        return Err(AccountError::InvalidInput("invalid email address".into()));
    }
    let imap_security = body
        .imap_security
        .as_deref()
        .map(|s| crate::netsec::normalize_security_mode(s).map(str::to_string))
        .transpose()
        .map_err(AccountError::InvalidInput)?;
    let smtp_security = body
        .smtp_security
        .as_deref()
        .map(|s| crate::netsec::normalize_security_mode(s).map(str::to_string))
        .transpose()
        .map_err(AccountError::InvalidInput)?;
    let carddav_url = normalize_optional_dav_url(body.carddav_url.as_deref())
        .map_err(AccountError::InvalidInput)?;
    let caldav_url = normalize_optional_dav_url(body.caldav_url.as_deref())
        .map_err(AccountError::InvalidInput)?;

    let has_update = body.display_name.is_some()
        || body.email_address.is_some()
        || body.is_active.is_some()
        || body.sync_enabled.is_some()
        || body.password.is_some()
        || body.imap_host.is_some()
        || body.imap_port.is_some()
        || body.imap_security.is_some()
        || body.carddav_url.is_some()
        || body.caldav_url.is_some()
        || body.signature.is_some()
        || body.auth_type.is_some()
        || body.jmap_base_url.is_some()
        || body.smtp_host.is_some()
        || body.smtp_port.is_some()
        || body.smtp_security.is_some()
        || body.pim_password.is_some()
        || body.clear_pim_password == Some(true);
    if !has_update {
        return Err(AccountError::InvalidInput("no fields to update".into()));
    }

    if let Some(p) = &body.pim_password
        && p.is_empty()
    {
        return Err(AccountError::InvalidInput(
            "pimPassword must not be empty (use clearPimPassword to remove)".into(),
        ));
    }

    let credential_json = if let Some(password) = &body.password {
        let dek = AuthState::get_user_dek(state.db(), &user_id).await?;
        let encrypted = crypto::encrypt(&dek, password.as_bytes())?;
        Some(serde_json::to_string(&encrypted).map_err(|e| {
            AccountError::InvalidInput(format!("credential serialization failed: {e}"))
        })?)
    } else {
        None
    };

    let clear_pim = body.clear_pim_password == Some(true);
    let pim_credential_set = if clear_pim {
        None
    } else if let Some(password) = &body.pim_password {
        let dek = AuthState::get_user_dek(state.db(), &user_id).await?;
        let encrypted = crypto::encrypt(&dek, password.as_bytes())?;
        Some(serde_json::to_string(&encrypted).map_err(|e| {
            AccountError::InvalidInput(format!("pim credential serialization failed: {e}"))
        })?)
    } else {
        None
    };

    // Partial update: `NotSet` skip equals the old `IFNULL(?, col)` semantics —
    // absent request fields leave the stored value untouched. `updated_at`
    // stamps on every update exactly as `datetime('now')` did.
    let mut updater = mail_account::Entity::update_many();
    if let Some(v) = &body.display_name {
        updater = updater.col_expr(mail_account::Column::DisplayName, Expr::val(v.as_str()));
    }
    if let Some(v) = &body.email_address {
        updater = updater.col_expr(mail_account::Column::EmailAddress, Expr::val(v.as_str()));
    }
    if let Some(v) = body.is_active {
        updater = updater.col_expr(mail_account::Column::IsActive, Expr::val(v));
    }
    if let Some(v) = body.sync_enabled {
        updater = updater.col_expr(mail_account::Column::SyncEnabled, Expr::val(v));
    }
    if let Some(v) = &credential_json {
        updater = updater.col_expr(mail_account::Column::Credential, Expr::val(v.as_str()));
    }
    if clear_pim {
        updater = updater.col_expr(
            mail_account::Column::PimCredential,
            Expr::val(Option::<String>::None),
        );
    } else if let Some(v) = &pim_credential_set {
        updater = updater.col_expr(mail_account::Column::PimCredential, Expr::val(v.as_str()));
    }
    if let Some(v) = &body.imap_host {
        updater = updater.col_expr(mail_account::Column::ImapHost, Expr::val(v.as_str()));
    }
    if let Some(v) = body.imap_port {
        updater = updater.col_expr(mail_account::Column::ImapPort, Expr::val(v));
    }
    if let Some(v) = &imap_security {
        updater = updater.col_expr(mail_account::Column::ImapSecurity, Expr::val(v.as_str()));
    }
    match carddav_url {
        DavUrlUpdate::Set(v) => {
            updater = updater.col_expr(mail_account::Column::CarddavUrl, Expr::val(v));
        }
        DavUrlUpdate::Clear => {
            updater = updater.col_expr(
                mail_account::Column::CarddavUrl,
                Expr::val(Option::<String>::None),
            );
        }
        DavUrlUpdate::Unchanged => {}
    }
    match caldav_url {
        DavUrlUpdate::Set(v) => {
            updater = updater.col_expr(mail_account::Column::CaldavUrl, Expr::val(v));
        }
        DavUrlUpdate::Clear => {
            updater = updater.col_expr(
                mail_account::Column::CaldavUrl,
                Expr::val(Option::<String>::None),
            );
        }
        DavUrlUpdate::Unchanged => {}
    }
    if let Some(v) = &body.signature {
        updater = updater.col_expr(mail_account::Column::Signature, Expr::val(v.as_str()));
    }
    if let Some(v) = &body.auth_type {
        let normalized = match v.as_str() {
            "bearer" => "bearer",
            _ => "password",
        };
        updater = updater.col_expr(mail_account::Column::AuthType, Expr::val(normalized));
    }
    if let Some(v) = &body.jmap_base_url {
        if !v.trim().is_empty() {
            crate::netsec::validate_server_url(v).map_err(AccountError::InvalidInput)?;
        }
        updater = updater.col_expr(
            mail_account::Column::JmapBaseUrl,
            if v.trim().is_empty() {
                Expr::val(Option::<String>::None)
            } else {
                Expr::val(v.trim_end_matches('/').to_owned())
            },
        );
    }
    if let Some(v) = &body.smtp_host {
        updater = updater.col_expr(mail_account::Column::SmtpHost, Expr::val(v.as_str()));
    }
    if let Some(v) = body.smtp_port {
        updater = updater.col_expr(mail_account::Column::SmtpPort, Expr::val(v));
    }
    if let Some(v) = &smtp_security {
        updater = updater.col_expr(mail_account::Column::SmtpSecurity, Expr::val(v.as_str()));
    }
    updater = updater.col_expr(mail_account::Column::UpdatedAt, Expr::current_timestamp());
    updater
        .filter(
            Condition::all()
                .add(mail_account::Column::Id.eq(id_bind.clone()))
                .add(mail_account::Column::UserId.eq(user_bind.clone())),
        )
        .exec(&conn)
        .await
        .map_err(orm_err)?;

    // Credential/host changes invalidate the cached JMAP session (the seam
    // cache keys on account id but binds base URL, login, and secret).
    if body.password.is_some()
        || body.email_address.is_some()
        || body.imap_host.is_some()
        || body.imap_port.is_some()
        || body.imap_security.is_some()
        || body.smtp_host.is_some()
        || body.smtp_port.is_some()
        || body.smtp_security.is_some()
    {
        crate::sync::jmap_client::JmapSeam::evict(&id);
    }

    let mut account = find_account(db, id_bind, user_bind).await?;

    // Re-run DAV discovery when the password is refreshed and the account
    // still has no homesets (and the caller did not set them explicitly).
    if body.password.is_some()
        && body.carddav_url.is_none()
        && body.caldav_url.is_none()
        && account.carddav_url.as_deref().unwrap_or("").is_empty()
        && account.caldav_url.as_deref().unwrap_or("").is_empty()
    {
        let auth = account.auth_type.as_deref().unwrap_or("password");
        if let Some(password) = &body.password
            && let Some((c, l)) = crate::pim_dav::try_auto_discover_pim(
                db,
                &id,
                &account.email_address,
                password,
                auth,
            )
            .await
        {
            account.carddav_url = Some(c);
            account.caldav_url = Some(l);
        }
    }

    Ok(Json(account))
}

/// What a CardDAV/CalDAV URL field in an update body means.
#[derive(Debug, PartialEq, Eq)]
enum DavUrlUpdate {
    /// Field absent — leave the stored URL alone.
    Unchanged,
    /// Empty string — clear the stored URL (PIM disconnect).
    Clear,
    /// A trimmed, netsec-validated URL.
    Set(String),
}

/// Normalize an optional CardDAV/CalDAV URL from an update body. Trailing '/'
/// is preserved — DAV homeset URLs conventionally end with one.
fn normalize_optional_dav_url(url: Option<&str>) -> Result<DavUrlUpdate, String> {
    let Some(v) = url else {
        return Ok(DavUrlUpdate::Unchanged);
    };
    let trimmed = v.trim();
    if trimmed.is_empty() {
        return Ok(DavUrlUpdate::Clear);
    }
    crate::netsec::validate_server_url(trimmed)?;
    Ok(DavUrlUpdate::Set(trimmed.to_string()))
}

/// Delete a mail account.
async fn delete_account(
    State(state): State<AuthState>,
    Path(id): Path<String>,
    AuthUser(user_id): AuthUser,
) -> Result<StatusCode, AccountError> {
    let db = state.db();

    let account_id = id.clone();
    let id = id_value(db, &id)?;
    let user_id = id_value(db, &user_id)?;
    let result = mail_account::Entity::delete_many()
        .filter(
            Condition::all()
                .add(mail_account::Column::Id.eq(id))
                .add(mail_account::Column::UserId.eq(user_id)),
        )
        .exec(&db.orm())
        .await
        .map_err(orm_err)?;

    if result.rows_affected == 0 {
        return Err(AccountError::NotFound);
    }

    // Drop the cached JMAP session so a re-created account never inherits it.
    crate::sync::jmap_client::JmapSeam::evict(&account_id);

    Ok(StatusCode::NO_CONTENT)
}

/// Resolve JMAP discovery base URL for a new account.
/// POST /api/v1/accounts/test-connection — dial the mailbox with the
/// dialog's credentials without persisting anything.
///
/// The test *executing* is a 200 even when the connection fails; `ok`
/// carries the verdict so the UI can render it inline. Receive path only:
/// IMAP login or JMAP session discovery (the SMTP leg is exercised by the
/// first real send).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TestConnectionRequest {
    pub email_address: String,
    pub protocol: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub auth_type: Option<String>,
    #[serde(default)]
    pub jmap_base_url: Option<String>,
    #[serde(default)]
    pub imap_host: Option<String>,
    #[serde(default)]
    pub imap_port: Option<i32>,
    #[serde(default)]
    pub imap_security: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ConnectionTestResponse {
    ok: bool,
    detail: String,
    folder_count: Option<i64>,
}

async fn test_connection(
    Json(body): Json<TestConnectionRequest>,
) -> Result<Json<ConnectionTestResponse>, AccountError> {
    let email = body.email_address.trim();
    let domain = extract_domain(email);
    crate::netsec::validate_domain(&domain).map_err(AccountError::InvalidInput)?;

    match body.protocol.as_str() {
        "jmap" => {
            let base = resolve_jmap_base_url("jmap", body.jmap_base_url.as_deref(), email)
                .ok_or_else(|| AccountError::InvalidInput("cannot resolve JMAP URL".into()))?;
            crate::netsec::validate_server_url(&base).map_err(AccountError::InvalidInput)?;
            match crate::sync::jmap_client::JmapSeam::connect_ephemeral(
                &base,
                email,
                &body.password,
                body.auth_type.as_deref().unwrap_or("password"),
            )
            .await
            {
                Ok(_) => Ok(Json(ConnectionTestResponse {
                    ok: true,
                    detail: "JMAP session established".into(),
                    folder_count: None,
                })),
                Err(e) => Ok(Json(ConnectionTestResponse {
                    ok: false,
                    detail: e.to_string(),
                    folder_count: None,
                })),
            }
        }
        "imap" => {
            let raw_host = body
                .imap_host
                .as_deref()
                .map(str::trim)
                .filter(|h| !h.is_empty())
                .ok_or_else(|| AccountError::InvalidInput("IMAP host is required".into()))?;
            // The host is a DNS name itself — validate it directly.
            // extract_domain is for email addresses and returns "" for any
            // bare host, which rejected every valid IMAP server.
            let host = validate_imap_host(raw_host).map_err(|_| {
                AccountError::InvalidInput(format!("invalid IMAP host '{raw_host}'"))
            })?;
            let port = body.imap_port.unwrap_or(993);
            let security = crate::netsec::normalize_security_mode(
                body.imap_security.as_deref().unwrap_or("tls"),
            )
            .map_err(AccountError::InvalidInput)?;
            let config = crate::imap::ImapConfig {
                host,
                port: u16::try_from(port).map_err(|_| AccountError::InvalidInput("port".into()))?,
                security: match security {
                    "starttls" => crate::imap::ImapSecurity::Starttls,
                    _ => crate::imap::ImapSecurity::Tls,
                },
                username: email.to_owned(),
                password: zeroize::Zeroizing::new(body.password.clone()),
                xoauth2: false,
            };
            match crate::imap::ImapClient::connect(&config).await {
                Ok(mut client) => {
                    let folders = client.list_folders().await;
                    let count = folders
                        .as_ref()
                        .ok()
                        .and_then(|f| i64::try_from(f.len()).ok());
                    let detail = match folders {
                        Ok(f) => format!("IMAP login succeeded · {} folders", f.len()),
                        Err(e) => format!("login succeeded, LIST failed: {e}"),
                    };
                    Ok(Json(ConnectionTestResponse {
                        ok: true,
                        detail,
                        folder_count: count,
                    }))
                }
                Err(e) => Ok(Json(ConnectionTestResponse {
                    ok: false,
                    detail: e.to_string(),
                    folder_count: None,
                })),
            }
        }
        other => Err(AccountError::InvalidInput(format!(
            "unsupported protocol '{other}'"
        ))),
    }
}

/// Providers whose JMAP endpoint lives on a dedicated host: the naive
/// `https://{domain}` guess lands on a login page or a redirect to a host
/// that does not serve `/.well-known/jmap` at all. Matched on the mailbox
/// domain exactly or as a parent (mail.fastmail.com → fastmail.com).
const JMAP_ENDPOINT_HINTS: &[(&str, &str)] = &[("fastmail.com", "https://api.fastmail.com")];

fn resolve_jmap_base_url(
    protocol: &str,
    explicit: Option<&str>,
    email_address: &str,
) -> Option<String> {
    if protocol != "jmap" {
        return None;
    }
    if let Some(url) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(url.to_owned());
    }
    let domain = extract_domain(email_address);
    if domain.is_empty() {
        return None;
    }
    for (pattern, base) in JMAP_ENDPOINT_HINTS {
        if domain == *pattern || domain.ends_with(&format!(".{pattern}")) {
            return Some((*base).to_owned());
        }
    }
    Some(format!("https://{domain}"))
}

/// Prefer JMAP EmailSubmission when the session advertises it; otherwise SMTP.
///
/// The probe is a session connect + capability check: `jmap-client` 0.4.2
/// cannot emit `Core/echo` (no Arguments variant), and the connect performs
/// the same authenticated round trip the retired probe did.
async fn choose_send_protocol(
    protocol: &str,
    jmap_base_url: Option<&str>,
    email: &str,
    password: &str,
    auth_type: &str,
) -> String {
    if protocol != "jmap" {
        return "smtp".into();
    }
    let Some(base) = jmap_base_url else {
        return "smtp".into();
    };
    match crate::sync::jmap_client::JmapSeam::connect_ephemeral(base, email, password, auth_type)
        .await
    {
        Ok(seam) if seam.supports_submission() => {
            tracing::info!(%email, "JMAP submission capability present; send_protocol=jmap");
            "jmap".into()
        }
        Ok(_) => {
            tracing::info!(%email, "JMAP session lacks submission; send_protocol=smtp");
            "smtp".into()
        }
        Err(err) => {
            tracing::warn!(%email, error = %err, "JMAP probe failed; send_protocol=smtp");
            "smtp".into()
        }
    }
}

/// Probe for server configuration (Thunderbird/Apple Mail style).
///
/// Tries multiple methods in order:
/// 1. Mozilla ISPDB (Thunderbird autoconfig)
/// 2. SRV records
/// 3. Common server name patterns
///
/// Authenticated only: the common-pattern probe makes outbound TCP
/// connections, so an open probe endpoint would be an internal port-scan
/// oracle. The domain is validated and resolved addresses are filtered
/// against private/loopback ranges before connecting.
async fn probe_server_config(
    AuthUser(_user_id): AuthUser,
    Json(body): Json<ProbeRequest>,
) -> Result<Json<ProbeResult>, AccountError> {
    let domain = body
        .domain
        .clone()
        .unwrap_or_else(|| extract_domain(&body.email_address));

    let domain = crate::netsec::validate_domain(&domain).map_err(AccountError::InvalidInput)?;

    // JMAP capability is cheap to detect and worth knowing on every path.
    let jmap_supported = probe_jmap_support(&domain).await;

    // Microsoft consumer / 365 domains should use OAuth2 (XOAUTH2), not a
    // password. ISPDB still returns outlook.office365.com + password auth,
    // which fails for modern Outlook accounts without an app password.
    if is_microsoft_mail_domain(&domain) {
        return Ok(Json(with_jmap_support(
            microsoft_oauth_probe_result("microsoft_domain"),
            jmap_supported,
        )));
    }
    if is_yandex_mail_domain(&domain) {
        return Ok(Json(with_jmap_support(
            yandex_oauth_probe_result("yandex_domain"),
            jmap_supported,
        )));
    }

    // Try Mozilla ISPDB first
    if let Some(config) = probe_mozilla_ispdb(&domain).await {
        return Ok(Json(with_jmap_support(
            annotate_oauth_probe(config),
            jmap_supported,
        )));
    }

    // Try SRV records
    if let Some(config) = probe_srv_records(&domain) {
        return Ok(Json(with_jmap_support(
            annotate_oauth_probe(config),
            jmap_supported,
        )));
    }

    // Try common patterns
    if let Some(config) = probe_common_patterns(&domain).await {
        return Ok(Json(with_jmap_support(
            annotate_oauth_probe(config),
            jmap_supported,
        )));
    }

    Ok(Json(with_jmap_support(
        ProbeResult {
            found: false,
            source: None,
            protocol: "imap".into(),
            jmap_supported: false,
            auth_method: None,
            imap_host: None,
            imap_port: None,
            imap_security: None,
            smtp_host: None,
            smtp_port: None,
            smtp_security: None,
        },
        jmap_supported,
    )))
}

/// Stamp the JMAP-support bit onto a probe outcome.
fn with_jmap_support(mut result: ProbeResult, jmap_supported: bool) -> ProbeResult {
    result.jmap_supported = jmap_supported;
    result
}

/// Detect JMAP support: `/.well-known/jmap` answering 200/401/403 means the
/// host speaks JMAP (RFC 8620 §2 discovery). No credentials are sent, so
/// redirects may be followed freely.
///
/// Tries the `api.` subdomain first (Fastmail serves discovery on
/// `api.fastmail.com` while `fastmail.com` redirect-chains into its
/// marketing site), then the bare domain. 15s per attempt: a slow network
/// must not read as "no JMAP" (Fastmail's redirect chain alone can take
/// 8-12s on a slow link).
async fn probe_jmap_support(domain: &str) -> bool {
    let Ok(client) = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
    else {
        return false;
    };
    // Both candidates concurrently: two sequential 8s timeouts would read
    // as "no JMAP" whenever the network is merely slow.
    let hosts = [format!("api.{domain}"), domain.to_string()];
    let (first, second) = tokio::join!(
        probe_one_jmap_host(&client, &hosts[0]),
        probe_one_jmap_host(&client, &hosts[1]),
    );
    first || second
}

/// One `/.well-known/jmap` candidate (see `probe_jmap_support`).
async fn probe_one_jmap_host(client: &reqwest::Client, host: &str) -> bool {
    let url = format!("https://{host}/.well-known/jmap");
    match client.get(&url).send().await {
        Ok(resp) => matches!(resp.status().as_u16(), 200 | 401 | 403),
        Err(_) => false,
    }
}

/// Extract domain from email address.
fn extract_domain(email: &str) -> String {
    email.split('@').nth(1).unwrap_or("").trim().to_lowercase()
}

/// Validate a user-supplied IMAP/SMTP host: strict DNS-name rules via
/// netsec (ASCII labels, no IP literals), normalized.
fn validate_imap_host(host: &str) -> Result<String, String> {
    crate::netsec::validate_domain(host)
}

/// Probe Mozilla ISPDB for autoconfig.
async fn probe_mozilla_ispdb(domain: &str) -> Option<ProbeResult> {
    // `domain` is validated by `validate_domain` before we get here, so it
    // contains only ASCII DNS labels and is safe to interpolate into the path.
    let url = format!("https://autoconfig.thunderbird.net/v1.1/{domain}");

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .ok()?;

    let resp = client.get(&url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }

    let body = resp.text().await.ok()?;
    parse_mozilla_autoconfig(&body)
}

/// Parse Mozilla autoconfig XML.
fn parse_mozilla_autoconfig(xml: &str) -> Option<ProbeResult> {
    let mut imap_host = None;
    let mut imap_port = None;
    let mut imap_security = None;
    let mut smtp_host = None;
    let mut smtp_port = None;
    let mut smtp_security = None;

    // Extract IMAP settings
    if let Some(start) = xml.find("<incomingServer type=\"imap\">") {
        let section = &xml[start..];
        imap_host = extract_xml_value(section, "hostname");
        imap_port = extract_xml_value(section, "port").and_then(|p| p.parse().ok());
        imap_security = extract_xml_value(section, "socketType");
    }

    // Extract SMTP settings
    if let Some(start) = xml.find("<outgoingServer type=\"smtp\">") {
        let section = &xml[start..];
        smtp_host = extract_xml_value(section, "hostname");
        smtp_port = extract_xml_value(section, "port").and_then(|p| p.parse().ok());
        smtp_security = extract_xml_value(section, "socketType");
    }

    if imap_host.is_some() || smtp_host.is_some() {
        Some(ProbeResult {
            found: true,
            source: Some("mozilla_ispdb".into()),
            protocol: "imap".into(),
            jmap_supported: false,
            auth_method: None,
            imap_host,
            imap_port,
            imap_security: normalize_security(imap_security.as_deref()),
            smtp_host,
            smtp_port,
            smtp_security: normalize_security(smtp_security.as_deref()),
        })
    } else {
        None
    }
}

/// Extract value from XML tag.
fn extract_xml_value(xml: &str, tag: &str) -> Option<String> {
    let start_tag = format!("<{tag}>");
    let end_tag = format!("</{tag}>");

    let start = xml.find(&start_tag)? + start_tag.len();
    let end = xml.find(&end_tag)?;
    Some(xml[start..end].trim().to_string())
}

/// Normalize security type to our format.
///
/// `plain`/`none` socket types map to `None`: plaintext transport is not
/// supported, so the probe result omits the mode and the UI keeps its
/// (encrypted) default instead of suggesting an insecure configuration.
fn normalize_security(security: Option<&str>) -> Option<String> {
    match security {
        Some("SSL" | "TLS") => Some("tls".into()),
        Some("STARTTLS") => Some("starttls".into()),
        Some("plain" | "none") => None,
        _ => Some("tls".into()),
    }
}

/// Probe SRV records for server configuration.
fn probe_srv_records(_domain: &str) -> Option<ProbeResult> {
    // SRV record lookup would go here
    // For now, return None to fall through to common patterns
    None
}

/// Probe common server name patterns.
async fn probe_common_patterns(domain: &str) -> Option<ProbeResult> {
    let common_hosts = vec![
        (format!("imap.{domain}"), 993u16, "tls"),
        (format!("mail.{domain}"), 993, "tls"),
        (format!("imap.{domain}"), 143, "starttls"),
        (format!("mail.{domain}"), 143, "starttls"),
    ];

    let smtp_hosts = vec![
        (format!("smtp.{domain}"), 587, "starttls"),
        (format!("smtp.{domain}"), 465, "tls"),
        (format!("mail.{domain}"), 587, "starttls"),
        (format!("mail.{domain}"), 465, "tls"),
    ];

    // Try to connect to common IMAP ports
    let mut imap_config = None;
    for (host, port, security) in &common_hosts {
        if try_tcp_connect(host, *port).await {
            imap_config = Some((host.clone(), i32::from(*port), security.to_string()));
            break;
        }
    }

    // Try to connect to common SMTP ports
    let mut smtp_config = None;
    for (host, port, security) in &smtp_hosts {
        if try_tcp_connect(host, *port).await {
            smtp_config = Some((host.clone(), i32::from(*port), security.to_string()));
            break;
        }
    }

    if imap_config.is_some() || smtp_config.is_some() {
        Some(ProbeResult {
            found: true,
            source: Some("common_patterns".into()),
            protocol: "imap".into(),
            jmap_supported: false,
            auth_method: None,
            imap_host: imap_config.as_ref().map(|c| c.0.clone()),
            imap_port: imap_config.as_ref().map(|c| c.1),
            imap_security: imap_config.as_ref().map(|c| c.2.clone()),
            smtp_host: smtp_config.as_ref().map(|c| c.0.clone()),
            smtp_port: smtp_config.as_ref().map(|c| c.1),
            smtp_security: smtp_config.as_ref().map(|c| c.2.clone()),
        })
    } else {
        None
    }
}

/// True for Microsoft consumer / 365 mailbox domains that should use OAuth2.
pub(crate) fn is_microsoft_mail_domain(domain: &str) -> bool {
    const EXACT: &[&str] = &[
        "outlook.com",
        "hotmail.com",
        "live.com",
        "live.in",
        "msn.com",
        "passport.com",
        "office365.com",
    ];
    let d = domain.trim().to_ascii_lowercase();
    if EXACT.iter().any(|e| *e == d) {
        return true;
    }
    d.ends_with(".outlook.com")
        || d.ends_with(".hotmail.com")
        || d.ends_with(".live.com")
        || d.ends_with(".msn.com")
        || d.ends_with(".onmicrosoft.com")
}

/// True for Yandex mailbox domains that should use OAuth2.
pub(crate) fn is_yandex_mail_domain(domain: &str) -> bool {
    const EXACT: &[&str] = &[
        "yandex.ru",
        "yandex.com",
        "ya.ru",
        "yandex.by",
        "yandex.kz",
        "yandex.ua",
        "yandex.com.tr",
        "yandex.az",
        "yandex.co.il",
        "yandex.lv",
        "yandex.ee",
        "yandex.lt",
        "yandex.md",
        "yandex.tj",
        "yandex.tm",
        "narod.ru",
    ];
    let d = domain.trim().to_ascii_lowercase();
    if EXACT.iter().any(|e| *e == d) {
        return true;
    }
    d.ends_with(".yandex.ru") || d.ends_with(".yandex.com")
}

pub(crate) fn is_yandex_mail_host(host: &str) -> bool {
    let h = host.trim().to_ascii_lowercase();
    h == "imap.yandex.com" || h == "smtp.yandex.com" || h.ends_with(".yandex.com")
}

pub(crate) fn is_microsoft_mail_host(host: &str) -> bool {
    let h = host.trim().to_ascii_lowercase();
    h == "outlook.office365.com"
        || h == "outlook.office.com"
        || h == "smtp-mail.outlook.com"
        || h.ends_with(".office365.com")
        || h.ends_with(".outlook.com")
}

fn microsoft_oauth_probe_result(source: &str) -> ProbeResult {
    ProbeResult {
        found: true,
        source: Some(source.into()),
        protocol: "imap".into(),
        jmap_supported: false,
        auth_method: Some("oauth2".into()),
        imap_host: Some("outlook.office365.com".into()),
        imap_port: Some(993),
        imap_security: Some("tls".into()),
        smtp_host: Some("smtp-mail.outlook.com".into()),
        smtp_port: Some(587),
        smtp_security: Some("starttls".into()),
    }
}

fn yandex_oauth_probe_result(source: &str) -> ProbeResult {
    ProbeResult {
        found: true,
        source: Some(source.into()),
        protocol: "imap".into(),
        jmap_supported: false,
        auth_method: Some("oauth2".into()),
        imap_host: Some("imap.yandex.com".into()),
        imap_port: Some(993),
        imap_security: Some("tls".into()),
        smtp_host: Some("smtp.yandex.com".into()),
        smtp_port: Some(465),
        smtp_security: Some("tls".into()),
    }
}

/// If ISPDB/SRV pointed at OAuth-capable mail hosts, prefer OAuth2 over password.
fn annotate_oauth_probe(mut result: ProbeResult) -> ProbeResult {
    let oauth_host = result
        .imap_host
        .as_deref()
        .is_some_and(|h| is_microsoft_mail_host(h) || is_yandex_mail_host(h))
        || result
            .smtp_host
            .as_deref()
            .is_some_and(|h| is_microsoft_mail_host(h) || is_yandex_mail_host(h));
    if oauth_host {
        result.auth_method = Some("oauth2".into());
    }
    result
}

/// Try to connect to a TCP port.
///
/// Resolves the hostname first and refuses to connect when every resolved
/// address is loopback/private/link-local/reserved (SSRF guard — wildcard
/// DNS names like `10.0.0.5.nip.io` must not reach internal hosts). When
/// resolution yields a mix, only public addresses are tried.
async fn try_tcp_connect(host: &str, port: u16) -> bool {
    // One budget per candidate, including DNS and all resolved addresses.
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        connect_public_host(host, port),
    )
    .await
    .unwrap_or(false)
}

async fn connect_public_host(host: &str, port: u16) -> bool {
    let Ok(addrs) = tokio::net::lookup_host((host, port)).await else {
        return false;
    };
    let public = crate::netsec::filter_public_addrs(addrs.map(|a| a.ip()));
    for ip in public {
        if tokio::net::TcpStream::connect(std::net::SocketAddr::new(ip, port))
            .await
            .is_ok()
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    #[test]
    fn imap_host_validation_accepts_real_mail_hosts() {
        // Regression: validation used to run extract_domain (email → domain,
        // returns "" for bare hosts) on the host, rejecting every IMAP server
        // including imap.qq.com.
        assert_eq!(
            validate_imap_host("imap.qq.com").as_deref(),
            Ok("imap.qq.com")
        );
        assert_eq!(
            validate_imap_host("imap.gmail.com").as_deref(),
            Ok("imap.gmail.com")
        );
        assert_eq!(
            validate_imap_host("IMAP.Outlook.Com.").as_deref(),
            Ok("imap.outlook.com")
        );
        assert!(validate_imap_host("imap.qq.com.").is_ok());
        assert!(validate_imap_host("").is_err());
        assert!(validate_imap_host("127.0.0.1").is_err());
        assert!(validate_imap_host("not a host").is_err());
    }

    #[test]
    fn dav_url_update_normalizes_and_clears() {
        // Absent field → no change.
        assert_eq!(
            normalize_optional_dav_url(None),
            Ok(DavUrlUpdate::Unchanged)
        );
        // Empty/whitespace → clear the stored URL (disconnect flow).
        assert_eq!(
            normalize_optional_dav_url(Some("")),
            Ok(DavUrlUpdate::Clear)
        );
        assert_eq!(
            normalize_optional_dav_url(Some("   ")),
            Ok(DavUrlUpdate::Clear)
        );
        // Valid URLs pass through trimmed; trailing '/' is preserved
        // (DAV homesets conventionally end with one).
        assert_eq!(
            normalize_optional_dav_url(Some("  https://dav.example.com/dav/ ")),
            Ok(DavUrlUpdate::Set("https://dav.example.com/dav/".into()))
        );
        // Local http is allowed (self-hosted DAV on LAN).
        assert!(normalize_optional_dav_url(Some("http://localhost:8080/remote.php/dav/")).is_ok());
        // Public http, non-http schemes, and junk are rejected.
        assert!(normalize_optional_dav_url(Some("http://dav.example.com/")).is_err());
        assert!(normalize_optional_dav_url(Some("ftp://dav.example.com/")).is_err());
        assert!(normalize_optional_dav_url(Some("not a url")).is_err());
    }

    #[test]
    fn jmap_base_url_uses_provider_hints_and_explicit_urls() {
        assert_eq!(
            resolve_jmap_base_url("jmap", None, "huangcheng@fastmail.com"),
            Some("https://api.fastmail.com".to_string())
        );
        assert_eq!(
            resolve_jmap_base_url("jmap", None, "x@mail.fastmail.com"),
            Some("https://api.fastmail.com".to_string())
        );
        assert_eq!(
            resolve_jmap_base_url("jmap", Some("https://custom.example.com"), "x@fastmail.com"),
            Some("https://custom.example.com".to_string())
        );
        assert_eq!(
            resolve_jmap_base_url("jmap", None, "x@example.org"),
            Some("https://example.org".to_string())
        );
        assert_eq!(resolve_jmap_base_url("imap", None, "x@fastmail.com"), None);
    }

    use super::*;

    #[test]
    fn normalize_security_allowlist_only() {
        assert_eq!(normalize_security(Some("SSL")), Some("tls".into()));
        assert_eq!(normalize_security(Some("TLS")), Some("tls".into()));
        assert_eq!(
            normalize_security(Some("STARTTLS")),
            Some("starttls".into())
        );
        // Plaintext is unsupported — never suggest it.
        assert_eq!(normalize_security(Some("plain")), None);
        assert_eq!(normalize_security(Some("none")), None);
        // Unknown → default to TLS (secure default).
        assert_eq!(normalize_security(Some("weird")), Some("tls".into()));
        assert_eq!(normalize_security(None), Some("tls".into()));
    }

    #[test]
    fn microsoft_domains_prefer_oauth2() {
        assert!(is_microsoft_mail_domain("live.in"));
        assert!(is_microsoft_mail_domain("outlook.com"));
        assert!(is_microsoft_mail_domain("Hotmail.Com"));
        assert!(is_microsoft_mail_domain("contoso.onmicrosoft.com"));
        assert!(!is_microsoft_mail_domain("fastmail.com"));
        assert!(!is_microsoft_mail_domain("example.com"));
    }

    #[test]
    fn microsoft_hosts_annotate_oauth2() {
        assert!(is_microsoft_mail_host("outlook.office365.com"));
        assert!(is_microsoft_mail_host("smtp-mail.outlook.com"));
        assert!(!is_microsoft_mail_host("imap.fastmail.com"));

        let annotated = annotate_oauth_probe(ProbeResult {
            found: true,
            source: Some("mozilla_ispdb".into()),
            protocol: "imap".into(),
            jmap_supported: false,
            auth_method: None,
            imap_host: Some("outlook.office365.com".into()),
            imap_port: Some(993),
            imap_security: Some("tls".into()),
            smtp_host: Some("smtp-mail.outlook.com".into()),
            smtp_port: Some(587),
            smtp_security: Some("starttls".into()),
        });
        assert_eq!(annotated.auth_method.as_deref(), Some("oauth2"));
    }
}
