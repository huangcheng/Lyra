//! Durable SQL job queue and capped worker pool for mailbox sync.
//!
//! HTTP enqueues; workers `claim_due` and dispatch through `App`.
//! See `docs/specs/2026-08-22-lyra-plugin-kernel-spec.md` §5–6.

#![allow(clippy::doc_markdown)]
#![allow(clippy::missing_errors_doc)]

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use sea_orm::sea_query::{Expr, Order, Query as Sq};
use sea_orm::{
    ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
    Statement, Value,
};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore};
use zeroize::Zeroizing;

use crate::auth::AuthState;
use crate::backup::BackupError;
use crate::entities::{jobs, mail_account, message};
use crate::kernel::App;
use crate::storage::DbPool;
use crate::sync::SyncError;

/// Job payload stored as JSON in `jobs.payload`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JobPayload {
    SyncAccount {
        account_id: String,
        user_id: String,
    },
    UnsnoozeMessage {
        message_id: String,
    },
    SendMessage {
        account_id: String,
        outbound: serde_json::Value,
    },
    /// Full-instance backup export. `password_wrapped` is the archive
    /// password as an `EncryptedCredential` JSON envelope under the user DEK
    /// — the jobs table never holds it in plaintext. The kv progress/report
    /// key is the jobs row id (`job.id`), not a payload field.
    ExportBackup {
        user_id: String,
        artifact_id: String,
        password_wrapped: String,
    },
    ImportBackup {
        user_id: String,
        upload_id: String,
        password_wrapped: String,
    },
}

/// A row claimed by a worker (`status = running`).
#[derive(Debug, Clone)]
pub struct ClaimedJob {
    pub id: String,
    #[allow(dead_code)]
    pub status: String,
    pub payload: JobPayload,
}

// ── SeaORM plumbing ──────────────────────────────────────────────────
//
// `jobs` ids are TEXT in both dialects (UUIDv7 strings, not native UUID
// columns), so no Uuid/TEXT split applies here. Timestamp columns are also
// TEXT on both engines — the Postgres default even casts NOW() to ::TEXT —
// so stamps bind as UTC text rather than an engine-side expression, which
// keeps the assignment type valid on Postgres.

/// Unwrap the driver error SeaORM wraps so callers keep a `sqlx::Error`;
/// non-driver SeaORM errors become `sqlx::Error::Protocol`.
fn orm_err(err: sea_orm::DbErr) -> sqlx::Error {
    use sea_orm::RuntimeErr;
    match err {
        sea_orm::DbErr::Exec(RuntimeErr::SqlxError(e))
        | sea_orm::DbErr::Query(RuntimeErr::SqlxError(e))
        | sea_orm::DbErr::Conn(RuntimeErr::SqlxError(e)) => std::sync::Arc::try_unwrap(e)
            .unwrap_or_else(|shared| sqlx::Error::Protocol(shared.to_string())),
        other => sqlx::Error::Protocol(other.to_string()),
    }
}

/// Decode a `RETURNING id, payload, status` row into a claimed job. Payload
/// JSON that fails to parse surfaces as `sqlx::Error::Decode`, exactly like
/// the macro-layer row mapping did.
fn claimed_from_row(row: &sea_orm::QueryResult) -> Result<ClaimedJob, sqlx::Error> {
    let id: String = row.try_get("", "id").map_err(orm_err)?;
    let status: String = row.try_get("", "status").map_err(orm_err)?;
    let payload_json: String = row.try_get("", "payload").map_err(orm_err)?;
    let payload =
        serde_json::from_str(&payload_json).map_err(|e| sqlx::Error::Decode(Box::new(e)))?;
    Ok(ClaimedJob {
        id,
        status,
        payload,
    })
}

/// TEXT stamp shaped like the legacy writers: `datetime('now')`-style second
/// precision on SQLite; the migration-default `(NOW() AT TIME ZONE 'UTC')
/// ::TEXT` shape (micro precision) on Postgres.
fn updated_at_value(db: &DbPool) -> Value {
    let fmt = match db {
        #[cfg(feature = "mysql")]
        DbPool::Mysql(_) | DbPool::Sqlite(_) => "%Y-%m-%d %H:%M:%S",
        #[cfg(not(feature = "mysql"))]
        DbPool::Sqlite(_) => "%Y-%m-%d %H:%M:%S",
        #[cfg(feature = "postgres")]
        DbPool::Postgres(_) => "%Y-%m-%d %H:%M:%S%.6f",
    };
    Value::String(Some(chrono::Utc::now().format(fmt).to_string()))
}

/// Dialect-aware bind for UUID-typed foreign-key ids (`message`, `mail_account`).
fn fk_id_value(db: &DbPool, id: &str) -> Result<Value, sqlx::Error> {
    use crate::db_row::{IdParam, id_param};
    Ok(match id_param(db, id).map_err(sqlx::Error::from)? {
        IdParam::Text(s) => Value::String(Some(s)),
        IdParam::Uuid(u) => Value::Uuid(Some(u)),
    })
}

/// Per-account in-flight set so a second sync is skipped while one is running.
#[derive(Default)]
pub struct InFlight {
    accounts: Mutex<HashSet<String>>,
}

impl InFlight {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn try_begin(&self, account_id: &str) -> bool {
        self.accounts.lock().await.insert(account_id.to_string())
    }

    pub async fn finish(&self, account_id: &str) {
        self.accounts.lock().await.remove(account_id);
    }

    pub async fn contains(&self, account_id: &str) -> bool {
        self.accounts.lock().await.contains(account_id)
    }
}

fn payload_kind(payload: &JobPayload) -> &'static str {
    match payload {
        JobPayload::SyncAccount { .. } => "sync_account",
        JobPayload::UnsnoozeMessage { .. } => "unsnooze_message",
        JobPayload::SendMessage { .. } => "send_message",
        JobPayload::ExportBackup { .. } => "export_backup",
        JobPayload::ImportBackup { .. } => "import_backup",
    }
}

/// Persist a pending job. `run_at` is RFC3339 or `datetime('now')` text.
pub async fn enqueue(
    db: &DbPool,
    payload: &JobPayload,
    run_at: &str,
) -> Result<String, sqlx::Error> {
    let id = uuid::Uuid::now_v7().to_string();
    let kind = payload_kind(payload);
    let json = serde_json::to_string(payload).map_err(|e| sqlx::Error::Encode(Box::new(e)))?;
    let mut insert = Sq::insert();
    insert
        .into_table(jobs::Entity)
        .columns([
            jobs::Column::Id,
            jobs::Column::Kind,
            jobs::Column::RunAt,
            jobs::Column::Payload,
            jobs::Column::Status,
        ])
        .values_panic([
            Expr::val(id.as_str()),
            Expr::val(kind),
            Expr::val(run_at),
            Expr::val(json.as_str()),
            Expr::val("pending"),
        ]);
    db.orm().execute(&insert).await.map_err(orm_err)?;
    Ok(id)
}

/// Read view of one job row for the backup job-status endpoint. The payload
/// is deserialized only for the caller-ownership check; malformed JSON
/// yields `None` (the row then never matches a backup variant, so the
/// endpoint answers 404 rather than leaking the row).
pub(crate) struct JobStatus {
    pub status: String,
    #[allow(dead_code)]
    pub last_error: Option<String>,
    pub payload: Option<JobPayload>,
}

/// Look up one job's status by id. Columns are selected individually (like
/// the other job paths) so TEXT stamps never decode through the entity model.
pub(crate) async fn job_status(
    db: &DbPool,
    job_id: &str,
) -> Result<Option<JobStatus>, sqlx::Error> {
    let row = jobs::Entity::find()
        .filter(jobs::Column::Id.eq(job_id))
        .select_only()
        .column(jobs::Column::Status)
        .column(jobs::Column::LastError)
        .column(jobs::Column::Payload)
        .into_tuple::<(String, Option<String>, String)>()
        .one(&db.orm())
        .await
        .map_err(orm_err)?;
    Ok(row.map(|(status, last_error, payload_json)| JobStatus {
        status,
        last_error,
        payload: serde_json::from_str(&payload_json).ok(),
    }))
}

