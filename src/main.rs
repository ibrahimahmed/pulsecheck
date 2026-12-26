use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{Html, IntoResponse},
    routing::{delete, get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use sqlx::{sqlite::{SqliteConnectOptions, SqlitePoolOptions}, SqlitePool};
use std::{env, net::SocketAddr, str::FromStr, time::Duration};
use tokio::time::interval;
use tower_http::{services::ServeDir, trace::TraceLayer};
use tracing::{error, info};

#[derive(Clone)]
struct AppState {
    db: SqlitePool,
    client: reqwest::Client,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
struct Monitor {
    id: i64,
    name: String,
    url: String,
    created_at: String,
    is_up: Option<i64>,
    latency_ms: Option<i64>,
    uptime: f64,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
struct Check {
    id: i64,
    monitor_id: i64,
    is_up: i64,
    status_code: Option<i64>,
    latency_ms: i64,
    checked_at: String,
    error: Option<String>,
}

#[derive(Deserialize)]
struct CreateMonitor {
    name: String,
    url: String,
}

async fn init_db(db: &SqlitePool) -> anyhow::Result<()> {
    sqlx::query(
        r#"CREATE TABLE IF NOT EXISTS monitors (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL,
            url TEXT NOT NULL UNIQUE,
            created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
        )"#,
    ).execute(db).await?;
    sqlx::query(
        r#"CREATE TABLE IF NOT EXISTS checks (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            monitor_id INTEGER NOT NULL REFERENCES monitors(id) ON DELETE CASCADE,
            is_up INTEGER NOT NULL,
            status_code INTEGER,
            latency_ms INTEGER NOT NULL,
            checked_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
            error TEXT
        )"#,
    ).execute(db).await?;
    sqlx::query("CREATE INDEX IF NOT EXISTS idx_checks_monitor_time ON checks(monitor_id, checked_at DESC)")
        .execute(db).await?;
    Ok(())
}

async fn list_monitors(State(state): State<AppState>) -> Result<Json<Vec<Monitor>>, ApiError> {
    let rows = sqlx::query_as::<_, Monitor>(
        r#"SELECT m.id, m.name, m.url, m.created_at,
        (SELECT c.is_up FROM checks c WHERE c.monitor_id=m.id ORDER BY c.id DESC LIMIT 1) AS is_up,
        (SELECT c.latency_ms FROM checks c WHERE c.monitor_id=m.id ORDER BY c.id DESC LIMIT 1) AS latency_ms,
        COALESCE((SELECT AVG(c.is_up)*100.0 FROM checks c WHERE c.monitor_id=m.id), 0.0) AS uptime
        FROM monitors m ORDER BY m.id DESC"#
    ).fetch_all(&state.db).await?;
    Ok(Json(rows))
}

async fn create_monitor(
    State(state): State<AppState>,
    Json(input): Json<CreateMonitor>,
) -> Result<impl IntoResponse, ApiError> {
    let name = input.name.trim();
    let url_text = input.url.trim();
    if name.is_empty() || name.len() > 80 {
        return Err(ApiError(StatusCode::BAD_REQUEST, "Name must be 1–80 characters".into()));
    }
    let parsed = url::Url::parse(url_text)
        .map_err(|_| ApiError(StatusCode::BAD_REQUEST, "Enter a valid URL".into()))?;
    if !["http", "https"].contains(&parsed.scheme()) || parsed.host_str().is_none() {
        return Err(ApiError(StatusCode::BAD_REQUEST, "Only HTTP and HTTPS URLs are supported".into()));
    }
    let result = sqlx::query("INSERT INTO monitors (name, url) VALUES (?, ?)")
        .bind(name).bind(url_text).execute(&state.db).await;
    match result {
        Ok(r) => Ok((StatusCode::CREATED, Json(serde_json::json!({"id": r.last_insert_rowid()})))),
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() =>
            Err(ApiError(StatusCode::CONFLICT, "That URL is already being monitored".into())),
        Err(e) => Err(ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    }
}

async fn delete_monitor(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    sqlx::query("DELETE FROM monitors WHERE id=?").bind(id).execute(&state.db).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn monitor_checks(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Vec<Check>>, ApiError> {
    let rows = sqlx::query_as::<_, Check>(
        "SELECT id, monitor_id, is_up, status_code, latency_ms, checked_at, error FROM checks WHERE monitor_id=? ORDER BY id DESC LIMIT 50"
    ).bind(id).fetch_all(&state.db).await?;
    Ok(Json(rows))
}

async fn health(State(state): State<AppState>) -> Result<&'static str, ApiError> {
    sqlx::query("SELECT 1").execute(&state.db).await?;
    Ok("ok")
}

async fn dashboard() -> Html<&'static str> {
    Html(include_str!("../static/index.html"))
}

async fn worker(state: AppState) {
    let mut ticker = interval(Duration::from_secs(30));
    loop {
        ticker.tick().await;
        let monitors = match sqlx::query_as::<_, (i64, String)>("SELECT id, url FROM monitors")
            .fetch_all(&state.db).await {
            Ok(rows) => rows,
            Err(e) => { error!("failed loading monitors: {e}"); continue; }
        };
        let mut tasks = tokio::task::JoinSet::new();
        for (id, url) in monitors {
            let client = state.client.clone();
            let db = state.db.clone();
            tasks.spawn(async move {
                let started = std::time::Instant::now();
                let result = client.get(&url).send().await;
                let latency = started.elapsed().as_millis().min(i64::MAX as u128) as i64;
                let (up, code, err) = match result {
                    Ok(response) => {
                        let status = response.status().as_u16() as i64;
                        (response.status().is_success() as i64, Some(status), None)
                    }
                    Err(e) => (0, None, Some(e.to_string().chars().take(240).collect::<String>())),
                };
                if let Err(e) = sqlx::query(
                    "INSERT INTO checks (monitor_id,is_up,status_code,latency_ms,error) VALUES (?,?,?,?,?)"
                ).bind(id).bind(up).bind(code).bind(latency).bind(err)
                 .execute(&db).await {
                    error!("failed saving check for monitor {id}: {e}");
                }
            });
        }
        while tasks.join_next().await.is_some() {}
    }
}

#[derive(Debug)]
struct ApiError(StatusCode, String);
impl IntoResponse for ApiError {
    fn into_response(self) -> axum::response::Response {
        (self.0, Json(serde_json::json!({"error": self.1}))).into_response()
    }
}
impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> Self { Self(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()) }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(env::var("RUST_LOG").unwrap_or_else(|_| "pulsecheck=info,tower_http=info".into()))
        .init();

    let database_url = env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite://pulsecheck.db".into());
    let sqlite_options = SqliteConnectOptions::from_str(&database_url)?
        .create_if_missing(true)
        .foreign_keys(true);
    let db = SqlitePoolOptions::new()
        .max_connections(5)
        .connect_with(sqlite_options)
        .await?;
    init_db(&db).await?;

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .user_agent("PulseCheck/0.1")
        .build()?;
    let state = AppState { db, client };

    let worker_state = state.clone();
    tokio::spawn(worker(worker_state));

    let app = Router::new()
        .route("/", get(dashboard))
        .route("/health", get(health))
        .route("/api/monitors", get(list_monitors).post(create_monitor))
        .route("/api/monitors/:id", delete(delete_monitor))
        .route("/api/monitors/:id/checks", get(monitor_checks))
        .nest_service("/static", ServeDir::new("static"))
        .layer(TraceLayer::new_for_http())
        .with_state(state);

    let port = env::var("PORT").unwrap_or_else(|_| "3000".into()).parse::<u16>()?;
    let addr = SocketAddr::from(([0, 0, 0, 0], port));
    info!("PulseCheck listening on {addr}");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}
