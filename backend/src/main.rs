//! Lyra backend entry point.
//!
//! Self-hosted mail client (not a mail server).
//! Client-agnostic `/api/v1`; web UI is a peer client.
//! See `docs/product/2026-08-20-lyra-v1-product-spec.md`.

#![allow(clippy::doc_markdown)]
#![allow(clippy::unnecessary_wraps)]
#![allow(clippy::match_same_arms)]
// Release-mode layout queries for the big async state machines (jobs::process_job)
// sit right at rustc's default depth limit; headroom avoids spurious overflow.
#![recursion_limit = "256"]

#[macro_use]
mod accounts;
mod ai;
mod api_error;
mod auth;
mod avatars;
mod backup;
mod bimi;
mod blobs;
mod config;
mod crypto;
mod dav;
mod dav_protocol;
#[cfg(test)]
mod dav_protocol_tests;
mod db_row;
mod dkim;
mod entities;
mod ics;
mod imap;
mod imap_idle;
mod jmap_push;
mod jobs;
mod kernel;
mod kv;
mod media;
#[cfg(test)]
mod mytest;
mod netsec;
mod oauth;
mod opengpg;
mod otel;
#[cfg(test)]
mod pgtest;
mod pim;
mod pim_dav;
mod pim_subscriptions;
mod pim_write;
mod plugins;
mod privacy;
mod protocol;
mod push;
mod repository;
mod sanitize;
mod scheduler;
mod search;
mod smtp;
mod spam;
mod stats;
mod storage;
mod sync;

use axum::{
    Json, Router,
    body::Body,
    extract::Request,
    http::{HeaderValue, StatusCode, header},
    middleware,
    response::IntoResponse,
    response::Response,
};
use std::path::PathBuf;
use tower_http::services::ServeDir;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// Matches the CSP meta tag in `frontend/index.html`; sent as a real header
/// because `frame-ancestors` is ignored in `<meta>` form.
const SPA_CSP: &str = "default-src 'self'; script-src 'self' https://challenges.cloudflare.com https://hcaptcha.com https://*.hcaptcha.com https://www.google.com https://www.gstatic.com; style-src 'self' 'unsafe-inline' https://hcaptcha.com https://*.hcaptcha.com; img-src 'self' data: blob: https: http:; font-src 'self' data:; connect-src 'self' https://challenges.cloudflare.com https://hcaptcha.com https://*.hcaptcha.com https://www.google.com https://www.gstatic.com; frame-src https://challenges.cloudflare.com https://hcaptcha.com https://*.hcaptcha.com https://www.google.com https://recaptcha.google.com; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

/// Baseline security headers for API and static/SPA responses.
async fn security_headers(req: Request, next: middleware::Next) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let mut res = next.run(req).await;
    // capture_message without a bound client is a cheap no-op, so no
    // guard is needed; the sentry-tower layer enriches the event with
    // the request context.
    if res.status().is_server_error() {
        sentry::capture_message(
            &format!("HTTP {} {} {}", res.status().as_u16(), method, path),
            sentry::Level::Error,
        );
    }
    let headers = res.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    // Multiple policies are enforced together. Keep stricter route policies
    // (notably the avatar SVG response) in addition to the SPA baseline.
    headers.append(header::CONTENT_SECURITY_POLICY, spa_csp_header());
    res
}

/// The SPA CSP with the Sentry ingest origin appended to `connect-src`
/// when the frontend DSN is configured — the SDK's envelope POSTs are
/// blocked otherwise. Unset DSN ⇒ the stock CSP, byte-identical.
fn spa_csp_header() -> HeaderValue {
    let Some(dsn) = SENTRY_FRONTEND_DSN.get() else {
        return HeaderValue::from_static(SPA_CSP);
    };
    let origin = sentry_origin(dsn).unwrap_or_default();
    if origin.is_empty() {
        return HeaderValue::from_static(SPA_CSP);
    }
    let csp = SPA_CSP.replace(
        "connect-src 'self'",
        &format!("connect-src 'self' {origin}"),
    );
    HeaderValue::from_str(&csp).unwrap_or_else(|_| HeaderValue::from_static(SPA_CSP))
}

/// `https://key@host/project` → `https://host`.
fn sentry_origin(dsn: &str) -> Option<String> {
    let rest = dsn.strip_prefix("https://")?;
    let host = rest.split('@').nth(1)?.split('/').next()?;
    (!host.is_empty()).then(|| format!("https://{host}"))
}