/// SQL for [`claim_due`] per engine. The updated stamp is bound (not a
/// literal) because the column is TEXT on both engines; only placeholders
/// differ.
const CLAIM_DUE_SQL_SQLITE: &str = r"
        UPDATE jobs
        SET status = 'running', updated_at = ?
        WHERE id = (
            SELECT id FROM jobs
            WHERE status = 'pending' AND run_at <= ?
            ORDER BY run_at ASC, created_at ASC
            LIMIT 1
        )
        RETURNING id, payload, status
        ";

#[cfg(feature = "postgres")]
const CLAIM_DUE_SQL_POSTGRES: &str = r"
        UPDATE jobs
        SET status = 'running', updated_at = $2
        WHERE id = (
            SELECT id FROM jobs
            WHERE status = 'pending' AND run_at <= $1
            ORDER BY run_at ASC, created_at ASC
            LIMIT 1
        )
        RETURNING id, payload, status
        ";

/// Atomically claim the oldest due pending job and mark it `running`.
///
/// Single-statement UPDATE…RETURNING (valid on both engines), executed as a
/// raw parameterized statement on the SeaORM connection.
#[allow(dead_code)]
pub async fn claim_due(db: &DbPool, now: &str) -> Result<Option<ClaimedJob>, sqlx::Error> {
    let stmt = match db.backend() {
        DbBackend::Sqlite => Statement::from_sql_and_values(
            DbBackend::Sqlite,
            CLAIM_DUE_SQL_SQLITE,
            [updated_at_value(db), Value::from(now)],
        ),
        #[cfg(feature = "postgres")]
        DbBackend::Postgres => Statement::from_sql_and_values(
            DbBackend::Postgres,
            CLAIM_DUE_SQL_POSTGRES,
            [Value::from(now), updated_at_value(db)],
        ),
        other => {
            return Err(sqlx::Error::Protocol(format!(
                "jobs: unsupported backend {other:?}"
            )));
        }
    };
    let row = db.orm().query_one_raw(stmt).await.map_err(orm_err)?;
    row.as_ref().map(claimed_from_row).transpose()
}

/// Claim the next due job whose account is not already in-flight.
pub async fn claim_next(
    db: &DbPool,
    now: &str,
    inflight: &InFlight,
) -> Result<Option<ClaimedJob>, sqlx::Error> {
    let mut stmt = Sq::select();
    stmt.columns([jobs::Column::Id, jobs::Column::Payload])
        .from(jobs::Entity)
        .and_where(jobs::Column::Status.eq("pending"))
        .and_where(jobs::Column::RunAt.lte(now.to_owned()))
        .order_by(jobs::Column::RunAt, Order::Asc)
        .order_by(jobs::Column::CreatedAt, Order::Asc);
    let rows = db.orm().query_all(&stmt).await.map_err(orm_err)?;

    for row in &rows {
        let id: String = row.try_get("", "id").map_err(orm_err)?;
        let payload_json: String = row.try_get("", "payload").map_err(orm_err)?;
        let Ok(payload) = serde_json::from_str::<JobPayload>(&payload_json) else {
            continue;
        };
        if let JobPayload::SyncAccount { account_id, .. } = &payload
            && inflight.contains(account_id).await
        {
            continue;
        }
        // CAS claim: exactly one worker flips `pending` → `running`.
        let claimed = jobs::Entity::update_many()
            .col_expr(jobs::Column::Status, Expr::val("running"))
            .col_expr(jobs::Column::UpdatedAt, Expr::val(updated_at_value(db)))
            .filter(
                sea_orm::Condition::all()
                    .add(jobs::Column::Id.eq(id.clone()))
                    .add(jobs::Column::Status.eq("pending")),
            )
            .exec(&db.orm())
            .await
            .map_err(orm_err)?;
        if claimed.rows_affected == 1 {
            return Ok(Some(ClaimedJob {
                id,
                status: "running".into(),
                payload,
            }));
        }
    }
    Ok(None)
}

/// Reset leftover `running` rows so a restarted worker can claim them.
pub async fn reclaim_stale_running(db: &DbPool) -> Result<u64, sqlx::Error> {
    let result = jobs::Entity::update_many()
        .col_expr(jobs::Column::Status, Expr::val("pending"))
        .col_expr(jobs::Column::UpdatedAt, Expr::val(updated_at_value(db)))
        .filter(jobs::Column::Status.eq("running"))
        .exec(&db.orm())
        .await
        .map_err(orm_err)?;
    Ok(result.rows_affected)
}

/// Acquire a worker permit, then claim. The permit is held for the job's
/// lifetime so `running` cannot exceed `SYNC_MAX_CONCURRENT`.
pub async fn try_claim_with_permit(
    db: &DbPool,
    now: &str,
    inflight: &InFlight,
    sem: &Arc<Semaphore>,
) -> Result<Option<(ClaimedJob, OwnedSemaphorePermit)>, sqlx::Error> {
    let Ok(permit) = Arc::clone(sem).try_acquire_owned() else {
        return Ok(None);
    };
    match claim_next(db, now, inflight).await? {
        Some(job) => Ok(Some((job, permit))),
        None => Ok(None),
    }
}

/// Map a sync failure to a fixed, safe category string for `jobs.last_error`.
///
/// Whitelist, not blacklist: raw error text is never persisted, because it can
/// echo credentials, tokens, usernames, or server chatter.
fn sanitize_error(err: &SyncError) -> &'static str {
    match err {
        SyncError::Imap(crate::imap::ImapError::Login(_)) => "auth error",
        SyncError::Imap(crate::imap::ImapError::Timeout) => "IMAP timeout",
        SyncError::Imap(_) => "IMAP error",
        SyncError::Jmap(crate::sync::jmap_client::JmapError::Authentication(_)) => "auth error",
        SyncError::Jmap(_) => "JMAP error",
        SyncError::Smtp(smtp) => smtp.job_category(),
        SyncError::Database(_) => "database error",
        SyncError::Protocol(_) => "protocol error",
        SyncError::Crypto(_) => "credential error",
        _ => "sync failed",
    }
}

const ERROR_DETAIL_CAP: usize = 2048;

/// Scrub a cause chain for operator UI storage: drop credential-like spans,
/// keep hostnames and protocol phrases. Truncates to [`ERROR_DETAIL_CAP`].
pub(crate) fn scrub_error_detail(raw: &str) -> String {
    // Lazy regexes: compiled once per process.
    static RE_PASSWORD: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static RE_BEARER: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static RE_TOKENISH: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static RE_JSON_SECRET: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static RE_BYTE_DUMP: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();

    let re_password = RE_PASSWORD.get_or_init(|| {
        regex::Regex::new(r"(?i)(password|passwd|pwd)\s*[=:]\s*\S+").expect("password regex")
    });
    let re_bearer = RE_BEARER.get_or_init(|| {
        regex::Regex::new(r"(?i)bearer\s+[A-Za-z0-9._\-+=/]+").expect("bearer regex")
    });
    let re_tokenish = RE_TOKENISH.get_or_init(|| {
        // Long opaque runs that look like API tokens / session secrets.
        regex::Regex::new(r"(?i)(access_token|refresh_token|client_secret|api[_-]?key|authorization)\s*[=:]\s*\S+")
            .expect("tokenish regex")
    });
    let re_json_secret = RE_JSON_SECRET.get_or_init(|| {
        regex::Regex::new(
            r#"(?i)"(password|passwd|secret|token|access_token|refresh_token|client_secret)"\s*:\s*"[^"]*""#,
        )
        .expect("json secret regex")
    });
    let re_byte_dump = RE_BYTE_DUMP
        .get_or_init(|| regex::Regex::new(r"input:\s*\[[0-9,\s]{40,}\]").expect("byte dump regex"));

    let mut s = re_password.replace_all(raw, "$1=***").into_owned();
    s = re_bearer.replace_all(&s, "Bearer ***").into_owned();
    s = re_tokenish.replace_all(&s, "$1=***").into_owned();
    s = re_json_secret.replace_all(&s, r#""$1":"***""#).into_owned();
    // Nom/async-imap parse errors dump the entire wire buffer as `input: [42, 32, …]`.
    s = re_byte_dump.replace_all(&s, "input: […]").into_owned();

    if s.chars().count() > ERROR_DETAIL_CAP {
        let truncated: String = s.chars().take(ERROR_DETAIL_CAP).collect();
        format!("{truncated}…")
    } else {
        s
    }
}

pub(crate) async fn mark_completed(db: &DbPool, id: &str) -> Result<(), sqlx::Error> {
    jobs::Entity::update_many()
        .col_expr(jobs::Column::Status, Expr::val("completed"))
        .col_expr(jobs::Column::LastError, Expr::val(Value::String(None)))
        .col_expr(
            jobs::Column::LastErrorDetail,
            Expr::val(Value::String(None)),
        )
        .col_expr(jobs::Column::UpdatedAt, Expr::val(updated_at_value(db)))
        .filter(jobs::Column::Id.eq(id))
        .exec(&db.orm())
        .await
        .map_err(orm_err)?;
    Ok(())
}

async fn mark_failed(
    db: &DbPool,
    id: &str,
    last_error: &str,
    last_error_detail: Option<&str>,
) -> Result<(), sqlx::Error> {
    // Scoped: blanket `ExprTrait` (for `.add`) shadows integer-inherent
    // `.min` / `.max`, so it must not leak into the whole module.
    use sea_orm::sea_query::ExprTrait;
    jobs::Entity::update_many()
        .col_expr(jobs::Column::Status, Expr::val("failed"))
        .col_expr(jobs::Column::LastError, Expr::val(last_error))
        .col_expr(jobs::Column::LastErrorDetail, Expr::val(last_error_detail))
        .col_expr(
            jobs::Column::Attempts,
            Expr::col(jobs::Column::Attempts).add(1),
        )
        .col_expr(jobs::Column::UpdatedAt, Expr::val(updated_at_value(db)))
        .filter(jobs::Column::Id.eq(id))
        .exec(&db.orm())
        .await
        .map_err(orm_err)?;
    Ok(())
}

/// Reschedule a transient send failure: bump attempts, set pending + delayed `run_at`.
async fn reschedule_transient(
    db: &DbPool,
    id: &str,
    last_error: &str,
    delay_secs: i64,
) -> Result<(), sqlx::Error> {
    use sea_orm::sea_query::ExprTrait;
    let run_at = (chrono::Utc::now() + chrono::Duration::seconds(delay_secs)).to_rfc3339();
    jobs::Entity::update_many()
        .col_expr(jobs::Column::Status, Expr::val("pending"))
        .col_expr(jobs::Column::LastError, Expr::val(last_error))
        .col_expr(
            jobs::Column::Attempts,
            Expr::col(jobs::Column::Attempts).add(1),
        )
        .col_expr(jobs::Column::RunAt, Expr::val(run_at.as_str()))
        .col_expr(jobs::Column::UpdatedAt, Expr::val(updated_at_value(db)))
        .filter(jobs::Column::Id.eq(id))
        .exec(&db.orm())
        .await
        .map_err(orm_err)?;
    Ok(())
}

const SMTP_TRANSIENT_MAX_ATTEMPTS: i64 = 3;

async fn revert_pending(db: &DbPool, id: &str) -> Result<(), sqlx::Error> {
    jobs::Entity::update_many()
        .col_expr(jobs::Column::Status, Expr::val("pending"))
        .col_expr(jobs::Column::UpdatedAt, Expr::val(updated_at_value(db)))
        .filter(jobs::Column::Id.eq(id))
        .exec(&db.orm())
        .await
        .map_err(orm_err)?;
    Ok(())
}

impl JobPayload {
    /// Stable span attribute: the variant name without payload details.
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::SyncAccount { .. } => "sync_account",
            Self::UnsnoozeMessage { .. } => "unsnooze_message",
            Self::SendMessage { .. } => "send_message",
            Self::ExportBackup { .. } => "export_backup",
            Self::ImportBackup { .. } => "import_backup",
        }
    }
}

/// Dispatch a claimed job. Plugin errors mark the job `failed` (no panic).
/// `permit` must already be held; it is released when this future ends.
#[tracing::instrument(name = "lyra.job.run", skip_all, fields(job_id, kind))]
pub async fn process_job(
    state: &AuthState,
    inflight: &InFlight,
    _permit: OwnedSemaphorePermit,
    job: ClaimedJob,
) -> Result<(), sqlx::Error> {
    let span = tracing::Span::current();
    span.record("job_id", &job.id);
    span.record("kind", job.payload.kind_name());
    use futures_util::FutureExt;
    use std::panic::AssertUnwindSafe;

    let sync_account = if let JobPayload::SyncAccount { account_id, .. } = &job.payload {
        if !inflight.try_begin(account_id).await {
            return revert_pending(&state.db, &job.id).await;
        }
        Some(account_id)
    } else {
        None
    };

    // The failed future is discarded. Never retry a panicking send here:
    // its provider may already have accepted the message.
    let outcome = AssertUnwindSafe(dispatch_job(state, &job))
        .catch_unwind()
        .await;
    if let Some(account_id) = sync_account {
        inflight.finish(account_id).await;
    }
    if let Ok(result) = outcome {
        return result;
    }

    let category = "job worker panicked";
    tracing::error!(job_id = %job.id, kind = job.payload.kind_name(), "job worker panicked");
    if let Some(account_id) = sync_account {
        state.app.events.emit(crate::kernel::AppEvent::SyncError {
            account_id: account_id.clone(),
            error: category.into(),
        });
    }
    mark_failed(&state.db, &job.id, category, None).await?;
    if matches!(
        job.payload,
        JobPayload::ExportBackup { .. } | JobPayload::ImportBackup { .. }
    ) {
        write_backup_failure_report(state.kv(), &job.id, &BackupError::Internal(category.into()))
            .await;
    }
    Ok(())
}

async fn dispatch_job(state: &AuthState, job: &ClaimedJob) -> Result<(), sqlx::Error> {
    let db = &state.db;
    let app: &App = &state.app;
    match &job.payload {
        JobPayload::SyncAccount {
            account_id,
            user_id,
        } => {
            app.events.emit(crate::kernel::AppEvent::SyncStarted {
                account_id: account_id.clone(),
            });
            let result = crate::sync::run_account_sync(db, app, user_id, account_id).await;
            match result {
                Ok(_) => {
                    app.events.emit(crate::kernel::AppEvent::SyncComplete {
                        account_id: account_id.clone(),
                    });
                    mark_completed(db, &job.id).await?;
                }
                Err(err) => {
                    let safe = sanitize_error(&err);
                    let detail = scrub_error_detail(&crate::sync::types::error_chain(&err));
                    app.events.emit(crate::kernel::AppEvent::SyncError {
                        account_id: account_id.clone(),
                        error: safe.to_string(),
                    });
                    // Full cause chain for operators (process logs); scrubbed
                    // detail is persisted for the Settings error log.
                    tracing::warn!(
                        job_id = %job.id,
                        error = %crate::sync::types::error_chain(&err),
                        category = safe,
                        "sync job failed"
                    );
                    mark_failed(db, &job.id, safe, Some(&detail)).await?;
                }
            }
        }
        JobPayload::UnsnoozeMessage { message_id } => {
            // Not part of the audit: absent fields keep stored values, and the
            // original write did not touch `updated_at`.
            message::Entity::update_many()
                .col_expr(
                    message::Column::SnoozedUntil,
                    Expr::val(Value::ChronoDateTimeUtc(None)),
                )
                .filter(message::Column::Id.eq(fk_id_value(db, message_id)?))
                .exec(&db.orm())
                .await
                .map_err(orm_err)?;
            mark_completed(db, &job.id).await?;
        }
        JobPayload::SendMessage {
            account_id,
            outbound,
        } => {
            handle_send_message(db, app, &job.id, account_id, outbound).await?;
        }
        JobPayload::ExportBackup {
            user_id,
            artifact_id,
            password_wrapped,
        } => {
            let result = match unwrap_backup_password(db, user_id, password_wrapped).await {
                Ok(password) => {
                    crate::backup::export::run(state, user_id, &job.id, artifact_id, &password)
                        .await
                }
                Err(err) => {
                    // `run` never started, so it could not write the failure
                    // report itself — the job-status endpoint polls for it.
                    write_backup_failure_report(state.kv(), &job.id, &err).await;
                    Err(err)
                }
            };
            finalize_backup_job(db, &job.id, result).await?;
        }
        JobPayload::ImportBackup {
            user_id,
            upload_id,
            password_wrapped,
        } => {
            let result = match unwrap_backup_password(db, user_id, password_wrapped).await {
                Ok(password) => {
                    crate::backup::import::run(state, user_id, &job.id, upload_id, &password).await
                }
                Err(err) => {
                    // `run` never started, so it could not write the failure
                    // report itself — the job-status endpoint polls for it.
                    write_backup_failure_report(state.kv(), &job.id, &err).await;
                    Err(err)
                }
            };
            finalize_backup_job(db, &job.id, result).await?;
        }
    }
    Ok(())
}