/// Process-wide Sentry guard: kept alive for the whole run. `None` when
/// `SENTRY_DSN` is unset — the SDK never initializes and the tower/tracing
/// layers below stay inert no-ops.
static SENTRY_GUARD: std::sync::OnceLock<sentry::ClientInitGuard> = std::sync::OnceLock::new();
/// DSN advertised to the SPA via `/version` (client DSNs are public keys).
/// `SENTRY_FRONTEND_DSN`, falling back to `SENTRY_DSN`.
static SENTRY_FRONTEND_DSN: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Opt-in error reporting (`SENTRY_DSN`). Initialized *before* anything that
/// can fail — DB connect, migrations — so boot crashes still reach Sentry.
fn init_sentry(config: &config::Config) {
    let Some(dsn) = config.sentry_dsn.as_deref() else {
        return;
    };
    let mut options = sentry::ClientOptions::default();
    options.release = sentry::release_name!();
    options.traces_sampling_strategy =
        sentry::TracesSamplingStrategy::FixedRate(config.sentry_traces_sample_rate);
    let guard = sentry::init((dsn, options));
    if guard.is_enabled() {
        tracing::info!(
            "Sentry error reporting enabled (traces_sample_rate={})",
            config.sentry_traces_sample_rate
        );
        if SENTRY_GUARD.set(guard).is_err() {
            tracing::warn!("Sentry guard already set; keeping the first client");
        }
    } else {
        tracing::warn!("SENTRY_DSN set but invalid — Sentry stays disabled");
    }
    // Advertise the SPA DSN even when the backend client failed to init:
    // they are separate projects with independent DSNs.
    if let Some(frontend) = config.sentry_frontend_dsn.as_deref()
        && SENTRY_FRONTEND_DSN.set(frontend.to_string()).is_err()
    {
        tracing::warn!("frontend DSN already set; ignoring re-set");
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let config = config::Config::from_env()?;
    // Boot telemetry before anything fallible. OTel provider first — the
    // bridge layer needs a live tracer; the guard flushes on drop.
    let otel_provider = otel::init_otel(&config);
    let otel_layer = otel_provider.as_ref().map(|p| {
        use opentelemetry::trace::TracerProvider as _;
        let tracer = p.tracer("lyra");
        tracing_opentelemetry::layer().with_tracer(tracer)
    });
    init_sentry(&config);
    tracing_subscriber::registry()
        .with(EnvFilter::from_default_env())
        .with(tracing_subscriber::fmt::layer())
        .with(sentry_tracing::layer())
        .with(otel_layer)
        .init();
    let storage = storage::Storage::new(&config.database_url).await?;
    storage.run_migrations().await?;
    let db = storage.pool().clone();
    plugins::bind_storage(db.clone());
    plugins::bind_data_dir(std::path::PathBuf::from(&config.data_dir));
    let mut app = kernel::App::new();
    app.provide("storage");
    for plugin in plugins::builtin_plugins() {
        app.register_plugin(plugin.as_ref())?;
    }
    let app = std::sync::Arc::new(app);
    let kv: std::sync::Arc<dyn kv::KvStore> = if let Some(url) = config.redis_url.as_deref() {
        std::sync::Arc::new(kv::RedisKv::connect(url).await?)
    } else {
        tracing::warn!("REDIS_URL unset; using in-memory kv (sessions die on restart)");
        std::sync::Arc::new(kv::MemoryKv::new())
    };
    let auth_state = auth::AuthState::new(db, &config, app, kv)?;
    jobs::spawn_workers(auth_state.clone(), config.sync_max_concurrent);
    scheduler::start_scheduler(auth_state.db.clone(), config.sync_poll_secs);
    imap_idle::start_idle_supervisor(auth_state.db.clone());
    jmap_push::start_jmap_push_supervisor(auth_state.db.clone());
    push::spawn_fanout(
        auth_state.db.clone(),
        auth_state.kv().clone(),
        &auth_state.app,
        config.vapid_subject.clone(),
    );

    let api = api_router(auth_state);

    let frontend_dir = std::env::var("FRONTEND_DIR").unwrap_or_else(|_| "frontend/dist".into());
    let app = if PathBuf::from(&frontend_dir).is_dir() {
        api.merge(frontend_routes(&frontend_dir))
    } else {
        tracing::warn!("FRONTEND_DIR {frontend_dir} missing; API-only mode");
        api
    };
    let app = app.layer(middleware::from_fn(security_headers));

    let listener = tokio::net::TcpListener::bind(&config.listen_addr).await?;
    tracing::info!("listening on {}", config.listen_addr);
    axum::serve(listener, app).await?;

    Ok(())
}

fn frontend_routes(frontend_dir: &str) -> Router {
    let index = std::sync::Arc::new(PathBuf::from(frontend_dir).join("index.html"));
    let spa = axum::routing::get(move || serve_spa_index(index.clone()));
    // Mirror frontend/src/router.tsx. Serve direct navigations through the CSP
    // handler and leave unknown API paths and missing assets as real 404s.
    let mut routes = pwa_routes(frontend_dir).route("/index.html", spa.clone());
    for path in [
        "/",
        "/login",
        "/settings",
        "/contacts",
        "/calendar",
        "/dashboard",
    ] {
        routes = routes.route(path, spa.clone());
    }
    routes.fallback_service(ServeDir::new(frontend_dir))
}

/// Serve the SPA shell, patching the CSP meta tag's `connect-src` with the
/// Sentry ingest origin when configured (see `spa_csp_header`).
async fn serve_spa_index(path: std::sync::Arc<PathBuf>) -> Result<impl IntoResponse, StatusCode> {
    match tokio::fs::read(path.as_path()).await {
        Ok(bytes) => {
            let body = match SENTRY_FRONTEND_DSN.get().and_then(|d| sentry_origin(d)) {
                Some(origin) => {
                    let html = String::from_utf8_lossy(&bytes);
                    html.replace(
                        "connect-src 'self'",
                        &format!("connect-src 'self' {origin}"),
                    )
                    .into_bytes()
                }
                None => bytes,
            };
            Ok(([(header::CONTENT_TYPE, "text/html; charset=utf-8")], body))
        }
        Err(_) => Err(StatusCode::NOT_FOUND),
    }
}

/// Public HTTP surface: unversioned `/health` and `/version`, everything else under `/api/v1`.
fn api_router(auth_state: auth::AuthState) -> Router {
    // Raise axum's 2 MiB default so multipart sends can carry attachments
    // (per-attachment cap × count + header slack). The per-file limit itself
    // is enforced by the send extractor.
    let body_limit = axum::extract::DefaultBodyLimit::max(
        usize::try_from(auth_state.max_attachment_bytes)
            .unwrap_or(usize::MAX)
            .saturating_mul(sync::MAX_ATTACHMENTS_PER_SEND)
            .saturating_add(1024 * 1024),
    );
    Router::new()
        .route("/health", axum::routing::get(health))
        .route("/version", axum::routing::get(version))
        .merge(accounts::routes())
        .merge(pim::routes())
        .merge(pim_subscriptions::routes())
        .merge(sync::routes())
        .merge(stats::routes())
        .merge(privacy::routes())
        .merge(spam::routes())
        .merge(ai::http::routes())
        .merge(media::routes())
        .merge(avatars::routes())
        .merge(opengpg::routes())
        .merge(oauth::routes())
        .merge(auth::routes())
        .merge(push::routes())
        .merge(backup::routes())
        .layer(sentry_tower::NewSentryLayer::<
            axum::http::Request<axum::body::Body>,
        >::new_from_top())
        .layer(body_limit)
        .with_state(auth_state)
}

async fn health() -> StatusCode {
    StatusCode::OK
}

/// PWA assets served with explicit content types and no-cache so browsers
/// pick up manifest changes immediately and service-worker updates are not
/// wedged behind a cached copy (`ServeDir` would serve `.webmanifest` with a
/// guessed MIME type and default caching).
async fn serve_pwa_file(
    path: std::path::PathBuf,
    content_type: &'static str,
) -> Result<Response, StatusCode> {
    match tokio::fs::read(path).await {
        Ok(bytes) => {
            let mut res = Response::new(Body::from(bytes));
            res.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
            res.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            Ok(res)
        }
        Err(_) => Err(StatusCode::NOT_FOUND),
    }
}

fn pwa_routes(frontend_dir: &str) -> Router {
    let manifest = std::path::PathBuf::from(frontend_dir).join("manifest.webmanifest");
    let sw = std::path::PathBuf::from(frontend_dir).join("sw.js");
    Router::new()
        .route(
            "/manifest.webmanifest",
            axum::routing::get(move || {
                serve_pwa_file(manifest.clone(), "application/manifest+json")
            }),
        )
        .route(
            "/sw.js",
            axum::routing::get(move || serve_pwa_file(sw.clone(), "text/javascript")),
        )
}

async fn version() -> Json<serde_json::Value> {
    let mut body = serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
    });
    if let Some(dsn) = SENTRY_FRONTEND_DSN.get() {
        body["sentryDsn"] = serde_json::Value::String(dsn.clone());
    }
    Json(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Method;
    use storage::DbPool;
    use tower::ServiceExt as _;
    use uuid::Uuid;

    #[tokio::test]
    async fn direct_spa_navigation_succeeds_and_missing_resources_stay_missing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("index.html"), b"shell").unwrap();
        let app = Router::new()
            .route("/health", axum::routing::get(health))
            .merge(frontend_routes(dir.path().to_str().unwrap()));
        for path in [
            "/",
            "/index.html",
            "/login?next=/",
            "/settings",
            "/contacts",
            "/calendar",
            "/dashboard",
        ] {
            let res = app
                .clone()
                .oneshot(Request::get(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::OK, "{path}");
            assert_eq!(to_bytes(res.into_body(), 64).await.unwrap(), "shell");
        }
        for path in ["/api/v1/unknown", "/assets/missing.js"] {
            let res = app
                .clone()
                .oneshot(Request::get(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
        }
    }

    #[tokio::test]
    async fn pwa_assets_serve_explicit_content_type_and_no_cache() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("manifest.webmanifest"), b"{}").unwrap();
        std::fs::write(dir.path().join("sw.js"), b"// sw").unwrap();
        let app = pwa_routes(&dir.path().to_string_lossy());

        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/manifest.webmanifest")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            res.headers()[header::CONTENT_TYPE],
            "application/manifest+json"
        );
        assert_eq!(res.headers()[header::CACHE_CONTROL], "no-cache");

        let res = app
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/sw.js")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[header::CONTENT_TYPE], "text/javascript");
        assert_eq!(res.headers()[header::CACHE_CONTROL], "no-cache");
    }

    #[tokio::test]
    async fn pwa_assets_missing_file_is_404() {
        let dir = tempfile::tempdir().unwrap();
        let app = pwa_routes(&dir.path().to_string_lossy());
        let res = app
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/manifest.webmanifest")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }

    async fn response_json(res: axum::response::Response) -> (StatusCode, serde_json::Value) {
        let status = res.status();
        let bytes = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let json = if bytes.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null)
        };
        (status, json)
    }

    async fn request_json(
        app: Router,
        method: Method,
        uri: &str,
        body: Option<&serde_json::Value>,
        token: Option<&str>,
    ) -> (StatusCode, serde_json::Value) {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(token) = token {
            builder = builder.header("authorization", format!("Bearer {token}"));
        }
        let req = if let Some(body) = body {
            builder
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap()
        } else {
            builder.body(Body::empty()).unwrap()
        };
        let res = app.oneshot(req).await.unwrap();
        response_json(res).await
    }

    #[tokio::test]
    async fn security_headers_are_applied() {
        let app = Router::new()
            .route("/health", axum::routing::get(health))
            .layer(middleware::from_fn(security_headers));
        let res = app
            .oneshot(
                Request::builder()
                    .uri("/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let h = res.headers();
        assert_eq!(h[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(h[header::X_FRAME_OPTIONS], "DENY");
        assert_eq!(h[header::REFERRER_POLICY], "no-referrer");
        let csp = h[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
        assert!(csp.contains("frame-ancestors 'none'"));
        assert!(csp.contains("default-src 'self'"));
        // Captcha widgets need script/frame/connect access to their providers.
        assert!(csp.contains("https://challenges.cloudflare.com"));
        assert!(csp.contains("https://*.hcaptcha.com"));
        assert!(csp.contains("frame-src https://challenges.cloudflare.com https://hcaptcha.com https://*.hcaptcha.com https://www.google.com https://recaptcha.google.com"));
    }

    #[tokio::test]
    async fn route_csp_survives_baseline_headers() {
        let app = Router::new()
            .route(
                "/",
                axum::routing::get(|| async {
                    [(header::CONTENT_SECURITY_POLICY, "script-src 'none'")]
                }),
            )
            .layer(middleware::from_fn(security_headers));
        let res = app.oneshot(Request::new(Body::empty())).await.unwrap();
        let policies = res.headers().get_all(header::CONTENT_SECURITY_POLICY);
        assert!(policies.iter().any(|v| v == "script-src 'none'"));
        assert!(policies.iter().any(|v| v == spa_csp_header()));
    }

    #[tokio::test]
    async fn crypto_response_hides_storage_errors() {
        for res in [
            auth::AuthError::Crypto(crypto::CryptoError::Storage("driver details".into()))
                .into_response(),
            sync::SyncError::Crypto("driver details".into()).into_response(),
        ] {
            let (status, body) = response_json(res).await;
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
            assert_eq!(body["code"], "internal_error");
            assert_eq!(body["error"], "internal error");
        }
    }

    async fn test_app() -> (Router, DbPool) {
        auth::install_test_master_key();
        let storage = storage::Storage::new("sqlite::memory:").await.unwrap();
        storage.run_migrations().await.unwrap();
        let db = storage.pool().clone();
        let config = config::Config {
            listen_addr: "127.0.0.1:0".into(),
            database_url: "sqlite::memory:".into(),
            data_dir: std::env::temp_dir().to_string_lossy().into_owned(),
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
            master_key: auth::TEST_MASTER_KEY.to_vec(),
            ms_oauth: None,
            yandex_oauth: None,
            captcha: config::CaptchaConfig::None,
            vapid_subject: "mailto:test@example.com".to_string(),
        };
        let state = auth::AuthState::new(
            db.clone(),
            &config,
            std::sync::Arc::new(kernel::App::new()),
            std::sync::Arc::new(kv::MemoryKv::new()),
        )
        .unwrap();
        (api_router(state), db)
    }

    async fn test_api_router() -> Router {
        test_app().await.0
    }

    async fn bootstrap_user(app: Router) -> (String, String) {
        let (status, json) = request_json(
            app,
            Method::POST,
            "/api/v1/auth/bootstrap",
            Some(&serde_json::json!({
                "username": "alice",
                "password": "Str0ngPass1"
            })),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let user_id = json["user"]["id"].as_str().expect("user id").to_string();
        let token = json["token"].as_str().expect("token").to_string();
        (user_id, token)
    }

    fn sqlite_pool(db: &DbPool) -> &sqlx::SqlitePool {
        match db {
            DbPool::Sqlite(pool) => pool,
            #[cfg(feature = "mysql")]
            DbPool::Mysql(_) => panic!("expected sqlite"),
            #[cfg(feature = "postgres")]
            DbPool::Postgres(_) => panic!("expected sqlite in tests"),
        }
    }

    async fn seed_account_folder_message(db: &DbPool, user_id: &str) -> (String, String, String) {
        let account_id = Uuid::new_v7(uuid::Timestamp::now(uuid::NoContext)).to_string();
        let folder_id = Uuid::new_v7(uuid::Timestamp::now(uuid::NoContext)).to_string();
        let message_id = Uuid::new_v7(uuid::Timestamp::now(uuid::NoContext)).to_string();
        let pool = sqlite_pool(db);

        let dek = auth::AuthState::get_user_dek(db, user_id).await.unwrap();
        let encrypted = crypto::encrypt(&dek, b"password123").unwrap();
        let credential_json = serde_json::to_string(&encrypted).unwrap();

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
        .bind(user_id)
        .bind("Test Account")
        .bind("alice@example.com")
        .bind("imap")
        .bind("password")
        .bind(&credential_json)
        .bind("imap.example.com")
        .bind(993)
        .bind("tls")
        .execute(pool)
        .await
        .unwrap();

        sqlx::query(
            r"
            INSERT INTO folder (
                id, account_id, external_id, name, role, sort_order
            ) VALUES (?, ?, ?, ?, ?, 0)
            ",
        )
        .bind(&folder_id)
        .bind(&account_id)
        .bind("INBOX")
        .bind("Inbox")
        .bind("inbox")
        .execute(pool)
        .await
        .unwrap();

        sqlx::query(
            r"
            INSERT INTO message (
                id, account_id, folder_id, external_id, subject,
                from_address, date, snippet, is_read
            ) VALUES (?, ?, ?, ?, ?, ?, datetime('now'), ?, 0)
            ",
        )
        .bind(&message_id)
        .bind(&account_id)
        .bind(&folder_id)
        .bind("msg-1")
        .bind("Hello Lyra")
        .bind(r#"{"name":"Bob","email":"bob@example.com"}"#)
        .bind("Snippet text")
        .execute(pool)
        .await
        .unwrap();

        (account_id, folder_id, message_id)
    }

    #[tokio::test]
    async fn api_v1_auth_status_is_mounted() {
        let app = test_api_router().await;
        let res = app
            .oneshot(
                Request::builder()
                    .uri("/api/v1/auth/status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn unversioned_api_auth_status_is_not_mounted() {
        // API-only mode (no SPA fallback): old `/api/...` paths are a clean 404.
        let app = test_api_router().await;
        let res = app
            .oneshot(
                Request::builder()
                    .uri("/api/auth/status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn sync_events_requires_auth() {
        let app = test_api_router().await;
        let res = app
            .oneshot(
                Request::builder()
                    .uri("/api/v1/sync/events")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn messages_stats_is_mounted_and_requires_auth() {
        let app = test_api_router().await;
        let res = app
            .oneshot(
                Request::builder()
                    .uri("/api/v1/messages/stats?days=7")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        // 401 (not 404): route is mounted behind the same auth extractor.
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn http_login_returns_session_token() {
        let app = test_api_router().await;
        let (_, bootstrap_token) = bootstrap_user(app.clone()).await;

        let (logout_status, _) = request_json(
            app.clone(),
            Method::POST,
            "/api/v1/auth/logout",
            None,
            Some(&bootstrap_token),
        )
        .await;
        assert!(logout_status.is_success());

        let (status, json) = request_json(
            app,
            Method::POST,
            "/api/v1/auth/login",
            Some(&serde_json::json!({
                "username": "alice",
                "password": "Str0ngPass1"
            })),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(json["token"].as_str().is_some());
        let requires_totp = json["requires_totp"]
            .as_bool()
            .or_else(|| json["requiresTotp"].as_bool());
        assert_eq!(requires_totp, Some(false));
    }

    #[tokio::test]
    async fn http_list_folder_messages_returns_seeded_message() {
        let (app, db) = test_app().await;
        let (user_id, token) = bootstrap_user(app.clone()).await;
        let (_, folder_id, message_id) = seed_account_folder_message(&db, &user_id).await;

        let (status, json) = request_json(
            app,
            Method::GET,
            &format!("/api/v1/folders/{folder_id}/messages"),
            None,
            Some(&token),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let messages = json.as_array().expect("message array");
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["id"].as_str(), Some(message_id.as_str()));
        assert_eq!(messages[0]["subject"].as_str(), Some("Hello Lyra"));
    }

    #[tokio::test]
    async fn http_list_opengpg_keys_returns_empty_array() {
        let app = test_api_router().await;
        let (_, token) = bootstrap_user(app.clone()).await;

        let (status, json) =
            request_json(app, Method::GET, "/api/v1/opengpg/keys", None, Some(&token)).await;
        assert_eq!(status, StatusCode::OK);
        let keys = json.as_array().expect("key array");
        assert_eq!(keys.len(), 0);
    }

    /// A second folder on a *different* account, for cross-account rejection.
    async fn seed_foreign_folder(db: &DbPool, user_id: &str) -> String {
        let pool = sqlite_pool(db);
        let account_id = Uuid::new_v7(uuid::Timestamp::now(uuid::NoContext)).to_string();
        let folder_id = Uuid::new_v7(uuid::Timestamp::now(uuid::NoContext)).to_string();
        sqlx::query(
            "INSERT INTO mail_account (id, user_id, email_address, protocol, auth_type, \
             credential, is_active, sync_enabled) \
             VALUES (?, ?, 'other@example.com', 'imap', 'password', 'x', 1, 1)",
        )
        .bind(&account_id)
        .bind(user_id)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO folder (id, account_id, external_id, name, sort_order) \
             VALUES (?, ?, 'Archive', 'Archive', 0)",
        )
        .bind(&folder_id)
        .bind(&account_id)
        .execute(pool)
        .await
        .unwrap();
        folder_id
    }

    #[tokio::test]
    async fn http_move_message_rejects_cross_account_folder() {
        let (app, db) = test_app().await;
        let (user_id, token) = bootstrap_user(app.clone()).await;
        let (_, _, message_id) = seed_account_folder_message(&db, &user_id).await;
        let foreign = seed_foreign_folder(&db, &user_id).await;

        let (status, json) = request_json(
            app,
            Method::POST,
            &format!("/api/v1/messages/{message_id}/move"),
            Some(&serde_json::json!({ "folderId": foreign })),
            Some(&token),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(
            json["error"]
                .as_str()
                .unwrap_or("")
                .contains("cross-account")
        );
    }

    #[tokio::test]
    async fn http_move_message_same_folder_is_noop() {
        let (app, db) = test_app().await;
        let (user_id, token) = bootstrap_user(app.clone()).await;
        let (_, folder_id, message_id) = seed_account_folder_message(&db, &user_id).await;

        let (status, json) = request_json(
            app,
            Method::POST,
            &format!("/api/v1/messages/{message_id}/move"),
            Some(&serde_json::json!({ "folderId": folder_id })),
            Some(&token),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["action"].as_str(), Some("noop"));
    }

    #[tokio::test]
    async fn http_copy_message_rejects_cross_account_folder() {
        let (app, db) = test_app().await;
        let (user_id, token) = bootstrap_user(app.clone()).await;
        let (_, _, message_id) = seed_account_folder_message(&db, &user_id).await;
        let foreign = seed_foreign_folder(&db, &user_id).await;

        let (status, json) = request_json(
            app,
            Method::POST,
            &format!("/api/v1/messages/{message_id}/copy"),
            Some(&serde_json::json!({ "folderId": foreign })),
            Some(&token),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(
            json["error"]
                .as_str()
                .unwrap_or("")
                .contains("cross-account")
        );
    }

    #[tokio::test]
    async fn http_copy_message_same_folder_is_noop() {
        let (app, db) = test_app().await;
        let (user_id, token) = bootstrap_user(app.clone()).await;
        let (_, folder_id, message_id) = seed_account_folder_message(&db, &user_id).await;

        let (status, json) = request_json(
            app,
            Method::POST,
            &format!("/api/v1/messages/{message_id}/copy"),
            Some(&serde_json::json!({ "folderId": folder_id })),
            Some(&token),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["action"].as_str(), Some("noop"));
    }

    #[tokio::test]
    async fn http_account_sync_errors_returns_empty_list() {
        let (app, db) = test_app().await;
        let (user_id, token) = bootstrap_user(app.clone()).await;
        let (account_id, _, _) = seed_account_folder_message(&db, &user_id).await;

        let (status, json) = request_json(
            app,
            Method::GET,
            &format!("/api/v1/accounts/{account_id}/sync-errors"),
            None,
            Some(&token),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let items = json["items"].as_array().expect("items array");
        assert_eq!(items.len(), 0);
    }

    #[tokio::test]
    async fn http_account_sync_errors_returns_failed_job() {
        let (app, db) = test_app().await;
        let (user_id, token) = bootstrap_user(app.clone()).await;
        let (account_id, _, _) = seed_account_folder_message(&db, &user_id).await;

        let job_id = crate::jobs::enqueue(
            &db,
            &crate::jobs::JobPayload::SyncAccount {
                account_id: account_id.clone(),
                user_id: user_id.clone(),
            },
            "2026-09-02T00:00:00+00:00",
        )
        .await
        .unwrap();
        // mark_failed is crate-private; fail via SQL matching worker shape.
        let pool = sqlite_pool(&db);
        sqlx::query(
            "UPDATE jobs SET status = 'failed', last_error = 'IMAP error', last_error_detail = 'TLS EOF', attempts = 1, updated_at = '2026-09-02 16:40:58.010024' WHERE id = ?",
        )
        .bind(&job_id)
        .execute(pool)
        .await
        .unwrap();

        let (status, json) = request_json(
            app,
            Method::GET,
            &format!("/api/v1/accounts/{account_id}/sync-errors"),
            None,
            Some(&token),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let items = json["items"].as_array().expect("items array");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["id"], job_id);
        assert_eq!(items[0]["category"], "IMAP error");
        assert_eq!(items[0]["detail"], "TLS EOF");
        assert!(
            items[0]["at"].as_str().unwrap_or("").contains('T'),
            "at should be RFC3339"
        );
    }

    /// A drafts-role folder + one draft-flagged message on the seeded account.
    async fn seed_draft_message(db: &DbPool, user_id: &str) -> (String, String) {
        let (_, folder_id, _) = seed_account_folder_message(db, user_id).await;
        let pool = sqlite_pool(db);
        let drafts_id = Uuid::new_v7(uuid::Timestamp::now(uuid::NoContext)).to_string();
        let message_id = Uuid::new_v7(uuid::Timestamp::now(uuid::NoContext)).to_string();
        let account: String = sqlx::query_scalar("SELECT account_id FROM folder WHERE id = ?")
            .bind(&folder_id)
            .fetch_one(pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO folder (id, account_id, external_id, name, role, sort_order)              VALUES (?, ?, 'Drafts', 'Drafts', 'drafts', 1)",
        )
        .bind(&drafts_id)
        .bind(&account)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO message (id, account_id, folder_id, external_id, subject, is_read, is_draft)              VALUES (?, ?, ?, '99', 'WIP draft', 0, 1)",
        )
        .bind(&message_id)
        .bind(&account)
        .bind(&drafts_id)
        .execute(pool)
        .await
        .unwrap();
        (drafts_id, message_id)
    }

    #[tokio::test]
    async fn http_list_marks_drafts() {
        let (app, db) = test_app().await;
        let (user_id, token) = bootstrap_user(app.clone()).await;
        let (drafts_id, message_id) = seed_draft_message(&db, &user_id).await;

        let (status, json) = request_json(
            app,
            Method::GET,
            &format!("/api/v1/folders/{drafts_id}/messages"),
            None,
            Some(&token),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let messages = json.as_array().expect("message array");
        assert_eq!(messages[0]["id"].as_str(), Some(message_id.as_str()));
        assert_eq!(messages[0]["isDraft"].as_bool(), Some(true));
    }

    #[tokio::test]
    async fn http_save_draft_requires_drafts_folder() {
        let (app, db) = test_app().await;
        let (user_id, token) = bootstrap_user(app.clone()).await;
        // Seeded account has only an Inbox folder.
        let (account_id, _, _) = seed_account_folder_message(&db, &user_id).await;

        let (status, json) = request_json(
            app,
            Method::POST,
            "/api/v1/drafts",
            Some(&serde_json::json!({
                "accountId": account_id,
                "to": [{"email": "bob@example.com"}],
                "subject": "hi",
                "bodyText": "draft body"
            })),
            Some(&token),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(json["error"].as_str().unwrap_or("").contains("Drafts"));
    }

    #[tokio::test]
    async fn http_save_draft_rejects_non_draft_replacement() {
        let (app, db) = test_app().await;
        let (user_id, token) = bootstrap_user(app.clone()).await;
        let (account_id, _, inbox_message) = seed_account_folder_message(&db, &user_id).await;
        seed_draft_message(&db, &user_id).await; // drafts folder exists

        let (status, _) = request_json(
            app,
            Method::POST,
            "/api/v1/drafts",
            Some(&serde_json::json!({
                "accountId": account_id,
                "to": [{"email": "bob@example.com"}],
                "subject": "hi",
                "bodyText": "b",
                "existingDraftId": inbox_message
            })),
            Some(&token),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    /// Inline-image parsing runs before any IMAP connect, so a bad
    /// Content-ID rejects offline with a 400 instead of a connection error.
    #[tokio::test]
    async fn http_save_draft_rejects_bad_inline_content_id() {
        let (app, db) = test_app().await;
        let (user_id, token) = bootstrap_user(app.clone()).await;
        let (account_id, _, _) = seed_account_folder_message(&db, &user_id).await;
        // Drafts folder on the SAME account (seed_draft_message seeds its own).
        let pool = sqlite_pool(&db);
        sqlx::query(
            "INSERT INTO folder (id, account_id, external_id, name, role, sort_order)              VALUES (?, ?, 'Drafts', 'Drafts', 'drafts', 1)",
        )
        .bind(Uuid::new_v7(uuid::Timestamp::now(uuid::NoContext)).to_string())
        .bind(&account_id)
        .execute(pool)
        .await
        .unwrap();

        let (status, json) = request_json(
            app,
            Method::POST,
            "/api/v1/drafts",
            Some(&serde_json::json!({
                "accountId": account_id,
                "to": [{"email": "bob@example.com"}],
                "subject": "hi",
                "bodyHtml": "<p>hi</p><img src=\"cid:bad>id\">",
                "inlineAttachments": [{
                    "filename": "a.png",
                    "contentType": "image/png",
                    "contentId": "bad>id",
                    "dataBase64": "AQID"
                }]
            })),
            Some(&token),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(json["error"].as_str().unwrap_or("").contains("content-id"));
    }

    #[tokio::test]
    async fn http_discard_draft_rejects_non_draft() {
        let (app, db) = test_app().await;
        let (user_id, token) = bootstrap_user(app.clone()).await;
        let (_, _, inbox_message) = seed_account_folder_message(&db, &user_id).await;

        let (status, _) = request_json(
            app,
            Method::DELETE,
            &format!("/api/v1/messages/{inbox_message}/draft"),
            None,
            Some(&token),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn http_move_message_unknown_folder_is_404() {
        let (app, db) = test_app().await;
        let (user_id, token) = bootstrap_user(app.clone()).await;
        let (_, _, message_id) = seed_account_folder_message(&db, &user_id).await;

        let (status, _) = request_json(
            app,
            Method::POST,
            &format!("/api/v1/messages/{message_id}/move"),
            Some(&serde_json::json!({ "folderId": "missing-folder" })),
            Some(&token),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}

#[cfg(test)]
mod sentry_csp_tests {
    use super::*;

    #[test]
    fn sentry_origin_extracts_scheme_and_host() {
        assert_eq!(
            sentry_origin("https://key@o0.ingest.sentry.io/42").as_deref(),
            Some("https://o0.ingest.sentry.io")
        );
        assert_eq!(sentry_origin("https://only-host/1"), None);
        assert_eq!(sentry_origin("http://key@host/1"), None);
    }

    #[test]
    fn csp_gains_ingest_origin_only_when_configured() {
        // Default (no DSN): byte-identical stock CSP.
        assert_eq!(spa_csp_header(), HeaderValue::from_static(SPA_CSP));
    }
}

#[cfg(test)]
mod sentry_verify {
    //! Manual installation check (Sentry's "verify by sending a test event"
    //! flow): `SENTRY_DSN=… cargo test sentry_verify -- --ignored`. The
    //! guard flushes on drop, so the event is out before the process exits.

    #[test]
    #[ignore = "needs SENTRY_DSN"]
    fn sends_a_test_event() {
        let dsn = std::env::var("SENTRY_DSN").expect("SENTRY_DSN");
        let _guard = sentry::init((dsn, sentry::ClientOptions::default()));
        sentry::capture_message(
            "Lyra backend — Sentry verification event",
            sentry::Level::Info,
        );
    }
}