/// Decrypt the archive password travelling in the job payload: an
/// `EncryptedCredential` JSON envelope under the user DEK. Both the raw
/// decrypted bytes and the UTF-8 string live in `Zeroizing` (the codebase
/// convention for credential material).
async fn unwrap_backup_password(
    db: &DbPool,
    user_id: &str,
    password_wrapped: &str,
) -> Result<Zeroizing<String>, BackupError> {
    let dek = AuthState::get_user_dek(db, user_id)
        .await
        .map_err(|e| BackupError::Crypto(e.to_string()))?;
    let envelope: crate::crypto::EncryptedCredential = serde_json::from_str(password_wrapped)?;
    let bytes = Zeroizing::new(
        crate::crypto::decrypt(&dek, &envelope).map_err(|e| BackupError::Crypto(e.to_string()))?,
    );
    let text = std::str::from_utf8(&bytes).map_err(|e| BackupError::Crypto(e.to_string()))?;
    Ok(Zeroizing::new(text.to_string()))
}

/// `{"ok":false,"error":…}` into `backup:report:<job_id>` for failures that
/// happen outside `backup::export::run` (which writes its own report).
/// BackupError's Display carries no secrets (passwords never appear in its
/// messages) and is scrubbed anyway, same as the jobs-table detail path;
/// best-effort — the terminal job write still happens without it.
async fn write_backup_failure_report(
    kv: &Arc<dyn crate::kv::KvStore>,
    job_id: &str,
    err: &BackupError,
) {
    let report = serde_json::json!({"ok": false, "error": scrub_error_detail(&err.to_string())});
    let _ = kv
        .set(
            &format!("backup:report:{job_id}"),
            &report.to_string(),
            None,
        )
        .await;
}

/// Terminal write for a backup job: Ok → `completed`; Err → `failed` with a
/// static category plus the scrubbed BackupError Display as detail.
async fn finalize_backup_job(
    db: &DbPool,
    job_id: &str,
    result: Result<(), BackupError>,
) -> Result<(), sqlx::Error> {
    match result {
        Ok(()) => mark_completed(db, job_id).await,
        Err(err) => {
            let detail = scrub_error_detail(&err.to_string());
            tracing::warn!(job_id = %job_id, error = %detail, "backup job failed");
            mark_failed(db, job_id, "backup job failed", Some(&detail)).await
        }
    }
}

/// Run one `SendMessage` payload through the account's configured send plugin.
///
/// Terminal failures mark the job `failed` with a sanitized category;
/// `SMTP transient` / `JMAP transient` categories are rescheduled with
/// capped exponential backoff while attempts remain.
async fn handle_send_message(
    db: &DbPool,
    app: &App,
    job_id: &str,
    account_id: &str,
    outbound: &serde_json::Value,
) -> Result<(), sqlx::Error> {
    let Ok(raw) = serde_json::to_string(outbound) else {
        mark_failed(db, job_id, "invalid outbound payload", None).await?;
        return Ok(());
    };
    let mut probe = Sq::select();
    probe
        .column(mail_account::Column::SendProtocol)
        .from(mail_account::Entity)
        .and_where(mail_account::Column::Id.eq(fk_id_value(db, account_id)?));
    let protocol: Option<String> = match db.orm().query_one(&probe).await.map_err(orm_err)? {
        Some(row) => row.try_get("", "send_protocol").map_err(orm_err)?,
        None => None,
    };
    let Some(protocol) = protocol.filter(|p| !p.is_empty()) else {
        mark_failed(db, job_id, "send protocol not configured", None).await?;
        return Ok(());
    };
    let Ok(plugin) = app.send(&protocol) else {
        mark_failed(db, job_id, "unknown send protocol", None).await?;
        return Ok(());
    };
    match plugin.send(account_id, &raw).await {
        Ok(()) => mark_completed(db, job_id).await?,
        Err(err_cat) => {
            let mut sel = Sq::select();
            sel.column(jobs::Column::Attempts)
                .from(jobs::Entity)
                .and_where(jobs::Column::Id.eq(job_id));
            let attempts: i64 = match db.orm().query_one(&sel).await.map_err(orm_err)? {
                Some(row) => row.try_get("", "attempts").map_err(orm_err)?,
                None => 0,
            };
            let is_transient = err_cat == "SMTP transient" || err_cat == "JMAP transient";
            if is_transient && attempts + 1 < SMTP_TRANSIENT_MAX_ATTEMPTS {
                let delay = 30i64 * (1i64 << attempts.min(4));
                tracing::warn!(
                    job_id = %job_id,
                    attempts,
                    delay_secs = delay,
                    "send job transient failure — reschedule"
                );
                reschedule_transient(db, job_id, &err_cat, delay).await?;
            } else {
                let safe = if err_cat.starts_with("SMTP ") || err_cat.starts_with("JMAP ") {
                    err_cat.as_str()
                } else {
                    "send error"
                };
                tracing::warn!(job_id = %job_id, error = %safe, "send job failed");
                mark_failed(db, job_id, safe, None).await?;
            }
        }
    }
    Ok(())
}

/// One failed sync job for the Settings → Accounts error log.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncErrorLogItem {
    pub id: String,
    pub at: String,
    pub category: String,
    pub detail: Option<String>,
    pub attempts: i32,
}

/// Map jobs TEXT stamps (`YYYY-MM-DD HH:MM:SS[.ffffff]` or RFC3339) to RFC3339 UTC.
fn job_stamp_to_rfc3339(raw: &str) -> String {
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(raw) {
        return dt.with_timezone(&chrono::Utc).to_rfc3339();
    }
    for fmt in ["%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%d %H:%M:%S"] {
        if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(raw, fmt) {
            return naive.and_utc().to_rfc3339();
        }
    }
    raw.to_string()
}

/// Raw column tuple selected by [`list_sync_account_errors`]:
/// `(id, payload_json, last_error, last_error_detail, attempts, updated_at)`.
type SyncErrorRow = (String, String, Option<String>, Option<String>, i32, String);

/// Recent failed `SyncAccount` jobs for one account (newest first).
pub async fn list_sync_account_errors(
    db: &DbPool,
    account_id: &str,
    user_id: &str,
    limit: u64,
) -> Result<Vec<SyncErrorLogItem>, sqlx::Error> {
    let limit = limit.clamp(1, 50);
    // `created_at` / `updated_at` are TEXT on both engines — never decode the full
    // Entity Model (`DateTimeUtc`); select columns as strings like other job paths.
    let rows: Vec<SyncErrorRow> = jobs::Entity::find()
        .filter(jobs::Column::Status.eq("failed"))
        .filter(jobs::Column::Kind.eq("sync_account"))
        .order_by_desc(jobs::Column::UpdatedAt)
        .limit(200)
        .select_only()
        .column(jobs::Column::Id)
        .column(jobs::Column::Payload)
        .column(jobs::Column::LastError)
        .column(jobs::Column::LastErrorDetail)
        .column(jobs::Column::Attempts)
        .column(jobs::Column::UpdatedAt)
        .into_tuple()
        .all(&db.orm())
        .await
        .map_err(orm_err)?;

    let mut items = Vec::new();
    for (id, payload_json, last_error, last_error_detail, attempts, updated_at) in rows {
        let Ok(payload) = serde_json::from_str::<JobPayload>(&payload_json) else {
            continue;
        };
        let JobPayload::SyncAccount {
            account_id: aid,
            user_id: uid,
        } = payload
        else {
            continue;
        };
        if aid != account_id || uid != user_id {
            continue;
        }
        let Some(category) = last_error else {
            continue;
        };
        items.push(SyncErrorLogItem {
            id,
            at: job_stamp_to_rfc3339(&updated_at),
            category,
            detail: last_error_detail,
            attempts,
        });
        if items.len() as u64 >= limit {
            break;
        }
    }
    Ok(items)
}

/// Spawn the job poller after `AuthState` exists. Workers need the full
/// state: sync uses db + `App`, backup jobs also need `data_dir` and kv.
pub fn spawn_workers(state: AuthState, max_concurrent: usize) {
    let db = state.db.clone();
    let inflight = Arc::new(InFlight::new());
    let sem = Arc::new(Semaphore::new(max_concurrent.max(1)));
    tokio::spawn(async move {
        if let Err(error) = reclaim_stale_running(&db).await {
            tracing::error!(%error, "failed to reclaim stale running jobs");
        }
        loop {
            let now = chrono::Utc::now().to_rfc3339();
            match try_claim_with_permit(&db, &now, &inflight, &sem).await {
                Ok(Some((job, permit))) => {
                    let state = state.clone();
                    let inflight = Arc::clone(&inflight);
                    tokio::spawn(async move {
                        if let Err(error) = process_job(&state, &inflight, permit, job).await {
                            tracing::error!(%error, "job process failed");
                        }
                    });
                }
                Ok(None) => {
                    tokio::time::sleep(Duration::from_millis(400)).await;
                }
                Err(error) => {
                    tracing::error!(%error, "job claim failed");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel::App;
    use crate::protocol::{ReceivePlugin, SyncCtx, SyncOutcome};
    use crate::storage::{DbPool, Storage};
    use crate::sync::SyncError;
    use async_trait::async_trait;
    use std::sync::Arc;
    use tokio::sync::Semaphore;

    async fn test_pool() -> DbPool {
        let storage = Storage::new("sqlite::memory:").await.unwrap();
        storage.run_migrations().await.unwrap();
        storage.pool().clone()
    }

    /// AuthState over an in-memory pool + temp data dir (workers now take the
    /// full state; the tempdir return keeps it alive for the test).
    fn test_state(db: &DbPool, app: App) -> (AuthState, tempfile::TempDir) {
        crate::auth::install_test_master_key();
        let data_dir = tempfile::tempdir().unwrap();
        let config = crate::config::Config {
            listen_addr: "127.0.0.1:0".into(),
            database_url: "sqlite::memory:".into(),
            data_dir: data_dir.path().to_string_lossy().into_owned(),
            min_password_length: 8,
            sync_max_concurrent: 3,
            sync_poll_secs: 300,
            max_attachment_bytes: 25 * 1024 * 1024,
            redis_url: None,
            otel_endpoint: None,
            otel_headers: None,
            otel_sample_ratio: 1.0,
            otel_service_name: "lyra-backend".into(),
            sentry_dsn: None,
            sentry_frontend_dsn: None,
            sentry_traces_sample_rate: 0.0,
            master_key: crate::auth::TEST_MASTER_KEY.to_vec(),
            ms_oauth: None,
            yandex_oauth: None,
            captcha: crate::config::CaptchaConfig::None,
            vapid_subject: "mailto:test@example.com".to_string(),
        };
        let state = AuthState::new(
            db.clone(),
            &config,
            Arc::new(app),
            Arc::new(crate::kv::MemoryKv::new()),
        )
        .unwrap();
        (state, data_dir)
    }

    fn sqlite_pool(db: &DbPool) -> &sqlx::SqlitePool {
        match db {
            DbPool::Sqlite(pool) => pool,
            #[cfg(feature = "mysql")]
            DbPool::Mysql(_) => panic!("expected sqlite"),
            #[cfg(feature = "postgres")]
            DbPool::Postgres(_) => panic!("expected sqlite"),
        }
    }

    struct FailingReceive;

    #[async_trait]
    impl ReceivePlugin for FailingReceive {
        fn id(&self) -> &'static str {
            "imap"
        }

        async fn sync_account(&self, _ctx: &SyncCtx) -> Result<SyncOutcome, SyncError> {
            Err(SyncError::Protocol("auth failed password=hunter2".into()))
        }
    }

    async fn seed_account_with_cursor(db: &DbPool) -> (String, String, String) {
        let pool = sqlite_pool(db);
        let user_id = uuid::Uuid::now_v7().to_string();
        let account_id = uuid::Uuid::now_v7().to_string();
        let folder_id = uuid::Uuid::now_v7().to_string();
        let cursor_id = uuid::Uuid::now_v7().to_string();

        sqlx::query("INSERT INTO lyra_user (id, username, password_hash) VALUES (?, ?, ?)")
            .bind(&user_id)
            .bind("jobuser")
            .bind("hash")
            .execute(pool)
            .await
            .unwrap();

        sqlx::query(
            r"
            INSERT INTO mail_account (
                id, user_id, display_name, email_address, protocol, auth_type,
                credential, imap_host, imap_port, imap_security,
                is_active, sync_enabled
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, 1)
            ",
        )
        .bind(&account_id)
        .bind(&user_id)
        .bind("Job Account")
        .bind("jobs@example.com")
        .bind("imap")
        .bind("password")
        .bind("{}")
        .bind("imap.example.com")
        .bind(993)
        .bind("tls")
        .execute(pool)
        .await
        .unwrap();

        sqlx::query(
            r"
            INSERT INTO folder (id, account_id, external_id, name, role)
            VALUES (?, ?, 'INBOX', 'INBOX', 'inbox')
            ",
        )
        .bind(&folder_id)
        .bind(&account_id)
        .execute(pool)
        .await
        .unwrap();

        sqlx::query(
            r"
            INSERT INTO sync_cursor (
                id, account_id, folder_id, protocol, cursor_type, cursor_value
            ) VALUES (?, ?, ?, 'imap', 'uidvalidity_uid', 'uid:100')
            ",
        )
        .bind(&cursor_id)
        .bind(&account_id)
        .bind(&folder_id)
        .execute(pool)
        .await
        .unwrap();

        (user_id, account_id, folder_id)
    }

    #[tokio::test]
    async fn enqueue_then_claim_due_job() {
        let db = test_pool().await;
        let now = "2026-08-22T00:00:00+00:00";
        let payload = JobPayload::SyncAccount {
            account_id: "acc-1".into(),
            user_id: "user-1".into(),
        };

        let job_id = enqueue(&db, &payload, now).await.unwrap();
        let claimed = claim_due(&db, now)
            .await
            .unwrap()
            .expect("pending job should be claimed");

        assert_eq!(claimed.id, job_id);
        assert_eq!(claimed.status, "running");

        let status: String = sqlx::query_scalar("SELECT status FROM jobs WHERE id = ?")
            .bind(&job_id)
            .fetch_one(sqlite_pool(&db))
            .await
            .unwrap();
        assert_eq!(status, "running");
    }

    #[tokio::test]
    async fn job_status_reads_row_and_parses_payload() {
        let db = test_pool().await;
        let now = "2026-08-22T00:00:00+00:00";
        let payload = JobPayload::ExportBackup {
            user_id: "user-1".into(),
            artifact_id: "art-1".into(),
            password_wrapped: "{}".into(),
        };

        let job_id = enqueue(&db, &payload, now).await.unwrap();
        let status = job_status(&db, &job_id).await.unwrap().expect("row exists");
        assert_eq!(status.status, "pending");
        assert_eq!(status.last_error, None);
        assert!(matches!(
            status.payload,
            Some(JobPayload::ExportBackup { ref user_id, .. }) if user_id == "user-1"
        ));

        assert!(job_status(&db, "no-such-job").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn second_sync_same_account_skipped_while_running() {
        let db = test_pool().await;
        let inflight = InFlight::new();
        let now = "2026-08-22T00:00:00+00:00";
        let payload = JobPayload::SyncAccount {
            account_id: "acc-1".into(),
            user_id: "user-1".into(),
        };

        let first_id = enqueue(&db, &payload, now).await.unwrap();
        let first = claim_due(&db, now).await.unwrap().expect("first job");
        assert_eq!(first.id, first_id);
        assert_eq!(first.status, "running");
        assert!(inflight.try_begin("acc-1").await);

        let second_id = enqueue(&db, &payload, now).await.unwrap();
        let next = claim_next(&db, now, &inflight).await.unwrap();
        assert!(
            next.is_none(),
            "second sync for the same account must be skipped while running"
        );

        let status: String = sqlx::query_scalar("SELECT status FROM jobs WHERE id = ?")
            .bind(&second_id)
            .fetch_one(sqlite_pool(&db))
            .await
            .unwrap();
        assert_eq!(status, "pending");
    }

    struct PanickingReceive;

    #[async_trait]
    impl ReceivePlugin for PanickingReceive {
        fn id(&self) -> &'static str {
            "imap"
        }
        async fn sync_account(&self, _ctx: &SyncCtx) -> Result<SyncOutcome, SyncError> {
            panic!("synthetic plugin failure")
        }
    }

    #[tokio::test]
    async fn panic_fails_job_without_leaving_account_busy() {
        let db = test_pool().await;
        let (user_id, account_id, _) = seed_account_with_cursor(&db).await;
        let now = "2026-08-22T00:00:00+00:00";
        let mut app = App::new();
        app.register_receive(Arc::new(PanickingReceive));
        let payload = JobPayload::SyncAccount {
            account_id: account_id.clone(),
            user_id,
        };
        let id = enqueue(&db, &payload, now).await.unwrap();
        let job = claim_due(&db, now).await.unwrap().unwrap();
        let mut events = app.events.subscribe();
        let (state, _dir) = test_state(&db, app);
        let inflight = InFlight::new();
        let sem = Arc::new(Semaphore::new(1));
        let permit = sem.clone().try_acquire_owned().unwrap();
        process_job(&state, &inflight, permit, job).await.unwrap();
        assert_eq!(sem.available_permits(), 1);
        assert!(!inflight.contains(&account_id).await);
        assert!(matches!(
            events.try_recv(),
            Ok(crate::kernel::AppEvent::SyncStarted { .. })
        ));
        assert!(matches!(
            events.try_recv(),
            Ok(crate::kernel::AppEvent::SyncError { .. })
        ));
        let row: (String, String, Option<String>) =
            sqlx::query_as("SELECT status, last_error, last_error_detail FROM jobs WHERE id = ?")
                .bind(id)
                .fetch_one(sqlite_pool(&db))
                .await
                .unwrap();
        assert_eq!(row, ("failed".into(), "job worker panicked".into(), None));
    }

    #[tokio::test]
    async fn cursor_not_advanced_on_plugin_error() {
        let db = test_pool().await;
        let (user_id, account_id, folder_id) = seed_account_with_cursor(&db).await;
        let now = "2026-08-22T00:00:00+00:00";

        let mut app = App::new();
        app.register_receive(Arc::new(FailingReceive));

        let payload = JobPayload::SyncAccount {
            account_id: account_id.clone(),
            user_id,
        };
        let job_id = enqueue(&db, &payload, now).await.unwrap();
        let claimed = claim_due(&db, now).await.unwrap().expect("due job");

        let mut events = app.events.subscribe();
        let (state, _data_dir) = test_state(&db, app);
        let inflight = InFlight::new();
        let sem = Arc::new(Semaphore::new(3));
        let permit = Arc::clone(&sem)
            .try_acquire_owned()
            .expect("test semaphore has a permit");
        process_job(&state, &inflight, permit, claimed)
            .await
            .expect("plugin error must not panic");

        match events.recv().await.expect("started") {
            crate::kernel::AppEvent::SyncStarted { account_id: id } => {
                assert_eq!(id, account_id);
            }
            other => panic!("expected SyncStarted, got {other:?}"),
        }
        match events.recv().await.expect("error") {
            crate::kernel::AppEvent::SyncError {
                account_id: id,
                error,
            } => {
                assert_eq!(id, account_id);
                assert!(!error.to_lowercase().contains("password"));
                assert!(!error.contains("hunter2"));
            }
            other => panic!("expected SyncError, got {other:?}"),
        }

        let row = sqlx::query_as::<_, (String, Option<String>)>(
            "SELECT status, last_error FROM jobs WHERE id = ?",
        )
        .bind(&job_id)
        .fetch_one(sqlite_pool(&db))
        .await
        .unwrap();
        assert_eq!(row.0, "failed");
        let last_error = row.1.expect("last_error set");
        assert!(
            !last_error.to_lowercase().contains("password"),
            "last_error must not include passwords: {last_error}"
        );
        assert!(
            !last_error.contains("hunter2"),
            "last_error must not include secret values: {last_error}"
        );

        let cursor: String =
            sqlx::query_scalar("SELECT cursor_value FROM sync_cursor WHERE folder_id = ?")
                .bind(&folder_id)
                .fetch_one(sqlite_pool(&db))
                .await
                .unwrap();
        assert_eq!(cursor, "uid:100");
    }

    #[tokio::test]
    async fn stale_running_job_reclaimed_then_claimable() {
        let db = test_pool().await;
        let now = "2026-08-22T00:00:00+00:00";
        let inflight = InFlight::new();
        let payload = JobPayload::SyncAccount {
            account_id: "acc-stale".into(),
            user_id: "user-1".into(),
        };

        let job_id = enqueue(&db, &payload, now).await.unwrap();
        sqlx::query("UPDATE jobs SET status = 'running' WHERE id = ?")
            .bind(&job_id)
            .execute(sqlite_pool(&db))
            .await
            .unwrap();

        assert!(
            claim_next(&db, now, &inflight).await.unwrap().is_none(),
            "running leftovers must not be claimed before reclaim"
        );

        let reclaimed = reclaim_stale_running(&db).await.unwrap();
        assert_eq!(reclaimed, 1);

        let claimed = claim_next(&db, now, &inflight)
            .await
            .unwrap()
            .expect("reclaimed job should be claimable via claim_next");
        assert_eq!(claimed.id, job_id);
        assert_eq!(claimed.status, "running");
    }

    #[tokio::test]
    async fn claim_does_not_exceed_semaphore_cap() {
        let db = test_pool().await;
        let now = "2026-08-22T00:00:00+00:00";
        let inflight = InFlight::new();
        let sem = Arc::new(Semaphore::new(1));

        for i in 0..3 {
            enqueue(
                &db,
                &JobPayload::SyncAccount {
                    account_id: format!("acc-{i}"),
                    user_id: "user-1".into(),
                },
                now,
            )
            .await
            .unwrap();
        }

        let first = try_claim_with_permit(&db, now, &inflight, &sem)
            .await
            .unwrap()
            .expect("should claim when a permit is available");

        let second = try_claim_with_permit(&db, now, &inflight, &sem)
            .await
            .unwrap();
        assert!(
            second.is_none(),
            "must not mark another job running without a permit"
        );

        let running: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM jobs WHERE status = 'running'")
            .fetch_one(sqlite_pool(&db))
            .await
            .unwrap();
        assert_eq!(running, 1, "running count must stay within the worker cap");
        drop(first);
    }

    #[test]
    fn sanitize_error_whitelists_categories() {
        // Raw text — tokens, usernames, server echoes — never passes through.
        let msg = "535 auth failed for user admin token=t0psecret";
        assert_eq!(
            sanitize_error(&SyncError::Imap(crate::imap::ImapError::Login(msg.into()))),
            "auth error"
        );
        assert_eq!(
            sanitize_error(&SyncError::Imap(crate::imap::ImapError::Timeout)),
            "IMAP timeout"
        );
        assert_eq!(
            sanitize_error(&SyncError::Jmap(
                crate::sync::jmap_client::JmapError::SessionDiscovery(msg.into())
            )),
            "JMAP error"
        );
        assert_eq!(
            sanitize_error(&SyncError::Crypto(msg.into())),
            "credential error"
        );
        assert_eq!(
            sanitize_error(&SyncError::Smtp(crate::smtp::SmtpError::Credential(
                msg.into()
            ))),
            "SMTP error"
        );
        assert_eq!(
            sanitize_error(&SyncError::Smtp(crate::smtp::SmtpError::Transient(
                msg.into()
            ))),
            "SMTP transient"
        );
        assert_eq!(
            sanitize_error(&SyncError::Smtp(crate::smtp::SmtpError::Permanent(
                msg.into()
            ))),
            "SMTP permanent"
        );
        assert_eq!(
            sanitize_error(&SyncError::Database(sqlx::Error::Protocol(msg.into()))),
            "database error"
        );
        assert_eq!(
            sanitize_error(&SyncError::Protocol(msg.into())),
            "protocol error"
        );
        // Other categories collapse to the generic fallback.
        assert_eq!(
            sanitize_error(&SyncError::InvalidInput(msg.into())),
            "sync failed"
        );
        for safe in [
            "IMAP error",
            "JMAP error",
            "SMTP error",
            "database error",
            "protocol error",
            "sync failed",
        ] {
            assert!(!safe.contains("t0psecret"));
            assert!(!safe.contains("admin"));
        }
    }

    #[test]
    fn scrub_error_detail_redacts_secrets_keeps_tls() {
        let raw = "imap error: TLS error: unexpected EOF password=hunter2 Bearer abc.def.ghi \"access_token\":\"sekret\"";
        let scrubbed = scrub_error_detail(raw);
        assert!(scrubbed.contains("TLS error: unexpected EOF"));
        assert!(!scrubbed.contains("hunter2"));
        assert!(!scrubbed.contains("abc.def.ghi"));
        assert!(!scrubbed.contains("sekret"));
        assert!(scrubbed.contains("password=***"));
        assert!(scrubbed.contains("Bearer ***"));
    }

    #[test]
    fn scrub_error_detail_collapses_wire_byte_dumps() {
        let raw = "imap error: io: Error(Error { input: [42, 32, 55, 32, 70, 69, 84, 67, 72, 32, 40, 85, 73, 68, 32, 57, 32, 70, 76, 65, 71, 83], code: TakeWhile1 }) during parsing of \"* 7 FETCH\"";
        let scrubbed = scrub_error_detail(raw);
        assert!(scrubbed.contains("input: […]"));
        assert!(!scrubbed.contains("42, 32, 55"));
        assert!(scrubbed.contains("during parsing"));
    }

    #[test]
    fn job_stamp_to_rfc3339_accepts_text_shapes() {
        let from_space = job_stamp_to_rfc3339("2026-09-02 16:40:58.010024");
        assert!(from_space.starts_with("2026-09-02T16:40:58"));
        let from_rfc = job_stamp_to_rfc3339("2026-09-02T16:40:58.010024Z");
        assert!(from_rfc.contains("2026-09-02T16:40:58"));
    }

    #[tokio::test]
    async fn list_sync_account_errors_returns_failed_jobs() {
        let db = test_pool().await;
        let (user_id, account_id, _) = seed_account_with_cursor(&db).await;
        let now = "2026-09-02T00:00:00+00:00";
        let job_id = enqueue(
            &db,
            &JobPayload::SyncAccount {
                account_id: account_id.clone(),
                user_id: user_id.clone(),
            },
            now,
        )
        .await
        .unwrap();
        mark_failed(
            &db,
            &job_id,
            "IMAP error",
            Some("TLS error: unexpected EOF"),
        )
        .await
        .unwrap();

        let items = list_sync_account_errors(&db, &account_id, &user_id, 20)
            .await
            .expect("list must not fail on TEXT timestamps");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, job_id);
        assert_eq!(items[0].category, "IMAP error");
        assert_eq!(
            items[0].detail.as_deref(),
            Some("TLS error: unexpected EOF")
        );
        assert!(items[0].at.contains('T'), "at should be RFC3339-ish");
    }

    struct OkSend;

    #[async_trait]
    impl crate::protocol::SendPlugin for OkSend {
        fn id(&self) -> &'static str {
            "smtp"
        }

        async fn send(&self, _account_id: &str, _raw: &str) -> Result<(), String> {
            Ok(())
        }
    }

    struct BoomSend;

    #[async_trait]
    impl crate::protocol::SendPlugin for BoomSend {
        fn id(&self) -> &'static str {
            "smtp"
        }

        async fn send(&self, _account_id: &str, _raw: &str) -> Result<(), String> {
            // Simulate sanitized plugin output (real smtp_send maps via job_category).
            Err("SMTP permanent".into())
        }
    }

    async fn process_one(db: &DbPool, app: App, job: ClaimedJob) {
        let (state, _data_dir) = test_state(db, app);
        let inflight = InFlight::new();
        let sem = Arc::new(Semaphore::new(1));
        let permit = Arc::clone(&sem)
            .try_acquire_owned()
            .expect("test semaphore has a permit");
        process_job(&state, &inflight, permit, job)
            .await
            .expect("process_job");
    }

    #[tokio::test]
    async fn send_message_job_marks_completed_not_pending() {
        let db = test_pool().await;
        let (_, account_id, _) = seed_account_with_cursor(&db).await;
        let now = "2026-08-22T00:00:00+00:00";

        let mut app = App::new();
        app.register_send(Arc::new(OkSend));

        let payload = JobPayload::SendMessage {
            account_id,
            outbound: serde_json::json!({"to":["a@example.com"],"subject":"hi","body_text":"x"}),
        };
        let job_id = enqueue(&db, &payload, now).await.unwrap();
        let claimed = claim_due(&db, now).await.unwrap().expect("due job");
        process_one(&db, app, claimed).await;

        let status: String = sqlx::query_scalar("SELECT status FROM jobs WHERE id = ?")
            .bind(&job_id)
            .fetch_one(sqlite_pool(&db))
            .await
            .unwrap();
        assert_eq!(status, "completed");
    }

    #[tokio::test]
    async fn send_message_job_failure_is_terminal_and_sanitized() {
        let db = test_pool().await;
        let (_, account_id, _) = seed_account_with_cursor(&db).await;
        let now = "2026-08-22T00:00:00+00:00";

        let mut app = App::new();
        app.register_send(Arc::new(BoomSend));

        let payload = JobPayload::SendMessage {
            account_id,
            outbound: serde_json::json!({"to":["a@example.com"]}),
        };
        let job_id = enqueue(&db, &payload, now).await.unwrap();
        let claimed = claim_due(&db, now).await.unwrap().expect("due job");
        process_one(&db, app, claimed).await;

        let row = sqlx::query_as::<_, (String, Option<String>)>(
            "SELECT status, last_error FROM jobs WHERE id = ?",
        )
        .bind(&job_id)
        .fetch_one(sqlite_pool(&db))
        .await
        .unwrap();
        assert_eq!(row.0, "failed");
        let err = row.1.expect("last_error");
        assert_eq!(err, "SMTP permanent");
        assert!(!err.contains("hunter2"), "{err}");
        assert!(!err.to_lowercase().contains("password"), "{err}");
    }

    struct TransientSend;

    #[async_trait]
    impl crate::protocol::SendPlugin for TransientSend {
        fn id(&self) -> &'static str {
            "smtp"
        }

        async fn send(&self, _account_id: &str, _raw: &str) -> Result<(), String> {
            Err("SMTP transient".into())
        }
    }

    #[tokio::test]
    async fn send_message_transient_is_rescheduled() {
        let db = test_pool().await;
        let (_, account_id, _) = seed_account_with_cursor(&db).await;
        let now = "2026-08-22T00:00:00+00:00";

        let mut app = App::new();
        app.register_send(Arc::new(TransientSend));

        let payload = JobPayload::SendMessage {
            account_id,
            outbound: serde_json::json!({"to":["a@example.com"]}),
        };
        let job_id = enqueue(&db, &payload, now).await.unwrap();
        let claimed = claim_due(&db, now).await.unwrap().expect("due job");
        process_one(&db, app, claimed).await;

        let row = sqlx::query_as::<_, (String, Option<String>, i64)>(
            "SELECT status, last_error, attempts FROM jobs WHERE id = ?",
        )
        .bind(&job_id)
        .fetch_one(sqlite_pool(&db))
        .await
        .unwrap();
        assert_eq!(row.0, "pending");
        assert_eq!(row.1.as_deref(), Some("SMTP transient"));
        assert_eq!(row.2, 1);
    }

    #[test]
    fn backup_payload_serde_roundtrip_and_kinds() {
        let export = JobPayload::ExportBackup {
            user_id: "u1".into(),
            artifact_id: "a1".into(),
            password_wrapped: "{}".into(),
        };
        let json = serde_json::to_value(&export).unwrap();
        assert_eq!(json["kind"], serde_json::json!("export_backup"));
        let back: JobPayload = serde_json::from_value(json).unwrap();
        assert!(
            matches!(
                &back,
                JobPayload::ExportBackup { user_id, artifact_id, .. }
                if user_id == "u1" && artifact_id == "a1"
            ),
            "{back:?}"
        );
        assert_eq!(payload_kind(&back), "export_backup");

        let import = JobPayload::ImportBackup {
            user_id: "u1".into(),
            upload_id: "up1".into(),
            password_wrapped: "{}".into(),
        };
        let json = serde_json::to_value(&import).unwrap();
        assert_eq!(json["kind"], serde_json::json!("import_backup"));
        let back: JobPayload = serde_json::from_value(json).unwrap();
        assert!(
            matches!(
                &back,
                JobPayload::ImportBackup { user_id, upload_id, .. }
                if user_id == "u1" && upload_id == "up1"
            ),
            "{back:?}"
        );
        assert_eq!(payload_kind(&back), "import_backup");
    }

    /// The wired import path, unwrap failure: a bad password envelope fails
    /// BEFORE `import::run` starts — the job layer writes the kv failure
    /// report itself (import never ran, so it could not).
    #[tokio::test]
    async fn import_backup_bad_password_envelope_fails_job() {
        let db = test_pool().await;
        let (state, _data_dir) = test_state(&db, App::new());
        let now = "2026-09-09T00:00:00+00:00";
        let payload = JobPayload::ImportBackup {
            user_id: "u1".into(),
            upload_id: "up1".into(),
            password_wrapped: "{}".into(),
        };
        let job_id = enqueue(&db, &payload, now).await.unwrap();
        let claimed = claim_due(&db, now).await.unwrap().expect("due job");

        let inflight = InFlight::new();
        let sem = Arc::new(Semaphore::new(1));
        let permit = Arc::clone(&sem)
            .try_acquire_owned()
            .expect("test semaphore has a permit");
        process_job(&state, &inflight, permit, claimed)
            .await
            .expect("process_job");

        let row = sqlx::query_as::<_, (String, Option<String>, Option<String>)>(
            "SELECT status, last_error, last_error_detail FROM jobs WHERE id = ?",
        )
        .bind(&job_id)
        .fetch_one(sqlite_pool(&db))
        .await
        .unwrap();
        assert_eq!(row.0, "failed");
        assert_eq!(row.1.as_deref(), Some("backup job failed"));
        assert!(row.2.is_some());

        let report = state
            .kv()
            .get(&format!("backup:report:{job_id}"))
            .await
            .unwrap()
            .unwrap();
        let report: serde_json::Value = serde_json::from_str(&report).unwrap();
        assert_eq!(report["ok"], serde_json::json!(false));
    }

    /// The wired import path, success: a real (manifest-only) age-encrypted
    /// archive staged as a finished upload is decrypted, validated, merged
    /// (zero sections), reported, and the upload file consumed.
    #[tokio::test]
    async fn import_backup_job_runs_import_to_completion() {
        let db = test_pool().await;
        let (state, data_dir) = test_state(&db, App::new());
        let pool = sqlite_pool(&db);

        // User with a decryptable DEK (mirrors the backup import fixtures).
        let user_id = crate::sync::store::new_uuid_text();
        sqlx::query("INSERT INTO lyra_user (id, username, password_hash) VALUES (?, ?, 'hash')")
            .bind(&user_id)
            .bind(format!("jobs-import-{user_id}"))
            .execute(pool)
            .await
            .unwrap();
        let dek = crate::crypto::generate_key();
        let kek = crate::crypto::derive_user_kek(crate::auth::TEST_MASTER_KEY, &user_id);
        let wrapped = crate::crypto::wrap_dek(&kek, &dek).unwrap();
        sqlx::query("UPDATE lyra_user SET encrypted_dek = ? WHERE id = ?")
            .bind(&wrapped)
            .bind(&user_id)
            .execute(pool)
            .await
            .unwrap();

        // Hand-build a manifest-only .lyra staged as a finished upload.
        let password = "pw-12345678";
        let tmp = tempfile::tempdir().unwrap();
        let zip_path = tmp.path().join("a.zip");
        {
            use std::io::Write as _;
            let file = std::fs::File::create(&zip_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            zip.start_file("manifest.json", zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(
                br#"{"format":1,"app":"lyra","app_version":"0.1.0","created_at":"2026-09-09T00:00:00Z","sections":{"settings":false,"accounts":0,"messages":0,"contacts":0,"calendars":0,"blobs":0}}"#,
            )
            .unwrap();
            zip.finish().unwrap();
        }
        let upload_id = uuid::Uuid::now_v7().to_string();
        let staging = data_dir.path().join("backups").join("staging");
        std::fs::create_dir_all(&staging).unwrap();
        let upload = staging.join(format!("upload-{upload_id}.lyra"));
        crate::backup::crypto::encrypt_file(&zip_path, &upload, password).unwrap();

        let envelope = crate::crypto::encrypt(&dek, password.as_bytes()).unwrap();
        let payload = JobPayload::ImportBackup {
            user_id: user_id.clone(),
            upload_id: upload_id.clone(),
            password_wrapped: serde_json::to_string(&envelope).unwrap(),
        };
        let now = "2026-09-09T00:00:00+00:00";
        let job_id = enqueue(&db, &payload, now).await.unwrap();
        let claimed = claim_due(&db, now).await.unwrap().expect("due job");

        let inflight = InFlight::new();
        let sem = Arc::new(Semaphore::new(1));
        let permit = Arc::clone(&sem)
            .try_acquire_owned()
            .expect("test semaphore has a permit");
        process_job(&state, &inflight, permit, claimed)
            .await
            .expect("process_job");

        let status: String = sqlx::query_scalar("SELECT status FROM jobs WHERE id = ?")
            .bind(&job_id)
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(status, "completed");
        let report = state
            .kv()
            .get(&format!("backup:report:{job_id}"))
            .await
            .unwrap()
            .unwrap();
        let report: serde_json::Value = serde_json::from_str(&report).unwrap();
        assert_eq!(report["ok"], serde_json::json!(true), "{report}");
        assert!(!upload.exists(), "import consumed the staged upload file");
    }
}

#[cfg(test)]
#[cfg(feature = "postgres")]
mod postgres_live {
    //! Job lifecycle roundtrip on PostgreSQL: enqueue (TEXT id + RFC3339
    //! stamps), the dialect-specific claim UPDATE…RETURNING, terminal
    //! writes via the entity (TEXT timestamps on PG), and the scheduler's
    //! column-select decodes.

    use crate::jobs::{self, JobPayload};
    use crate::pgtest::support;
    use crate::scheduler;

    #[test]
    #[ignore = "needs postgres"]
    fn enqueue_claim_complete_scheduler_reads_roundtrip() {
        support::rt().block_on(async {
            let (db, user_id) = support::setup().await;
            let account_id = support::seed_account(&db, &user_id, "jobs@example.com").await;
            let payload = JobPayload::SyncAccount {
                account_id: account_id.clone(),
                user_id: user_id.clone(),
            };

            let job_id = jobs::enqueue(&db, &payload, "2026-01-01T00:00:00Z")
                .await
                .unwrap();

            assert_eq!(
                scheduler::pending_or_running_sync_job_id(&db, &account_id)
                    .await
                    .unwrap()
                    .as_deref(),
                Some(job_id.as_str()),
                "scheduler must see the enqueued job as pending"
            );

            let claimed = jobs::claim_due(&db, "2026-01-02T00:00:00Z")
                .await
                .unwrap()
                .expect("due job is claimable");
            assert_eq!(claimed.id, job_id);
            assert_eq!(claimed.status, "running");

            jobs::mark_completed(&db, &job_id).await.unwrap();

            assert!(
                scheduler::pending_or_running_sync_job_id(&db, &account_id)
                    .await
                    .unwrap()
                    .is_none(),
                "completed job is no longer pending"
            );
            assert_eq!(
                scheduler::latest_terminal_sync(&db, &account_id)
                    .await
                    .unwrap()
                    .map(|(_, status)| status),
                Some("completed".to_string()),
                "terminal read returns the completed job"
            );
        });
    }
}
